//! DCC SEND offer parsing (CTCP payload) and filename sanitising.

use anyhow::{Context, Result, bail};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DccSend {
    pub filename: String,
    pub ip: IpAddr,
    /// 0 means passive/reverse DCC (a `token` is then present).
    pub port: u16,
    pub size: u64,
    pub token: Option<String>,
}

impl DccSend {
    pub fn is_passive(&self) -> bool {
        self.port == 0
    }
}

/// Extract the CTCP payload from a PRIVMSG/NOTICE text (`\x01...\x01`).
pub fn ctcp_payload(text: &str) -> Option<&str> {
    let t = text.strip_prefix('\x01')?;
    Some(t.strip_suffix('\x01').unwrap_or(t))
}

/// Parse `DCC SEND <file> <ip> <port> [<size>] [<token>]`. The IP is a decimal u32 (network order
/// as integer); dotted or IPv6 text is accepted too. Quoted filenames may contain spaces.
pub fn parse_dcc_send(payload: &str) -> Option<DccSend> {
    let rest = payload.trim().strip_prefix("DCC")?.trim_start();
    let rest = strip_word_ci(rest, "SEND")?.trim_start();
    let (filename, rest) = if let Some(q) = rest.strip_prefix('"') {
        let (name, tail) = q.split_once('"')?;
        (name.to_string(), tail)
    } else {
        let (name, tail) = rest.split_once(' ')?;
        (name.to_string(), tail)
    };
    let mut it = rest.split_whitespace();
    let ip = parse_ip(it.next()?)?;
    let port: u16 = it.next()?.parse().ok()?;
    let size: u64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let token = it.next().map(str::to_string);
    let filename = sanitize_filename(&filename)?;
    Some(DccSend {
        filename,
        ip,
        port,
        size,
        token,
    })
}

fn strip_word_ci<'a>(s: &'a str, w: &str) -> Option<&'a str> {
    let head = s.get(..w.len())?;
    head.eq_ignore_ascii_case(w).then(|| &s[w.len()..])
}

fn parse_ip(s: &str) -> Option<IpAddr> {
    if let Ok(n) = s.parse::<u32>() {
        return Some(IpAddr::V4(Ipv4Addr::from(n)));
    }
    s.parse().ok()
}

/// Reduce an offered name to a safe single path component (no dirs, no `..`, no NUL).
pub fn sanitize_filename(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim().trim_start_matches('.').to_string();
    (!clean.is_empty()).then_some(clean)
}

/// Download progress snapshot (`total` is 0 if the sender didn't announce a size).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub received: u64,
    pub total: u64,
}

/// Active DCC download: connect to the sender, stream to `<dir>/<name>.part`, send 32-bit
/// big-endian ACKs of the (wrapping) byte count, rename on completion. Returns the final path.
pub async fn download(
    offer: &DccSend,
    dir: &Path,
    progress: &watch::Sender<Progress>,
) -> Result<PathBuf> {
    if offer.is_passive() {
        bail!("passive offer: use download_passive");
    }
    let stream = TcpStream::connect(SocketAddr::new(offer.ip, offer.port))
        .await
        .context("DCC connect")?;
    receive(stream, offer, dir, progress).await
}

/// Passive (reverse) DCC: we listen, the bot connects to us. Accepts exactly ONE connection
/// within `accept_timeout`, then receives like an active transfer.
pub async fn download_passive(
    offer: &DccSend,
    listener: tokio::net::TcpListener,
    accept_timeout: std::time::Duration,
    dir: &Path,
    progress: &watch::Sender<Progress>,
) -> Result<PathBuf> {
    let (stream, peer) = tokio::time::timeout(accept_timeout, listener.accept())
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "the bot did not connect to our port within {} s (port forwarding / passive_ip correct?)",
                accept_timeout.as_secs()
            )
        })?
        .context("accept passive DCC connection")?;
    drop(listener); // one connection only
    tracing::info!(%peer, "passive DCC connection");
    receive(stream, offer, dir, progress).await
}

async fn receive(
    mut stream: TcpStream,
    offer: &DccSend,
    dir: &Path,
    progress: &watch::Sender<Progress>,
) -> Result<PathBuf> {
    tokio::fs::create_dir_all(dir).await?;
    let final_path = dir.join(&offer.filename);
    let part_path = dir.join(format!("{}.part", offer.filename));
    let mut file = File::create(&part_path).await?;
    // Removes the .part file if we bail out or the task is cancelled (dropped).
    let mut guard = PartGuard(Some(part_path.clone()));
    let mut buf = vec![0u8; 64 * 1024];
    let mut received: u64 = 0;
    let _ = progress.send(Progress {
        received,
        total: offer.size,
    });
    while offer.size == 0 || received < offer.size {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).await?;
        received += n as u64;
        // ACK failures after the sender is done are harmless; ignore them.
        let _ = stream.write_all(&(received as u32).to_be_bytes()).await;
        let _ = progress.send(Progress {
            received,
            total: offer.size,
        });
    }
    file.flush().await?;
    drop(file);
    if offer.size != 0 && received != offer.size {
        bail!("incomplete transfer: {received} of {} bytes", offer.size);
    }
    tokio::fs::rename(&part_path, &final_path).await?;
    guard.0 = None;
    Ok(final_path)
}

/// Deletes the partial file on drop unless disarmed (set to `None`).
struct PartGuard(Option<PathBuf>);

impl Drop for PartGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Where to listen for passive DCC and which address to tell the bot.
#[derive(Debug, Clone)]
pub struct PassiveCfg {
    /// Our public IPv4 as the bot must reach it. `None` = passive DCC unavailable.
    pub ip: Option<Ipv4Addr>,
    pub ports: std::ops::RangeInclusive<u16>,
    pub accept_timeout: std::time::Duration,
}

/// Listen on the first free port of `ports` (all interfaces).
pub async fn bind_in_range(
    ports: &std::ops::RangeInclusive<u16>,
) -> Result<tokio::net::TcpListener> {
    for p in ports.clone() {
        if let Ok(l) = tokio::net::TcpListener::bind(("0.0.0.0", p)).await {
            return Ok(l);
        }
    }
    bail!(
        "no free port in download.passive_ports ({}-{})",
        ports.start(),
        ports.end()
    )
}

/// Our answer to a passive offer: the same DCC SEND with our address, port and the bot's token.
pub fn passive_reply(bot: &str, offer: &DccSend, ip: Ipv4Addr, port: u16) -> crate::irc::Message {
    let name = if offer.filename.contains(' ') {
        format!("\"{}\"", offer.filename)
    } else {
        offer.filename.clone()
    };
    let token = offer.token.as_deref().unwrap_or("0");
    let text = format!(
        "\x01DCC SEND {name} {} {port} {} {token}\x01",
        u32::from(ip),
        offer.size
    );
    crate::irc::Message::new("PRIVMSG", &[bot, &text])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("xdcc-hub-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn offer(port: u16, name: &str, size: u64) -> DccSend {
        DccSend {
            filename: name.into(),
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
            size,
            token: None,
        }
    }

    #[tokio::test]
    async fn downloads_and_acks() {
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let sent = data.clone();
        let srv = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(&sent).await.unwrap();
            // Read ACKs until the last one equals the total length (u32 BE).
            let mut acc = Vec::new();
            let mut b = [0u8; 4096];
            loop {
                let n = s.read(&mut b).await.unwrap();
                if n == 0 {
                    break;
                }
                acc.extend_from_slice(&b[..n]);
                let k = acc.len() - acc.len() % 4;
                if k >= 4 {
                    let last = u32::from_be_bytes(acc[k - 4..k].try_into().unwrap());
                    if last as usize == sent.len() {
                        return last;
                    }
                }
            }
            0
        });
        let dir = tmpdir("dl");
        let (tx, rx) = watch::channel(Progress::default());
        let p = download(&offer(port, "f.bin", data.len() as u64), &dir, &tx)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), data);
        assert_eq!(
            *rx.borrow(),
            Progress {
                received: 200_000,
                total: 200_000
            }
        );
        assert_eq!(srv.await.unwrap(), 200_000);
        assert!(!dir.join("f.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn incomplete_transfer_fails() {
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(&[1u8; 10]).await.unwrap();
        });
        let dir = tmpdir("inc");
        let (tx, _rx) = watch::channel(Progress::default());
        assert!(
            download(&offer(port, "x.bin", 100), &dir, &tx)
                .await
                .is_err()
        );
        assert!(!dir.join("x.bin").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn aborted_download_removes_part_file() {
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(&[1u8; 1000]).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });
        let dir = tmpdir("abort");
        let (tx, mut rx) = watch::channel(Progress::default());
        let d2 = dir.clone();
        let h = tokio::spawn(async move { download(&offer(port, "a.bin", 5000), &d2, &tx).await });
        while rx.borrow_and_update().received < 1000 {
            rx.changed().await.unwrap();
        }
        assert!(dir.join("a.bin.part").exists());
        h.abort();
        let _ = h.await;
        assert!(!dir.join("a.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_u32_ip() {
        let d = parse_dcc_send("DCC SEND Big.Buck.mkv 2130706433 40000 24000000").unwrap();
        assert_eq!(d.ip, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(d.port, 40000);
        assert_eq!(d.size, 24_000_000);
        assert_eq!(d.filename, "Big.Buck.mkv");
        assert!(!d.is_passive());
    }

    #[test]
    fn parses_quoted_and_passive() {
        let d = parse_dcc_send("DCC SEND \"My File.mkv\" 3232235777 0 100 tok42").unwrap();
        assert_eq!(d.filename, "My File.mkv");
        assert_eq!(d.ip.to_string(), "192.168.1.1");
        assert!(d.is_passive());
        assert_eq!(d.token.as_deref(), Some("tok42"));
    }

    #[test]
    fn rejects_garbage_and_traversal() {
        assert!(parse_dcc_send("DCC CHAT chat 1 2").is_none());
        assert!(parse_dcc_send("DCC SEND f notanip 1 2").is_none());
        let d = parse_dcc_send("DCC SEND ../../etc/passwd 2130706433 1 2").unwrap();
        assert_eq!(d.filename, "passwd");
        assert!(sanitize_filename("..").is_none());
    }

    #[test]
    fn extracts_ctcp() {
        assert_eq!(
            ctcp_payload("\x01DCC SEND a 1 2 3\x01"),
            Some("DCC SEND a 1 2 3")
        );
        assert_eq!(ctcp_payload("plain"), None);
    }
}
