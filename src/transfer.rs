//! Request a pack from a bot over the persistent IRC connection and download it via DCC.

use crate::dcc::{DccSend, Progress, ctcp_payload, download, parse_dcc_send};
use crate::irc::Message;
use crate::status::ConnState;
use crate::supervisor::ServerHandle;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

/// Send `xdcc send #pack` to `bot`, wait up to `offer_wait` for its DCC SEND offer and download
/// the file into `dir`. Uses the server's persistent connection (no new IRC login per download).
pub async fn fetch_pack(
    h: &ServerHandle,
    bot: &str,
    pack: u32,
    dir: &Path,
    offer_wait: Duration,
    progress: &watch::Sender<Progress>,
) -> Result<PathBuf> {
    let status = h.wait_settled(Duration::from_secs(10)).await;
    if status.state != ConnState::Connected {
        bail!(
            "not connected: {}",
            status.error.as_deref().unwrap_or("connecting")
        );
    }
    let mut rx = h.subscribe(); // before the request, so the offer cannot be missed
    let cmd = format!("xdcc send #{pack}");
    h.send(Message::new("PRIVMSG", &[bot, &cmd])).await?;
    let offer = wait_for_offer(&mut rx, bot, offer_wait).await?;
    tracing::info!(file = %offer.filename, size = offer.size, "DCC offer");
    download(&offer, dir, progress).await
}

async fn wait_for_offer(
    rx: &mut broadcast::Receiver<Message>,
    bot: &str,
    wait: Duration,
) -> Result<DccSend> {
    let deadline = Instant::now() + wait;
    loop {
        let m = match timeout_at(deadline, rx.recv()).await {
            Err(_) => bail!("no DCC offer before timeout"),
            Ok(Err(RecvError::Lagged(_))) => continue,
            Ok(Err(RecvError::Closed)) => {
                return Err(anyhow::anyhow!("connection task stopped"))
                    .context("waiting for offer");
            }
            Ok(Ok(m)) => m,
        };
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
    use crate::supervisor::{Hub, tests::no_accounts};

    /// Needs the local testbed on :6667 (`cargo test -- --ignored --test-threads=1`):
    /// downloads MusicBot pack 2 (4 MB) twice over the SAME connection.
    #[tokio::test]
    #[ignore]
    async fn live_download_from_testbed() {
        let json = r##"{"download_dir":"d","servers":[{"id":"local","host":"127.0.0.1","port":6667,"nick":"hubdl",
            "channels":[{"name":"#music","search":{"command":"@find {query}","reply":"channel"},
            "result_pattern":"(?P<pack>\\d+) (?P<name>.+)"}]}]}"##;
        let c = Config::parse(json).unwrap();
        let hub = Hub::start(&c.servers, &no_accounts());
        let h = hub.get("local").unwrap();
        let dir = std::env::temp_dir().join(format!("xdcc-hub-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for _ in 0..2 {
            let (tx, rx) = watch::channel(Progress::default());
            let p = fetch_pack(h, "MusicBot", 2, &dir, Duration::from_secs(10), &tx)
                .await
                .unwrap();
            assert_eq!(std::fs::metadata(&p).unwrap().len(), 4_000_000);
            assert_eq!(rx.borrow().received, 4_000_000);
        }
        assert_eq!(h.status().reconnects, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
