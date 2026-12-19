//! Live search: send the query to every configured channel and collect bot replies until a timeout.

use crate::accounts::AccountStore;
use crate::auth::authenticate;
use crate::client::Client;
use crate::config::Server;
use crate::irc::Message;
use crate::search::{ResultParser, SearchResult, dedupe, render_command};
use anyhow::Result;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

/// Search a single server: connect, join all channels, send the query to each, collect replies.
///
/// `reply_window` is how long to keep collecting after the queries went out.
pub async fn search_server(
    server: &Server,
    query: &str,
    reply_window: Duration,
    accounts: &Mutex<AccountStore>,
) -> Result<Vec<SearchResult>> {
    let spec = server.to_spec();
    let addr = spec.addr.clone();
    let mut c = Client::connect(&addr, &spec.nicks).await?;
    authenticate(&mut c, &server.id, &server.auth, accounts).await?;
    let mut parsers = Vec::new();
    for ch in &server.channels {
        c.join(&ch.name).await?;
        parsers.push((ch, ResultParser::new(ch)?));
    }

    // Wait until our own JOINs are echoed (max 10 s), then send the queries.
    let mut pending: HashSet<String> = server
        .channels
        .iter()
        .map(|ch| ch.name.to_lowercase())
        .collect();
    let join_deadline = Instant::now() + Duration::from_secs(10);
    while !pending.is_empty() {
        match timeout_at(join_deadline, c.next_message()).await {
            Ok(Ok(Some(m))) => {
                if m.command == "JOIN"
                    && m.nick() == Some(c.nick.as_str())
                    && let Some(ch) = m.params.first()
                {
                    pending.remove(&ch.to_lowercase());
                }
            }
            Ok(Ok(None)) | Ok(Err(_)) | Err(_) => break,
        }
    }
    for ch in &server.channels {
        let cmd = render_command(&ch.search.command, query);
        c.send(&Message::new("PRIVMSG", &[&ch.name, &cmd])).await?;
    }

    let deadline = Instant::now() + reply_window;
    let mut results = Vec::new();
    loop {
        let m = match timeout_at(deadline, c.next_message()).await {
            Ok(Ok(Some(m))) => m,
            _ => break, // timeout, EOF or error: return what we have
        };
        if m.command != "PRIVMSG" {
            continue;
        }
        let (Some(bot), Some(target), Some(text)) = (m.nick(), m.params.first(), m.params.get(1))
        else {
            continue;
        };
        if bot == c.nick {
            continue;
        }
        if let Some((ch, p)) = parsers
            .iter()
            .find(|(ch, _)| ch.name.eq_ignore_ascii_case(target))
            && let Some(r) = p.parse(&server.id, &ch.name, bot, text)
        {
            results.push(r);
        }
    }
    Ok(dedupe(results))
}

/// Search all servers in parallel. Servers that fail are logged and skipped.
pub async fn search_all(
    servers: &[Server],
    query: &str,
    reply_window: Duration,
    accounts: &Arc<Mutex<AccountStore>>,
) -> Vec<SearchResult> {
    let mut set = JoinSet::new();
    for s in servers {
        let s = s.clone();
        let q = query.to_string();
        let accounts = Arc::clone(accounts);
        set.spawn(async move {
            let r = search_server(&s, &q, reply_window, &accounts).await;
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

    fn no_accounts() -> Mutex<AccountStore> {
        Mutex::new(AccountStore::open("/nonexistent/accounts.json").unwrap())
    }
    use crate::config::Config;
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
                    let l = ":Bot!b@h PRIVMSG #a :xdcc send #1 [1MB] one.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #1 [1MB] one.mkv\r\n\
                             :Bot!b@h PRIVMSG #a :chatter\r\n\
                             :Bot!b@h PRIVMSG #a :xdcc send #2 [2MB] two.mkv\r\n";
                    w.write_all(l.as_bytes()).await.unwrap();
                }
            }
        });
        let c = cfg(port, "me");
        let r = search_server(
            &c.servers[0],
            "x",
            Duration::from_millis(300),
            &no_accounts(),
        )
        .await
        .unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].name, "two.mkv");
        assert_eq!(r[0].bot, "Bot");
    }

    /// Needs the local testbed on :6667 (`cargo test -- --ignored`).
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
        let r = search_all(
            &c.servers,
            "big",
            Duration::from_secs(3),
            &Arc::new(no_accounts()),
        )
        .await;
        assert!(r.iter().any(|x| x.channel == "#movies"), "{r:?}");
        assert!(r.iter().any(|x| x.channel == "#music"), "{r:?}");
    }
}
