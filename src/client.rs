//! Single IRC connection: (TLS) transport, registration, nick fallback, PING/PONG, channel join.

use crate::irc::Message;
use crate::tls::{TlsOpts, connector};
use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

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
    framed: Framed<Box<dyn Io>, IrcCodec>,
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
        let mut framed = Framed::new(stream, IrcCodec::default());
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

async fn pong(framed: &mut Framed<Box<dyn Io>, IrcCodec>, ping: &Message) -> Result<()> {
    let token = ping.params.first().map(String::as_str).unwrap_or("");
    framed
        .send(Message::new("PONG", &[token]).to_string())
        .await?;
    Ok(())
}

/// Longest line we accept (IRCv3 tags may bring it up to 8191 bytes); longer ones are dropped.
const MAX_LINE: usize = 8192;

/// Line codec for IRC: lines end in `\n` (a preceding `\r` is removed). IRC has no fixed
/// character set: many networks send Latin-1/CP1252 (nicks, topics, bot output) next to UTF-8, so
/// a line that is not valid UTF-8 is decoded as Windows-1252 instead of killing the connection
/// ("Unable to decode input as UTF8"). Oversized lines are skipped, not fatal.
#[derive(Default)]
pub struct IrcCodec {
    /// Currently skipping the rest of an oversized line.
    skipping: bool,
}

/// Windows-1252 for the bytes 0x80..=0x9F (the rest equals Latin-1); undefined bytes become U+FFFD.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
];

/// UTF-8 if valid, otherwise Windows-1252.
pub fn decode_line(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes
            .iter()
            .map(|&b| match b {
                0x80..=0x9F => CP1252_HIGH[(b - 0x80) as usize],
                _ => b as char,
            })
            .collect(),
    }
}

impl tokio_util::codec::Decoder for IrcCodec {
    type Item = String;
    type Error = std::io::Error;

    fn decode(&mut self, buf: &mut bytes::BytesMut) -> std::io::Result<Option<String>> {
        loop {
            let Some(nl) = buf.iter().position(|&b| b == b'\n') else {
                if buf.len() > MAX_LINE {
                    buf.clear(); // no newline in sight: drop what we have, keep skipping
                    self.skipping = true;
                }
                return Ok(None);
            };
            let mut line = buf.split_to(nl + 1);
            if std::mem::take(&mut self.skipping) || line.len() > MAX_LINE {
                continue; // tail (or whole) of an oversized line
            }
            line.truncate(nl);
            if line.last() == Some(&b'\r') {
                line.truncate(nl - 1);
            }
            return Ok(Some(decode_line(&line)));
        }
    }

    fn decode_eof(&mut self, buf: &mut bytes::BytesMut) -> std::io::Result<Option<String>> {
        match self.decode(buf)? {
            Some(l) => Ok(Some(l)),
            None if buf.is_empty() || self.skipping => Ok(None),
            None => {
                let rest = buf.split();
                Ok(Some(decode_line(rest.strip_suffix(b"\r").unwrap_or(&rest))))
            }
        }
    }
}

impl<T: AsRef<str>> tokio_util::codec::Encoder<T> for IrcCodec {
    type Error = std::io::Error;

    fn encode(&mut self, line: T, dst: &mut bytes::BytesMut) -> std::io::Result<()> {
        dst.extend_from_slice(line.as_ref().as_bytes());
        dst.extend_from_slice(b"\r\n");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bytes::BytesMut;
    use tokio_util::codec::{Decoder, Encoder};

    use super::{IrcCodec, MAX_LINE, decode_line};

    fn feed(c: &mut IrcCodec, b: &[u8]) -> Vec<String> {
        let mut buf = BytesMut::from(b);
        let mut out = vec![];
        while let Some(l) = c.decode(&mut buf).unwrap() {
            out.push(l);
        }
        out
    }

    #[test]
    fn utf8_and_latin1_lines_both_decode() {
        let mut c = IrcCodec::default();
        let got = feed(&mut c, b":a PRIVMSG #c :h\xc3\xa9llo\r\n:a NOTICE me :caf\xe9 \x93quoted\x94 \x80\r\nPING :x\n");
        assert_eq!(
            got,
            vec![
                ":a PRIVMSG #c :héllo",
                ":a NOTICE me :café \u{201C}quoted\u{201D} \u{20AC}",
                "PING :x"
            ]
        );
        assert_eq!(
            decode_line(b"\x81\x8d"),
            "\u{FFFD}\u{FFFD}",
            "undefined CP1252 bytes never panic"
        );
    }

    #[test]
    fn partial_lines_wait_and_oversized_lines_are_skipped() {
        let mut c = IrcCodec::default();
        let mut buf = BytesMut::from(&b"PING :a"[..]);
        assert_eq!(c.decode(&mut buf).unwrap(), None);
        buf.extend_from_slice(b"bc\r\nNEXT\r\n");
        assert_eq!(c.decode(&mut buf).unwrap().as_deref(), Some("PING :abc"));
        assert_eq!(c.decode(&mut buf).unwrap().as_deref(), Some("NEXT"));
        // a monster line arriving in pieces is dropped, the following line survives
        let mut buf = BytesMut::from(vec![b'x'; MAX_LINE + 10].as_slice());
        assert_eq!(c.decode(&mut buf).unwrap(), None);
        buf.extend_from_slice(b"yyyy\r\nOK\r\n");
        assert_eq!(c.decode(&mut buf).unwrap().as_deref(), Some("OK"));
        // ... and a monster line that arrives complete
        let mut big = vec![b'z'; MAX_LINE + 5];
        big.extend_from_slice(b"\r\nAFTER\r\n");
        assert_eq!(feed(&mut c, &big), vec!["AFTER"]);
    }

    #[test]
    fn encodes_with_crlf() {
        let mut buf = BytesMut::new();
        IrcCodec::default().encode("JOIN #a", &mut buf).unwrap();
        assert_eq!(&buf[..], b"JOIN #a\r\n");
    }
}

#[cfg(test)]
mod tests_conn {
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
    /// The abandoned-irc.net case: a Latin-1 byte in the welcome text used to end the connection
    /// with "Unable to decode input as UTF8".
    #[tokio::test]
    async fn latin1_bytes_from_the_server_do_not_break_the_connection() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.starts_with("USER ") {
                    w.write_all(b":s NOTICE * :*** Welcome to caf\xe9 \x93net\x94\r\n")
                        .await
                        .unwrap();
                    w.write_all(b":s 001 me :Welcome\r\n:s 372 me :- Motd with \xfc and \xe4\r\n")
                        .await
                        .unwrap();
                    w.write_all(b":Bot!b@h PRIVMSG #a :xdcc send #1 [1M] na\xefve.mkv\r\n")
                        .await
                        .unwrap();
                }
            }
        });
        let mut c = Client::connect(&addr, &["me".to_string()]).await.unwrap();
        let m = c.next_message().await.unwrap().unwrap();
        assert_eq!(m.command, "372");
        assert!(m.params.last().unwrap().contains("with ü and ä"));
        let m = c.next_message().await.unwrap().unwrap();
        assert!(
            m.params.last().unwrap().ends_with("naïve.mkv"),
            "{:?}",
            m.params
        );
    }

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
