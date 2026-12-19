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

/// Search a single server: send the query to each *joined* channel, collect replies.
///
/// `reply_window` is how long to keep collecting after the queries went out. Note: replies of
/// other searches running at the same time on this server are collected too (deduped by bot+pack).
pub async fn search_server(
    h: &ServerHandle,
    server: &Server,
    query: &str,
    reply_window: Duration,
) -> Result<Vec<SearchResult>> {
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

    let mut rx = h.subscribe(); // before sending, so no reply is missed
    for ch in &joined {
        let cmd = render_command(&ch.search.command, query);
        h.send(Message::new("PRIVMSG", &[&ch.name, &cmd])).await?;
    }

    let deadline = Instant::now() + reply_window;
    let mut results = Vec::new();
    loop {
        let m = match timeout_at(deadline, rx.recv()).await {
            Ok(Ok(m)) => m,
            Ok(Err(RecvError::Lagged(_))) => continue,
            _ => break, // timeout or connection task gone: return what we have
        };
        if m.command != "PRIVMSG" {
            continue;
        }
        let (Some(bot), Some(target), Some(text)) = (m.nick(), m.params.first(), m.params.get(1))
        else {
            continue;
        };
        if let Some((ch, p)) = parsers
            .iter()
            .find(|(ch, _)| ch.name.eq_ignore_ascii_case(target))
            && let Some(r) = p.parse(&server.id, &ch.name, bot, text)
            && (!ch.search.match_query || matches_query(&r.name, query))
        {
            results.push(r);
        }
    }
    Ok(dedupe(results))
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
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn cfg(port: u16, nick: &str) -> Config {
        let json = format!(
            r##"{{"download_dir":"d","servers":[{{"id":"fake","host":"127.0.0.1","port":{port},"nick":"{nick}",
            "channels":[{{"name":"#a","search":{{"command":"@find {{query}}","reply":"channel"}},
            "result_pattern":"xdcc send #(?P<pack>\\d+)\\s+\\[(?P<size>[^\\]]+)\\]\\s+(?P<name>.+)$"}}]}}]}}"##
        );
        Config::parse(&json).unwrap()
    }

    /// Fake server: welcomes, echoes JOIN, answers "@find x" with two lines (one duplicate).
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
                } else if line == "PRIVMSG #a :@find x" {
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
                } else if line == "PRIVMSG #a :@find big buck" {
                    let l = ":Bot!b@h PRIVMSG #a :xdcc send #1 [1MB] Big.Buck.Bunny.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #2 [2MB] Sintel.2010.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #3 [3MB] Tears.of.Steel.mkv\r\n";
                    w.write_all(l.as_bytes()).await.unwrap();
                }
            }
        });
        let c = cfg(port, "me");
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
                } else if let Some(q) = line.strip_prefix("PRIVMSG #a :@find ") {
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
        let c = cfg(port, "me");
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
            {"name":"#movies","search":{"command":"@find {query}","reply":"channel"},
             "result_pattern":"xdcc send #(?P<pack>\\d+)\\s+\\[(?P<size>[^\\]]+)\\]\\s+(?P<name>.+)$"},
            {"name":"#music","search":{"command":"@find {query}","reply":"channel"},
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
