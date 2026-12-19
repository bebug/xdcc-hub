//! Request a pack from a bot over IRC and download it via DCC.

use crate::accounts::AccountStore;
use crate::auth::authenticate;
use crate::client::Client;
use crate::config::Server;
use crate::dcc::{DccSend, Progress, ctcp_payload, download, parse_dcc_send};
use crate::irc::Message;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

/// Connect, join the server's channels, send `xdcc send #pack` to `bot`, wait up to `offer_wait`
/// for its DCC SEND offer and download the file into `dir`.
pub async fn fetch_pack(
    server: &Server,
    bot: &str,
    pack: u32,
    dir: &Path,
    offer_wait: Duration,
    progress: &watch::Sender<Progress>,
    accounts: &Mutex<AccountStore>,
) -> Result<PathBuf> {
    let spec = server.to_spec();
    let mut c = Client::connect(&spec.addr, &spec.nicks).await?;
    authenticate(&mut c, &server.id, &server.auth, accounts).await?;
    for ch in &server.channels {
        c.join(&ch.name).await?;
    }
    let cmd = format!("xdcc send #{pack}");
    c.send(&Message::new("PRIVMSG", &[bot, &cmd])).await?;
    let offer = wait_for_offer(&mut c, bot, offer_wait).await?;
    tracing::info!(file = %offer.filename, size = offer.size, "DCC offer");
    // Keep draining IRC (PING/PONG) while the transfer runs.
    let irc_pump = async { while let Ok(Some(_)) = c.next_message().await {} };
    tokio::select! {
        r = download(&offer, dir, progress) => r,
        _ = irc_pump => bail!("IRC connection closed during transfer"),
    }
}

async fn wait_for_offer(c: &mut Client, bot: &str, wait: Duration) -> Result<DccSend> {
    let deadline = Instant::now() + wait;
    loop {
        let m = timeout_at(deadline, c.next_message())
            .await
            .context("no DCC offer before timeout")??
            .context("connection closed while waiting for offer")?;
        if m.command != "PRIVMSG" || !m.nick().is_some_and(|n| n.eq_ignore_ascii_case(bot)) {
            continue;
        }
        if let Some(offer) = m
            .params
            .get(1)
            .and_then(|t| ctcp_payload(t))
            .and_then(parse_dcc_send)
        {
            return Ok(offer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    /// Needs the local testbed on :6667 (`cargo test -- --ignored`): downloads MusicBot pack 2 (4 MB).
    #[tokio::test]
    #[ignore]
    async fn live_download_from_testbed() {
        let json = r##"{"download_dir":"d","servers":[{"id":"local","host":"127.0.0.1","port":6667,"nick":"hubdl",
            "channels":[{"name":"#music","search":{"command":"@find {query}","reply":"channel"},
            "result_pattern":"(?P<pack>\\d+) (?P<name>.+)"}]}]}"##;
        let c = Config::parse(json).unwrap();
        let dir = std::env::temp_dir().join(format!("xdcc-hub-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, rx) = watch::channel(Progress::default());
        let p = fetch_pack(
            &c.servers[0],
            "MusicBot",
            2,
            &dir,
            Duration::from_secs(10),
            &tx,
            &Mutex::new(AccountStore::open("/nonexistent/accounts.json").unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 4_000_000);
        assert_eq!(rx.borrow().received, 4_000_000);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
