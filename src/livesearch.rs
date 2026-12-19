//! Live search: send the query to every joined channel of every server (over the persistent
//! connections) and collect bot replies until a timeout.

use crate::config::{Channel, Server};
use crate::irc::Message;
use crate::search::{ResultParser, SearchResult, dedupe, matches_query, render_command};
use crate::status::{ChanState, ConnState};
use crate::supervisor::{Hub, ServerHandle};
use anyhow::{Result, bail};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

/// How long to wait for a connection that is still joining its channels.
const SETTLE_WAIT: Duration = Duration::from_secs(10);

/// Does a message (`command` to `target`) count as an answer for a channel configured with
/// `reply` mode? `to_me` = the target is our own nick.
pub(crate) fn reply_applies(
    reply: &str,
    command: &str,
    target: &str,
    channel: &str,
    to_me: bool,
) -> bool {
    match reply {
        "channel" => target.eq_ignore_ascii_case(channel),
        "notice" => to_me && command == "NOTICE",
        "private" => to_me,
        _ => false,
    }
}

/// How long a search on one server may take.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Wait this long for the first reply.
    pub first_wait: Duration,
    /// Stop this long after the last new result.
    pub idle: Duration,
    /// Never longer than this in total.
    pub max: Duration,
    /// Minimum time between two search commands on the same server (flood protection).
    pub min_gap: Duration,
}

impl Timing {
    /// Fixed window (the old behaviour): collect for exactly `d`.
    pub fn fixed(d: Duration) -> Self {
        Self {
            first_wait: d,
            idle: d,
            max: d,
            min_gap: Duration::ZERO,
        }
    }
}

impl From<&crate::config::SearchSettings> for Timing {
    fn from(s: &crate::config::SearchSettings) -> Self {
        Self {
            first_wait: Duration::from_millis(s.first_wait_ms),
            idle: Duration::from_millis(s.idle_ms),
            max: Duration::from_millis(s.max_ms),
            min_gap: Duration::from_millis(s.min_gap_ms),
        }
    }
}

/// Search a single server and collect everything (fixed window). See [`search_server_stream`].
pub async fn search_server(
    h: &ServerHandle,
    server: &Server,
    query: &str,
    reply_window: Duration,
) -> Result<Vec<SearchResult>> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    search_server_stream(h, server, query, Timing::fixed(reply_window), &tx).await?;
    drop(tx);
    let mut all = Vec::new();
    while let Some(r) = rx.recv().await {
        all.push(r);
    }
    Ok(dedupe(all))
}

/// Search a single server: send the query to each *joined* channel and push every new result
/// into `out` as soon as it arrives (deduped by bot+pack). Returns when the [`Timing`] says so.
///
/// Only one search runs per server at a time (bot replies carry no request id); others queue on
/// the server's search lock.
pub async fn search_server_stream(
    h: &ServerHandle,
    server: &Server,
    query: &str,
    timing: Timing,
    out: &tokio::sync::mpsc::UnboundedSender<SearchResult>,
) -> Result<()> {
    let _search_guard = h.lock_search().await;
    let status = h.wait_settled(SETTLE_WAIT).await;
    if status.state != ConnState::Connected {
        bail!(
            "not connected: {}",
            status.error.as_deref().unwrap_or("connecting")
        );
    }
    let joined: Vec<&Channel> = server
        .channels
        .iter()
        .filter(|ch| !ch.join_only)
        .filter(|ch| {
            status
                .channels
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(&ch.name) && s.state == ChanState::Joined)
        })
        .collect();
    if joined.is_empty() {
        bail!("no channel joined");
    }
    let mut parsers = Vec::new();
    for ch in &joined {
        parsers.push((*ch, ResultParser::new(ch)?));
    }

    h.pace_search(timing.min_gap).await;
    let me = status.nick.clone().unwrap_or_default();
    let mut rx = h.subscribe(); // before sending, so no reply is missed
    for ch in &joined {
        let cmd = render_command(&ch.search.command, query);
        h.send(Message::new("PRIVMSG", &[&ch.name, &cmd])).await?;
    }

    let start = Instant::now();
    let hard_stop = start + timing.max;
    let mut deadline = (start + timing.first_wait).min(hard_stop);
    let mut seen = std::collections::HashSet::new();
    loop {
        let m = match timeout_at(deadline, rx.recv()).await {
            Ok(Ok(m)) => m,
            Ok(Err(RecvError::Lagged(_))) => continue,
            _ => break, // timeout or connection task gone
        };
        if m.command != "PRIVMSG" && m.command != "NOTICE" {
            continue;
        }
        let (Some(bot), Some(target), Some(text)) = (m.nick(), m.params.first(), m.params.get(1))
        else {
            continue;
        };
        let to_me = target.eq_ignore_ascii_case(&me);
        for (ch, p) in &parsers {
            if !reply_applies(&ch.search.reply, &m.command, target, &ch.name, to_me) {
                continue;
            }
            if let Some(r) = p.parse(&server.id, &ch.name, bot, text)
                && (!ch.search.match_query || matches_query(&r.name, query))
            {
                if seen.insert((r.bot.clone(), r.pack)) {
                    if out.send(r).is_err() {
                        return Ok(()); // nobody listens anymore
                    }
                    deadline = (Instant::now() + timing.idle).min(hard_stop);
                }
                break; // a private reply cannot be attributed to more than one channel
            }
        }
    }
    Ok(())
}

/// A server that could not be searched (not connected, no channel joined, ...).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ServerFailure {
    pub server: String,
    pub error: String,
}

/// Search all servers in parallel, streaming results into `out` and failures into `fail`.
/// Returns when every server is done.
pub async fn search_all_stream(
    hub: &Hub,
    servers: &[Server],
    query: &str,
    timing: Timing,
    out: &tokio::sync::mpsc::UnboundedSender<SearchResult>,
    fail: &tokio::sync::mpsc::UnboundedSender<ServerFailure>,
) {
    let mut set = JoinSet::new();
    for s in servers {
        let Some(h) = hub.get(&s.id).cloned() else {
            continue;
        };
        let (s, q) = (s.clone(), query.to_string());
        let (out, fail) = (out.clone(), fail.clone());
        set.spawn(async move {
            if let Err(e) = search_server_stream(&h, &s, &q, timing, &out).await {
                tracing::warn!(server = %s.id, "search failed: {e:#}");
                let _ = fail.send(ServerFailure {
                    server: s.id.clone(),
                    error: format!("{e:#}"),
                });
            }
        });
    }
    while set.join_next().await.is_some() {}
}

/// Search all servers in parallel. Servers that fail are logged and skipped.
pub async fn search_all(
    hub: &Hub,
    servers: &[Server],
    query: &str,
    reply_window: Duration,
) -> Vec<SearchResult> {
    let mut set = JoinSet::new();
    for s in servers {
        let Some(h) = hub.get(&s.id).cloned() else {
            continue;
        };
        let s = s.clone();
        let q = query.to_string();
        set.spawn(async move {
            let r = search_server(&h, &s, &q, reply_window).await;
            (s.id, r)
        });
    }
    let mut all = Vec::new();
    while let Some(j) = set.join_next().await {
        match j {
            Ok((_, Ok(r))) => all.extend(r),
            Ok((id, Err(e))) => tracing::warn!(server = %id, "search failed: {e:#}"),
            Err(e) => tracing::warn!("search task panicked: {e}"),
        }
    }
    dedupe(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::supervisor::tests::no_accounts;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn cfg(port: u16, nick: &str) -> Config {
        let json = format!(
            r##"{{"download_dir":"d","servers":[{{"id":"fake","host":"127.0.0.1","port":{port},"nick":"{nick}",
            "channels":[{{"name":"#a","search":{{"command":"!s {{query}}","reply":"channel"}},
            "result_pattern":"xdcc send #(?P<pack>\\d+)\\s+\\[(?P<size>[^\\]]+)\\]\\s+(?P<name>.+)$"}}]}}]}}"##
        );
        Config::parse(&json).unwrap()
    }

    /// Fake server: welcomes, echoes JOIN, answers "!s x" with two lines (one duplicate).
    #[tokio::test]
    async fn collects_bot_replies() {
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
                } else if line == "PRIVMSG #a :!s x" {
                    let l = ":Bot!b@h PRIVMSG #a :xdcc send #1 [1MB] one.x.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #1 [1MB] one.x.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :chatter\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #2 [2MB] two.x.mkv\r\n";
                    w.write_all(l.as_bytes()).await.unwrap();
                }
            }
        });
        let c = cfg(port, "me");
        let hub = Hub::start(&c.servers, &no_accounts());
        let r = search_server(
            hub.get("fake").unwrap(),
            &c.servers[0],
            "x",
            Duration::from_millis(300),
        )
        .await
        .unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].name, "two.x.mkv");
        assert_eq!(r[0].bot, "Bot");
    }

    /// Bots answer EVERY user's search in the channel. Replies that do not contain our query
    /// words (= answers to somebody else) must not show up in our results.
    #[tokio::test]
    async fn ignores_replies_to_other_users_searches() {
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
                } else if line == "PRIVMSG #a :!s big buck" {
                    let l = ":Bot!b@h PRIVMSG #a :xdcc send #1 [1MB] Big.Buck.Bunny.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #2 [2MB] Sintel.2010.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #3 [3MB] Tears.of.Steel.mkv\r\n";
                    w.write_all(l.as_bytes()).await.unwrap();
                }
            }
        });
        let mut c = cfg(port, "me");
        c.servers[0].channels[0].search.match_query = true;
        let hub = Hub::start(&c.servers, &no_accounts());
        let r = search_server(
            hub.get("fake").unwrap(),
            &c.servers[0],
            "big buck",
            Duration::from_millis(300),
        )
        .await
        .unwrap();
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0].name, "Big.Buck.Bunny.mkv");
    }

    /// Two searches at the same time on the same server must not receive each other's results.
    #[tokio::test]
    async fn concurrent_searches_do_not_mix() {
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
                } else if let Some(q) = line.strip_prefix("PRIVMSG #a :!s ") {
                    let name = if q == "alpha" {
                        "Alpha.File.mkv"
                    } else {
                        "Beta.File.mkv"
                    };
                    let n = if q == "alpha" { 1 } else { 2 };
                    let l = format!(":Bot!b@h PRIVMSG #a :xdcc send #{n} [1MB] {name}\r\n");
                    w.write_all(l.as_bytes()).await.unwrap();
                }
            }
        });
        let mut c = cfg(port, "me");
        c.servers[0].channels[0].search.match_query = true;
        let hub = Hub::start(&c.servers, &no_accounts());
        let h = hub.get("fake").unwrap();
        let (a, b) = tokio::join!(
            search_server(h, &c.servers[0], "alpha", Duration::from_millis(400)),
            search_server(h, &c.servers[0], "beta", Duration::from_millis(400)),
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a[0].name, "Alpha.File.mkv");
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(b[0].name, "Beta.File.mkv");
    }

    #[test]
    fn reply_modes() {
        // channel: only messages to that channel, never private ones
        assert!(reply_applies("channel", "PRIVMSG", "#a", "#a", false));
        assert!(reply_applies("channel", "NOTICE", "#A", "#a", false));
        assert!(!reply_applies("channel", "NOTICE", "me", "#a", true));
        assert!(!reply_applies("channel", "PRIVMSG", "#b", "#a", false));
        // notice: only NOTICEs to our nick
        assert!(reply_applies("notice", "NOTICE", "me", "#a", true));
        assert!(!reply_applies("notice", "PRIVMSG", "me", "#a", true));
        assert!(!reply_applies("notice", "NOTICE", "#a", "#a", false));
        // private: PRIVMSG or NOTICE to our nick, nothing from the channel
        assert!(reply_applies("private", "PRIVMSG", "me", "#a", true));
        assert!(reply_applies("private", "NOTICE", "me", "#a", true));
        assert!(!reply_applies("private", "PRIVMSG", "#a", "#a", false));
    }

    /// Bot answers per NOTICE to our nick; chatter in the channel (other users' searches) is ignored.
    #[tokio::test]
    async fn notice_mode_reads_private_notices_only() {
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
                } else if line == "PRIVMSG #a :!s mkv" {
                    let l = ":Bot!b@h NOTICE me :xdcc send #1 [1MB] mine.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #2 [2MB] public.mkv\r\n\
                             :Bot!b@h PRIVMSG me :xdcc send #3 [3MB] private-msg.mkv\r\n";
                    w.write_all(l.as_bytes()).await.unwrap();
                }
            }
        });
        let mut c = cfg(port, "me");
        c.servers[0].channels[0].search.reply = "notice".into();
        let hub = Hub::start(&c.servers, &no_accounts());
        let r = search_server(
            hub.get("fake").unwrap(),
            &c.servers[0],
            "mkv",
            Duration::from_millis(300),
        )
        .await
        .unwrap();
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0].name, "mine.mkv");
        assert_eq!(r[0].channel, "#a");
    }

    /// The second search must wait until the first one is done (no overlapping query windows).
    #[tokio::test]
    async fn searches_on_one_server_are_serialized() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let order = Arc::new(Mutex::new(Vec::<String>::new()));
        let o2 = Arc::clone(&order);
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r).lines();
            while let Some(line) = r.next_line().await.unwrap() {
                if line.starts_with("NICK") {
                    w.write_all(b":s 001 me :hi\r\n").await.unwrap();
                } else if line == "JOIN #a" {
                    w.write_all(b":me!u@h JOIN #a\r\n").await.unwrap();
                } else if let Some(q) = line.strip_prefix("PRIVMSG #a :!s ") {
                    o2.lock()
                        .unwrap()
                        .push(format!("{q}@{:?}", std::time::Instant::now()));
                }
            }
        });
        let c = cfg(port, "me");
        let hub = Hub::start(&c.servers, &no_accounts());
        let h = hub.get("fake").unwrap();
        let t0 = std::time::Instant::now();
        let _ = tokio::join!(
            search_server(h, &c.servers[0], "one", Duration::from_millis(400)),
            search_server(h, &c.servers[0], "two", Duration::from_millis(400)),
        );
        assert!(
            t0.elapsed() >= Duration::from_millis(800),
            "{:?}",
            t0.elapsed()
        );
        assert_eq!(order.lock().unwrap().len(), 2);
    }

    /// Fake server that answers "!s x" with replies at the given delays (ms) after the query.
    async fn slow_bot(delays: Vec<u64>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, w) = s.into_split();
            let w = std::sync::Arc::new(tokio::sync::Mutex::new(w));
            let mut r = BufReader::new(r).lines();
            while let Some(line) = r.next_line().await.unwrap() {
                if line.starts_with("NICK") {
                    w.lock()
                        .await
                        .write_all(b":s 001 me :hi\r\n")
                        .await
                        .unwrap();
                } else if line == "JOIN #a" {
                    w.lock()
                        .await
                        .write_all(b":me!u@h JOIN #a\r\n")
                        .await
                        .unwrap();
                } else if line == "PRIVMSG #a :!s x" {
                    for (i, d) in delays.iter().copied().enumerate() {
                        let w = w.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(d)).await;
                            let l = format!(
                                ":Bot!b@h PRIVMSG #a :xdcc send #{} [1MB] file{}.x.mkv\r\n",
                                i + 1,
                                i + 1
                            );
                            let _ = w.lock().await.write_all(l.as_bytes()).await;
                        });
                    }
                }
            }
        });
        port
    }

    async fn run_stream(port: u16, t: Timing) -> (Vec<SearchResult>, Duration) {
        let c = cfg(port, "me");
        let hub = Hub::start(&c.servers, &no_accounts());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let t0 = std::time::Instant::now();
        search_server_stream(hub.get("fake").unwrap(), &c.servers[0], "x", t, &tx)
            .await
            .unwrap();
        let took = t0.elapsed();
        drop(tx);
        let mut v = vec![];
        while let Some(r) = rx.recv().await {
            v.push(r);
        }
        (v, took)
    }

    #[tokio::test]
    async fn consecutive_searches_on_one_server_respect_min_gap() {
        let port = slow_bot(vec![50]).await;
        let c = cfg(port, "me");
        let hub = Hub::start(&c.servers, &no_accounts());
        let h = hub.get("fake").unwrap();
        let t = Timing {
            first_wait: ms(1000),
            idle: ms(100),
            max: ms(2000),
            min_gap: ms(700),
        };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let t0 = std::time::Instant::now();
        search_server_stream(h, &c.servers[0], "x", t, &tx)
            .await
            .unwrap();
        let first_done = t0.elapsed();
        assert!(
            first_done < ms(700),
            "the first search is not delayed: {first_done:?}"
        );
        // the second command may only go out 700 ms after the first one was sent
        let before = std::time::Instant::now();
        search_server_stream(h, &c.servers[0], "x", t, &tx)
            .await
            .unwrap();
        let second = before.elapsed();
        assert!(
            t0.elapsed() >= ms(700) + ms(50),
            "gap kept: {:?}",
            t0.elapsed()
        );
        assert!(second >= ms(400), "second search had to wait: {second:?}");
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A slow bot (first reply after 400 ms) is still found; the search ends shortly after the
    /// last result that arrived within the idle time, not at the long first_wait.
    #[tokio::test]
    async fn streaming_waits_for_slow_first_reply_then_stops_when_idle() {
        let port = slow_bot(vec![400, 550, 1500]).await;
        let t = Timing {
            first_wait: ms(2000),
            idle: ms(300),
            max: ms(5000),
            min_gap: Duration::ZERO,
        };
        let (r, took) = run_stream(port, t).await;
        assert_eq!(r.len(), 2, "{r:?}"); // reply at 1500 ms comes after the idle stop (550+300)
        assert!(took >= ms(800) && took < ms(1300), "{took:?}");
    }

    /// No reply at all: ends after first_wait.
    #[tokio::test]
    async fn streaming_without_replies_ends_after_first_wait() {
        let port = slow_bot(vec![]).await;
        let t = Timing {
            first_wait: ms(400),
            idle: ms(300),
            max: ms(5000),
            min_gap: Duration::ZERO,
        };
        let (r, took) = run_stream(port, t).await;
        assert!(r.is_empty());
        assert!(took >= ms(400) && took < ms(900), "{took:?}");
    }

    /// A bot that keeps talking cannot hold the search longer than `max`.
    #[tokio::test]
    async fn streaming_is_capped_by_max() {
        let port = slow_bot((1..=30).map(|i| i * 100).collect()).await;
        let t = Timing {
            first_wait: ms(1000),
            idle: ms(500),
            max: ms(700),
            min_gap: Duration::ZERO,
        };
        let (r, took) = run_stream(port, t).await;
        assert!(!r.is_empty());
        assert!(took >= ms(650) && took < ms(1100), "{took:?}");
    }

    /// A channel the server refuses (474) is skipped, and if nothing is joined we get an error.
    #[tokio::test]
    async fn refused_channel_is_reported_not_searched() {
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
                    w.write_all(b":s 474 me #a :Cannot join channel (+b)\r\n")
                        .await
                        .unwrap();
                }
            }
        });
        let c = cfg(port, "me");
        let hub = Hub::start(&c.servers, &no_accounts());
        let e = search_server(
            hub.get("fake").unwrap(),
            &c.servers[0],
            "x",
            Duration::from_millis(100),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("no channel joined"), "{e}");
        let st = hub.get("fake").unwrap().status();
        assert!(st.channels[0].error.as_deref().unwrap().contains("474"));
    }

    /// Needs the local testbed on :6667 (`cargo test -- --ignored --test-threads=1`).
    #[tokio::test]
    #[ignore]
    async fn live_search_big_hits_movies_and_music() {
        let json = r##"{"download_dir":"d","servers":[{"id":"local","host":"127.0.0.1","port":6667,"nick":"hubsearch",
            "channels":[
            {"name":"#movies","search":{"command":"!s {query}","reply":"channel"},
             "result_pattern":"xdcc send #(?P<pack>\\d+)\\s+\\[(?P<size>[^\\]]+)\\]\\s+(?P<name>.+)$"},
            {"name":"#music","search":{"command":"!s {query}","reply":"channel"},
             "result_pattern":"xdcc send #(?P<pack>\\d+)\\s+\\[(?P<size>[^\\]]+)\\]\\s+(?P<name>.+)$"}]}]}"##;
        let c = Config::parse(json).unwrap();
        let hub = Hub::start(&c.servers, &no_accounts());
        let r = search_all(&hub, &c.servers, "big", Duration::from_secs(3)).await;
        assert!(r.iter().any(|x| x.channel == "#movies"), "{r:?}");
        assert!(r.iter().any(|x| x.channel == "#music"), "{r:?}");
        // second search reuses the same connection (no new JOINs / auth)
        let r2 = search_all(&hub, &c.servers, "big", Duration::from_secs(3)).await;
        assert_eq!(r.len(), r2.len());
        assert_eq!(hub.get("local").unwrap().status().reconnects, 0);
    }
}
