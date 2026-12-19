//! Request a pack from a bot over the persistent IRC connection and download it via DCC.

use crate::dcc::{
    DccOpts, DccSend, Progress, bind_in_range, ctcp_payload, download, download_passive,
    parse_dcc_send, passive_reply,
};
use crate::irc::Message;
use crate::search::strip_formatting;
use crate::status::ConnState;
use crate::supervisor::ServerHandle;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, timeout_at};

/// What a bot's text message tells us while we wait for its DCC offer.
#[derive(Debug, PartialEq, Eq)]
pub enum BotNote {
    /// "You have been queued, position 3" and friends: keep waiting.
    Queued,
    /// "Invalid pack number", "denied", ...: no point in waiting.
    Refused,
}

/// Classify a bot message (English keywords; IRC colour codes are ignored).
pub fn classify_note(text: &str) -> Option<BotNote> {
    let t = strip_formatting(text).to_lowercase();
    const REFUSED: &[&str] = &[
        "invalid pack",
        "unknown pack",
        "no such pack",
        "pack does not exist",
        "denied",
        "not authorized",
        "not authorised",
        "banned",
        "blacklisted",
    ];
    const QUEUED: &[&str] = &["queue", "position", "slot", "waiting", "in line", "wait "];
    if REFUSED.iter().any(|w| t.contains(w)) {
        return Some(BotNote::Refused);
    }
    QUEUED
        .iter()
        .any(|w| t.contains(w))
        .then_some(BotNote::Queued)
}

/// Send `xdcc send #pack` to `bot`, wait up to `offer_wait` for its DCC SEND offer and download
/// the file into `dir`. Uses the server's persistent connection (no new IRC login per download).
///
/// While waiting, queue messages of the bot are forwarded to `notes` (for the UI). A clear
/// refusal by the bot ends the wait with an error.
/// Refuse a download that cannot fit on the disk (keeps 5 % or 256 MiB, whichever is larger, free).
fn ensure_free_space(dir: &Path, need: u64) -> Result<()> {
    if need == 0 {
        return Ok(());
    }
    // the directory may not exist yet: ask the nearest existing parent
    let mut probe = dir;
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => return Ok(()),
        }
    }
    let Ok(free) = fs4::available_space(probe) else {
        return Ok(()); // cannot tell: do not block the download
    };
    let total = fs4::total_space(probe).unwrap_or(0);
    let reserve = (total / 20).max(256 * 1024 * 1024);
    if free < need.saturating_add(reserve) {
        bail!(
            "not enough free disk space: file needs {} MiB, only {} MiB free (reserve {} MiB)",
            need / (1024 * 1024),
            free / (1024 * 1024),
            reserve / (1024 * 1024)
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // one call site in the app; a struct would only add noise
pub async fn fetch_pack(
    h: &ServerHandle,
    bot: &str,
    pack: u32,
    dir: &Path,
    offer_wait: Duration,
    progress: &watch::Sender<Progress>,
    notes: &mpsc::UnboundedSender<String>,
    opts: &DccOpts,
) -> Result<PathBuf> {
    let passive = &opts.passive;
    let limits = &opts.limits;
    // One transfer per bot at a time; released when this function returns (done, failed, cancelled).
    let lock = h.bot_lock(bot);
    let _bot_guard = match Arc::clone(&lock).try_lock_owned() {
        Ok(g) => g,
        Err(_) => {
            tracing::info!(%bot, "waiting for an earlier download from this bot");
            let _ = notes.send(format!("waiting for another download from {bot} to finish"));
            let g = lock.lock_owned().await;
            let _ = notes.send("request sent, waiting for the bot".to_string());
            g
        }
    };
    let status = h.wait_settled(Duration::from_secs(10)).await;
    if status.state != ConnState::Connected {
        bail!(
            "not connected: {}",
            status.error.as_deref().unwrap_or("connecting")
        );
    }
    let me = status.nick.clone().unwrap_or_default();
    let mut rx = h.subscribe(); // before the request, so the offer cannot be missed
    let cmd = format!("xdcc send #{pack}");
    h.send(Message::new("PRIVMSG", &[bot, &cmd])).await?;
    let offer = wait_for_offer(&mut rx, bot, &me, offer_wait, notes).await?;
    tracing::info!(file = %offer.filename, size = offer.size, passive = offer.is_passive(), "DCC offer");
    crate::dcc::check_offer(&offer, limits)?;
    ensure_free_space(dir, offer.size)?;
    if offer.is_passive() {
        // The bot cannot connect out (NAT/firewall): we listen and tell it where.
        let ip = passive.ip.context(
            "the bot offered PASSIVE DCC: set download.passive_ip (your public IPv4) and forward download.passive_ports",
        )?;
        let listener = bind_in_range(&passive.ports).await?;
        let port = listener.local_addr()?.port();
        h.send(passive_reply(bot, &offer, ip, port)).await?;
        return download_passive(
            &offer,
            listener,
            passive.accept_timeout,
            dir,
            progress,
            limits,
        )
        .await;
    }
    download(&offer, dir, progress, limits).await
}

async fn wait_for_offer(
    rx: &mut broadcast::Receiver<Message>,
    bot: &str,
    me: &str,
    wait: Duration,
    notes: &mpsc::UnboundedSender<String>,
) -> Result<DccSend> {
    let deadline = Instant::now() + wait;
    loop {
        let m = match timeout_at(deadline, rx.recv()).await {
            Err(_) => bail!(
                "no DCC offer from {bot} within {} min",
                (wait.as_secs() / 60).max(1)
            ),
            Ok(Err(RecvError::Lagged(_))) => continue,
            Ok(Err(RecvError::Closed)) => {
                return Err(anyhow::anyhow!("connection task stopped"))
                    .context("waiting for offer");
            }
            Ok(Ok(m)) => m,
        };
        if (m.command != "PRIVMSG" && m.command != "NOTICE")
            || !m.nick().is_some_and(|n| n.eq_ignore_ascii_case(bot))
        {
            continue;
        }
        let Some(text) = m.params.get(1) else {
            continue;
        };
        if let Some(offer) = ctcp_payload(text).and_then(parse_dcc_send) {
            return Ok(offer);
        }
        // plain text: only what the bot says to US (not channel chatter)
        if !m.params.first().is_some_and(|t| t.eq_ignore_ascii_case(me)) {
            continue;
        }
        match classify_note(text) {
            Some(BotNote::Queued) => {
                let _ = notes.send(strip_formatting(text).trim().to_string());
            }
            Some(BotNote::Refused) => bail!("{bot}: {}", strip_formatting(text).trim()),
            None => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::Config;
    use crate::dcc::PassiveCfg;
    use crate::supervisor::{Hub, tests::no_accounts, tests::server_json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    /// No passive DCC; the testbed bots live on 127.0.0.1, so private addresses are allowed.
    fn no_passive() -> DccOpts {
        opts_with(PassiveCfg {
            ip: None,
            ports: 47200..=47210,
            accept_timeout: Duration::from_secs(5),
        })
    }

    fn opts_with(passive: PassiveCfg) -> DccOpts {
        DccOpts {
            passive,
            limits: crate::dcc::DccLimits {
                allow_private: true,
                ..Default::default()
            },
        }
    }

    #[test]
    fn classify_bot_messages() {
        use BotNote::*;
        assert_eq!(
            classify_note("** You have been queued for pack #5, position 3 of 7"),
            Some(Queued)
        );
        assert_eq!(
            classify_note("\x02All slots full\x02, added you to the main queue"),
            Some(Queued)
        );
        assert_eq!(
            classify_note("** Invalid pack number, try again"),
            Some(Refused)
        );
        assert_eq!(
            classify_note("Request denied: you are banned"),
            Some(Refused)
        );
        assert_eq!(
            classify_note("Queue is full, request denied"),
            Some(Refused)
        ); // refusal wins
        assert_eq!(classify_note("hello there"), None);
        assert_eq!(classify_note("Sending you pack #1"), None);
    }

    /// Fake IRC server + fake bot: after "xdcc send #1" the bot first says it queued us, then
    /// (after a pause) offers the file via DCC SEND on a local data socket.
    pub(crate) async fn fake_bot(refuse: bool) -> (u16, Vec<u8>) {
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let dl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dport = dl.local_addr().unwrap().port();
        let d2 = data.clone();
        tokio::spawn(async move {
            let (mut s, _) = dl.accept().await.unwrap();
            s.write_all(&d2).await.unwrap();
            let mut ack = [0u8; 4];
            let _ = tokio::io::AsyncReadExt::read(&mut s, &mut ack).await;
        });
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let size = data.len();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r).lines();
            while let Some(line) = r.next_line().await.unwrap() {
                if line.starts_with("NICK") {
                    w.write_all(b":s 001 me :hi\r\n").await.unwrap();
                } else if line == "JOIN #a" {
                    w.write_all(b":me!u@h JOIN #a\r\n").await.unwrap();
                } else if line == "PRIVMSG Bot :xdcc send #1" {
                    if refuse {
                        w.write_all(b":Bot!b@h NOTICE me :** Invalid pack number\r\n")
                            .await
                            .unwrap();
                        continue;
                    }
                    w.write_all(b":Bot!b@h NOTICE me :You have been queued, position 2\r\n")
                        .await
                        .unwrap();
                    // chatter in the channel must not count as a note
                    w.write_all(b":Bot!b@h PRIVMSG #a :queue is long today\r\n")
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let offer = format!(
                        ":Bot!b@h PRIVMSG me :\x01DCC SEND file.bin 2130706433 {dport} {size}\x01\r\n"
                    );
                    w.write_all(offer.as_bytes()).await.unwrap();
                }
            }
        });
        (port, data)
    }

    #[tokio::test]
    async fn waits_in_the_bot_queue_reports_notes_then_downloads() {
        let (port, data) = fake_bot(false).await;
        let hub = Hub::start(&[server_json(port, "me", &["#a"])], &no_accounts());
        let h = hub.get("t").unwrap();
        let dir = std::env::temp_dir().join(format!("xh-q-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, _rx) = watch::channel(Progress::default());
        let (ntx, mut nrx) = mpsc::unbounded_channel();
        // much longer than the bot's delay: we must be waiting, not timing out
        let p = fetch_pack(
            h,
            "Bot",
            1,
            &dir,
            Duration::from_secs(10),
            &tx,
            &ntx,
            &no_passive(),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), data);
        let note = nrx.try_recv().expect("queue note forwarded");
        assert!(note.contains("position 2"), "{note}");
        assert!(
            nrx.try_recv().is_err(),
            "channel chatter must not become a note"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn refusal_by_the_bot_fails_fast_with_its_message() {
        let (port, _) = fake_bot(true).await;
        let hub = Hub::start(&[server_json(port, "me", &["#a"])], &no_accounts());
        let h = hub.get("t").unwrap();
        let (tx, _rx) = watch::channel(Progress::default());
        let (ntx, _nrx) = mpsc::unbounded_channel();
        let t = std::time::Instant::now();
        let e = fetch_pack(
            h,
            "Bot",
            1,
            &std::env::temp_dir().join("xh-refused"),
            Duration::from_secs(60),
            &tx,
            &ntx,
            &no_passive(),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("Invalid pack"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn no_offer_times_out_with_a_clear_message() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r).lines();
            while let Some(line) = r.next_line().await.unwrap() {
                if line.starts_with("NICK") {
                    w.write_all(b":s 001 me :hi\r\n").await.unwrap();
                } else if line == "JOIN #a" {
                    w.write_all(b":me!u@h JOIN #a\r\n").await.unwrap();
                }
            }
        });
        let hub = Hub::start(&[server_json(port, "me", &["#a"])], &no_accounts());
        let (tx, _rx) = watch::channel(Progress::default());
        let (ntx, _nrx) = mpsc::unbounded_channel();
        let e = fetch_pack(
            hub.get("t").unwrap(),
            "Bot",
            1,
            &std::env::temp_dir().join("xh-timeout"),
            Duration::from_millis(400),
            &tx,
            &ntx,
            &no_passive(),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("no DCC offer"), "{e}");
    }

    /// Fake IRC server + passive bot: it offers `DCC SEND file.bin 0 0 <size> 77`, waits for OUR
    /// reply (our ip/port + its token) and then connects to us and pushes the data.
    async fn fake_passive_bot() -> (u16, Vec<u8>, tokio::sync::oneshot::Receiver<String>) {
        let data: Vec<u8> = (0..7000u32).map(|i| (i % 241) as u8).collect();
        let d2 = data.clone();
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel::<String>();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let size = data.len();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r).lines();
            let mut reply_tx = Some(reply_tx);
            while let Some(line) = r.next_line().await.unwrap() {
                if line.starts_with("NICK") {
                    w.write_all(b":s 001 me :hi\r\n").await.unwrap();
                } else if line == "JOIN #a" {
                    w.write_all(b":me!u@h JOIN #a\r\n").await.unwrap();
                } else if line == "PRIVMSG Bot :xdcc send #1" {
                    let offer =
                        format!(":Bot!b@h PRIVMSG me :\x01DCC SEND file.bin 0 0 {size} 77\x01\r\n");
                    w.write_all(offer.as_bytes()).await.unwrap();
                } else if let Some(rest) = line.strip_prefix("PRIVMSG Bot :\x01DCC SEND ") {
                    // file.bin <ip> <port> <size> <token>\x01
                    let rest = rest.trim_end_matches('\x01').to_string();
                    let f: Vec<&str> = rest.split(' ').collect();
                    let addr = format!(
                        "{}:{}",
                        std::net::Ipv4Addr::from(f[1].parse::<u32>().unwrap()),
                        f[2]
                    );
                    let data = d2.clone();
                    tokio::spawn(async move {
                        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
                        c.write_all(&data).await.unwrap();
                        let mut b = [0u8; 4];
                        let _ = tokio::io::AsyncReadExt::read(&mut c, &mut b).await;
                    });
                    if let Some(t) = reply_tx.take() {
                        let _ = t.send(rest);
                    }
                }
            }
        });
        (port, data, reply_rx)
    }

    #[tokio::test]
    async fn passive_dcc_we_listen_and_the_bot_connects() {
        let (port, data, reply) = fake_passive_bot().await;
        let hub = Hub::start(&[server_json(port, "me", &["#a"])], &no_accounts());
        let dir = std::env::temp_dir().join(format!("xh-pass-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = opts_with(PassiveCfg {
            ip: Some(std::net::Ipv4Addr::LOCALHOST),
            ports: 47220..=47230,
            accept_timeout: Duration::from_secs(5),
        });
        let (tx, rx) = watch::channel(Progress::default());
        let (ntx, _nrx) = mpsc::unbounded_channel();
        let p = fetch_pack(
            hub.get("t").unwrap(),
            "Bot",
            1,
            &dir,
            Duration::from_secs(10),
            &tx,
            &ntx,
            &cfg,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), data);
        assert_eq!(rx.borrow().received, data.len() as u64);
        // what we told the bot: our address, a port from the range, size and ITS token
        let r = reply.await.unwrap();
        let f: Vec<&str> = r.split(' ').collect();
        assert_eq!(f[0], "file.bin");
        assert_eq!(f[1], u32::from(std::net::Ipv4Addr::LOCALHOST).to_string());
        assert!(
            (47220..=47230).contains(&f[2].parse::<u16>().unwrap()),
            "{r}"
        );
        assert_eq!((f[3], f[4]), ("7000", "77"), "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn passive_offer_without_passive_ip_explains_what_to_configure() {
        let (port, _data, _reply) = fake_passive_bot().await;
        let hub = Hub::start(&[server_json(port, "me", &["#a"])], &no_accounts());
        let (tx, _rx) = watch::channel(Progress::default());
        let (ntx, _nrx) = mpsc::unbounded_channel();
        let e = fetch_pack(
            hub.get("t").unwrap(),
            "Bot",
            1,
            &std::env::temp_dir().join("xh-pass-noip"),
            Duration::from_secs(10),
            &tx,
            &ntx,
            &no_passive(),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("download.passive_ip"), "{e:#}");
    }

    #[tokio::test]
    async fn passive_bot_that_never_connects_times_out() {
        // bot offers passive but ignores our reply (reply_rx unused, but the fake DOES connect...)
        // -> use a server that never sends the offer's follow-up: simulate by a closed listener timeout
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let offer = DccSend {
            filename: "f.bin".into(),
            ip: std::net::Ipv4Addr::UNSPECIFIED.into(),
            port: 0,
            size: 10,
            token: Some("1".into()),
        };
        let (tx, _rx) = watch::channel(Progress::default());
        let e = download_passive(
            &offer,
            l,
            Duration::from_millis(300),
            &std::env::temp_dir().join("xh-pass-to"),
            &tx,
            &crate::dcc::DccLimits::default(),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("did not connect"), "{e:#}");
    }

    #[test]
    fn passive_reply_format() {
        let offer = DccSend {
            filename: "my file.bin".into(),
            ip: std::net::Ipv4Addr::UNSPECIFIED.into(),
            port: 0,
            size: 123,
            token: Some("tok9".into()),
        };
        let m = passive_reply(
            "Bot",
            &offer,
            std::net::Ipv4Addr::new(203, 0, 113, 5),
            49160,
        );
        assert_eq!(m.command, "PRIVMSG");
        assert_eq!(m.params[0], "Bot");
        assert_eq!(
            m.params[1],
            format!(
                "\x01DCC SEND \"my file.bin\" {} 49160 123 tok9\x01",
                0xCB007105u32
            )
        );
    }

    /// Fake IRC server + bot that logs "req N" when a pack is requested and "end N" when its DCC
    /// connection is closed by the client (= transfer finished).
    async fn serial_bot(log: Arc<std::sync::Mutex<Vec<String>>>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r).lines();
            while let Some(line) = r.next_line().await.unwrap() {
                if line.starts_with("NICK") {
                    w.write_all(b":s 001 me :hi\r\n").await.unwrap();
                } else if line == "JOIN #a" {
                    w.write_all(b":me!u@h JOIN #a\r\n").await.unwrap();
                } else if let Some(n) = line
                    .to_ascii_lowercase()
                    .strip_prefix("privmsg bot :xdcc send #")
                    .map(str::to_string)
                {
                    log.lock().unwrap().push(format!("req {n}"));
                    let dl = TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let dport = dl.local_addr().unwrap().port();
                    let (lg, n2) = (Arc::clone(&log), n.clone());
                    tokio::spawn(async move {
                        let (mut s, _) = dl.accept().await.unwrap();
                        tokio::time::sleep(Duration::from_millis(400)).await; // a slow transfer
                        s.write_all(&[7u8; 3000]).await.unwrap();
                        let mut b = [0u8; 64];
                        while tokio::io::AsyncReadExt::read(&mut s, &mut b)
                            .await
                            .unwrap_or(0)
                            > 0
                        {}
                        lg.lock().unwrap().push(format!("end {n2}"));
                    });
                    let offer = format!(
                        ":Bot!b@h PRIVMSG me :\x01DCC SEND f{n}.bin 2130706433 {dport} 3000\x01\r\n"
                    );
                    w.write_all(offer.as_bytes()).await.unwrap();
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn downloads_from_the_same_bot_run_one_after_another() {
        let log: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let port = serial_bot(Arc::clone(&log)).await;
        let hub = Hub::start(&[server_json(port, "me", &["#a"])], &no_accounts());
        let h = hub.get("t").unwrap().clone();
        let dir = std::env::temp_dir().join(format!("xh-serial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |pack: u32, bot: &'static str| {
            let (h, dir) = (h.clone(), dir.clone());
            tokio::spawn(async move {
                let (tx, _rx) = watch::channel(Progress::default());
                let (ntx, mut nrx) = mpsc::unbounded_channel();
                let r = fetch_pack(
                    &h,
                    bot,
                    pack,
                    &dir,
                    Duration::from_secs(10),
                    &tx,
                    &ntx,
                    &no_passive(),
                )
                .await;
                let mut notes = vec![];
                while let Ok(n) = nrx.try_recv() {
                    notes.push(n);
                }
                (r.map(|_| ()), notes)
            })
        };
        // same bot, different spelling of its nick: still one lock
        let a = run(1, "Bot");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let b = run(2, "bot");
        let (ra, na) = a.await.unwrap();
        let (rb, nb) = b.await.unwrap();
        ra.unwrap();
        rb.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await; // let the fake bot log the last close
        assert_eq!(
            *log.lock().unwrap(),
            vec!["req 1", "end 1", "req 2", "end 2"]
        );
        assert!(na.is_empty(), "first download never waits: {na:?}");
        assert!(nb[0].contains("waiting for another download"), "{nb:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bot_locks_are_per_bot_and_survive_cancelled_waiters() {
        let hub = Hub::start(&[server_json(1, "me", &["#a"])], &no_accounts());
        let h = hub.get("t").unwrap();
        assert!(Arc::ptr_eq(&h.bot_lock("Bot"), &h.bot_lock("bOT")));
        assert!(!Arc::ptr_eq(&h.bot_lock("Bot"), &h.bot_lock("Other")));
        // a waiter that is aborted (= download cancelled) must not keep or steal the lock
        let held = h.bot_lock("Bot").lock_owned().await;
        let l = h.bot_lock("Bot");
        let waiter = tokio::spawn(async move {
            let _g = l.lock_owned().await;
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        waiter.abort();
        let _ = waiter.await;
        drop(held);
        assert!(h.bot_lock("Bot").try_lock_owned().is_ok());
    }

    #[test]
    fn free_space_check_refuses_files_that_cannot_fit() {
        let dir = std::env::temp_dir();
        assert!(ensure_free_space(&dir, 0).is_ok());
        assert!(ensure_free_space(&dir, 1024).is_ok());
        // a not-yet-existing directory is judged by its nearest existing parent
        assert!(ensure_free_space(&dir.join("nope/deeper"), 1024).is_ok());
        let e = ensure_free_space(&dir, u64::MAX / 2).unwrap_err();
        assert!(e.to_string().contains("not enough free disk space"), "{e}");
    }

    /// Needs the local testbed on :6667 (`cargo test -- --ignored --test-threads=1`):
    /// downloads MusicBot pack 2 (4 MB) twice over the SAME connection.
    #[tokio::test]
    #[ignore]
    async fn live_download_from_testbed() {
        let json = r##"{"download_dir":"d","servers":[{"id":"local","host":"127.0.0.1","port":6667,"nick":"hubdl",
            "channels":[{"name":"#music","search":{"command":"!s {query}","reply":"channel"},
            "result_pattern":"#(?P<pack>\\d+)\\s+\\[(?P<size>[^\\]]+)\\]\\s+(?P<name>.+)"}]}]}"##;
        let c = Config::parse(json).unwrap();
        let hub = Hub::start(&c.servers, &no_accounts());
        let h = hub.get("local").unwrap();
        let dir = std::env::temp_dir().join(format!("xdcc-hub-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for _ in 0..2 {
            let (tx, rx) = watch::channel(Progress::default());
            let (ntx, _nrx) = mpsc::unbounded_channel();
            let p = fetch_pack(
                h,
                "MusicBot",
                2,
                &dir,
                Duration::from_secs(10),
                &tx,
                &ntx,
                &no_passive(),
            )
            .await
            .unwrap();
            assert_eq!(std::fs::metadata(&p).unwrap().len(), 4_000_000);
            assert_eq!(rx.borrow().received, 4_000_000);
        }
        assert_eq!(h.status().reconnects, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
