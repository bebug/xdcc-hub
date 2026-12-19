//! Single IRC connection: (TLS) transport, registration, nick fallback, PING/PONG, channel join.

use crate::irc::Message;
use crate::tls::{TlsOpts, connector};
use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_util::codec::{Framed, LinesCodec};

/// Plain TCP or TLS, behind one type.
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// How long TCP connect + TLS handshake + IRC registration may take in total.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);

/// Where and how to connect.
#[derive(Debug, Clone)]
pub struct Endpoint {
    /// `host:port`
    pub addr: String,
    /// Host name for TLS (SNI and certificate check).
    pub host: String,
    /// `None` = plain text.
    pub tls: Option<TlsOpts>,
}

pub struct Client {
    framed: Framed<Box<dyn Io>, LinesCodec>,
    pub nick: String,
}

impl Client {
    /// Plain-text connect, register (trying `nicks` in order on 433), wait for RPL_WELCOME (001).
    pub async fn connect(addr: &str, nicks: &[String]) -> Result<Self> {
        let host = addr.rsplit_once(':').map_or(addr, |(h, _)| h).to_string();
        Self::connect_to(
            &Endpoint {
                addr: addr.to_string(),
                host,
                tls: None,
            },
            nicks,
        )
        .await
    }

    /// Connect (optionally over TLS), register and wait for RPL_WELCOME (001).
    pub async fn connect_to(ep: &Endpoint, nicks: &[String]) -> Result<Self> {
        tokio::time::timeout(CONNECT_TIMEOUT, Self::connect_inner(ep, nicks))
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "no IRC welcome from {} within {} s",
                    ep.addr,
                    CONNECT_TIMEOUT.as_secs()
                )
            })?
    }

    async fn connect_inner(ep: &Endpoint, nicks: &[String]) -> Result<Self> {
        let tcp = TcpStream::connect(&ep.addr)
            .await
            .with_context(|| format!("connect {}", ep.addr))?;
        let stream: Box<dyn Io> = match &ep.tls {
            None => Box::new(tcp),
            Some(opts) => {
                let name = rustls_name(&ep.host)?;
                let tls = connector(opts)?
                    .connect(name, tcp)
                    .await
                    .with_context(|| {
                        format!(
                            "TLS handshake with {} failed (self-signed certificate? set tls_ca_file, or tls_verify=false for a throw-away test)",
                            ep.addr
                        )
                    })?;
                Box::new(tls)
            }
        };
        let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(8192));
        let mut idx = 0;
        let first = nicks.first().context("no nick configured")?;
        framed
            .send(Message::new("NICK", &[first]).to_string())
            .await?;
        framed
            .send(Message::new("USER", &[first, "0", "*", first]).to_string())
            .await?;
        loop {
            let line = framed.next().await.context("connection closed")??;
            let Some(msg) = Message::parse(&line) else {
                continue;
            };
            match msg.command.as_str() {
                "001" => {
                    let nick = msg
                        .params
                        .first()
                        .cloned()
                        .unwrap_or_else(|| nicks[idx].clone());
                    return Ok(Self { framed, nick });
                }
                "433" => {
                    idx += 1;
                    let Some(next) = nicks.get(idx) else {
                        bail!("all nicks in use");
                    };
                    framed
                        .send(Message::new("NICK", &[next]).to_string())
                        .await?;
                }
                "PING" => pong(&mut framed, &msg).await?,
                _ => {}
            }
        }
    }

    pub async fn send(&mut self, msg: &Message) -> Result<()> {
        self.framed.send(msg.to_string()).await?;
        Ok(())
    }

    pub async fn join(&mut self, channel: &str) -> Result<()> {
        self.join_with_key(channel, None).await
    }

    /// `JOIN #chan [key]`
    pub async fn join_with_key(&mut self, channel: &str, key: Option<&str>) -> Result<()> {
        match key {
            Some(k) => self.send(&Message::new("JOIN", &[channel, k])).await,
            None => self.send(&Message::new("JOIN", &[channel])).await,
        }
    }

    /// Send a configured raw line (`perform`). Single line only; CR/LF/NUL are refused.
    pub async fn send_raw(&mut self, line: &str) -> Result<()> {
        anyhow::ensure!(!line.contains(['\r', '\n', '\0']), "invalid perform line");
        self.framed.send(line.to_string()).await?;
        Ok(())
    }

    /// Next message; answers PING transparently. `None` on EOF.
    pub async fn next_message(&mut self) -> Result<Option<Message>> {
        loop {
            let Some(line) = self.framed.next().await else {
                return Ok(None);
            };
            let Some(msg) = Message::parse(&line?) else {
                continue;
            };
            if msg.command == "PING" {
                pong(&mut self.framed, &msg).await?;
                continue;
            }
            return Ok(Some(msg));
        }
    }
}

fn rustls_name(host: &str) -> Result<tokio_rustls::rustls::pki_types::ServerName<'static>> {
    tokio_rustls::rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|e| anyhow::anyhow!("invalid TLS server name '{host}': {e}"))
}

async fn pong(framed: &mut Framed<Box<dyn Io>, LinesCodec>, ping: &Message) -> Result<()> {
    let token = ping.params.first().map(String::as_str).unwrap_or("");
    framed
        .send(Message::new("PONG", &[token]).to_string())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    /// Needs the local testbed (ergo + bots): `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_testbed_join_and_search() {
        let mut c = Client::connect("127.0.0.1:6667", &["hubtest1".into()])
            .await
            .unwrap();
        c.join("#movies").await.unwrap();
        c.send(&Message::new("PRIVMSG", &["#movies", "!s big"]))
            .await
            .unwrap();
        let found = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(m) = c.next_message().await.unwrap() {
                if m.command == "PRIVMSG"
                    && m.params.last().is_some_and(|t| t.contains("xdcc send"))
                {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false);
        assert!(found);
    }

    /// Fake server: rejects first nick with 433, welcomes second, pings, expects PONG.
    #[tokio::test]
    async fn nick_fallback_and_ping() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let srv = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r).lines();
            while let Some(line) = r.next_line().await.unwrap() {
                if line == "NICK a" {
                    w.write_all(b":s 433 * a :in use\r\n").await.unwrap();
                } else if line == "NICK b" {
                    w.write_all(b":s 001 b :welcome\r\nPING :tok\r\n")
                        .await
                        .unwrap();
                } else if line == "PONG tok" {
                    return true;
                }
            }
            false
        });
        let mut c = Client::connect(&addr, &["a".into(), "b".into()])
            .await
            .unwrap();
        assert_eq!(c.nick, "b");
        // Drives the read loop so the PING gets answered.
        let _ = c.next_message().await;
        assert!(srv.await.unwrap());
    }
}
