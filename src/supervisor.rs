//! Per-server supervisor: connect, join, forward messages; reconnect with backoff.

use crate::backoff::Backoff;
use crate::client::Client;
use crate::irc::Message;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub addr: String,
    pub nicks: Vec<String>,
    pub channels: Vec<String>,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
}

/// Runs forever (until the receiver is dropped). Every message from the server is forwarded to `tx`.
pub async fn run(spec: ServerSpec, tx: mpsc::Sender<Message>) {
    let mut backoff = Backoff::new(spec.backoff_base, spec.backoff_max);
    loop {
        match session(&spec, &tx, &mut backoff).await {
            Ok(()) => tracing::warn!(addr = %spec.addr, "connection closed"),
            Err(e) => tracing::warn!(addr = %spec.addr, "session error: {e:#}"),
        }
        if tx.is_closed() {
            return;
        }
        tokio::time::sleep(backoff.next_delay()).await;
    }
}

async fn session(
    spec: &ServerSpec,
    tx: &mpsc::Sender<Message>,
    backoff: &mut Backoff,
) -> anyhow::Result<()> {
    let mut c = Client::connect(&spec.addr, &spec.nicks).await?;
    backoff.reset();
    for ch in &spec.channels {
        c.join(ch).await?;
    }
    while let Some(m) = c.next_message().await? {
        if tx.send(m).await.is_err() {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    /// Fake server that welcomes, then drops the connection; the supervisor must reconnect and rejoin.
    #[tokio::test]
    async fn reconnects_and_rejoins() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let srv = tokio::spawn(async move {
            let mut joins = 0;
            while joins < 2 {
                let (s, _) = l.accept().await.unwrap();
                let (r, mut w) = s.into_split();
                let mut r = BufReader::new(r).lines();
                while let Some(line) = r.next_line().await.unwrap() {
                    if line.starts_with("NICK") {
                        w.write_all(b":s 001 n :hi\r\n").await.unwrap();
                    } else if line == "JOIN #a" {
                        joins += 1;
                        break; // drop connection
                    }
                }
            }
            joins
        });
        let (tx, _rx) = mpsc::channel(16);
        let spec = ServerSpec {
            addr,
            nicks: vec!["n".into()],
            channels: vec!["#a".into()],
            backoff_base: Duration::from_millis(10),
            backoff_max: Duration::from_millis(50),
        };
        let h = tokio::spawn(run(spec, tx));
        let joins = tokio::time::timeout(Duration::from_secs(5), srv)
            .await
            .expect("no reconnect")
            .unwrap();
        assert_eq!(joins, 2);
        h.abort();
    }

    fn spawn_ergo() -> std::process::Child {
        let dir = format!("{}/rust-lab/testenv/ergo2", std::env::var("HOME").unwrap());
        std::process::Command::new("./ergo")
            .args(["run", "--conf", "ircd.yaml"])
            .current_dir(dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start ergo (testenv/ergo2)")
    }

    /// Own ergo instance on :6668. Kill + restart it; the supervisor must rejoin.
    /// Run with `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_reconnect_after_server_restart() {
        let mut ergo = spawn_ergo();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let (tx, mut rx) = mpsc::channel(64);
        let spec = ServerSpec {
            addr: "127.0.0.1:6668".into(),
            nicks: vec!["hubrecon".into()],
            channels: vec!["#movies".into()],
            backoff_base: Duration::from_millis(200),
            backoff_max: Duration::from_secs(2),
        };
        let h = tokio::spawn(run(spec, tx));
        async fn wait_join(rx: &mut mpsc::Receiver<Message>) -> bool {
            tokio::time::timeout(Duration::from_secs(15), async {
                while let Some(m) = rx.recv().await {
                    if m.command == "JOIN" && m.params.iter().any(|p| p == "#movies") {
                        return true;
                    }
                }
                false
            })
            .await
            .unwrap_or(false)
        }
        assert!(wait_join(&mut rx).await, "initial join");
        ergo.kill().unwrap();
        ergo.wait().unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut ergo2 = spawn_ergo();
        let rejoined = wait_join(&mut rx).await;
        h.abort();
        ergo2.kill().unwrap();
        ergo2.wait().unwrap();
        assert!(rejoined, "no rejoin after restart");
    }
}
