//! Per-server record of the raw IRC traffic (what we send, what the server sends) for the
//! "Log" window of the UI and for `RUST_LOG=xdcc_hub::irc=debug`.
//!
//! Two rings of [`CAP`] lines each: *control* (registration, NickServ, notices, numerics, our own
//! commands, connection events) and *chatter* (messages in channels, joins/parts/quits, NAMES). A busy
//! channel therefore cannot push the registration lines out of the log, which are the ones you need
//! when a server refuses a login. Secrets (passwords, channel keys) are masked before anything is
//! stored or logged.

use crate::irc::Message;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

/// Lines kept per ring.
pub const CAP: usize = 500;
/// Longer lines are cut for the log (the real line is untouched).
const MAX_TEXT: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    /// From the server.
    In,
    /// From us.
    Out,
    /// Our own remark (connecting, disconnected, reconnecting in ...).
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogLine {
    /// Strictly increasing per server; clients ask for `after=<last seq>`.
    pub seq: u64,
    /// Unix time in milliseconds.
    pub ts: u64,
    pub dir: Dir,
    pub text: String,
    /// Channel talk and presence noise (see module docs).
    pub chatter: bool,
}

#[derive(Default)]
struct Inner {
    seq: u64,
    control: VecDeque<LogLine>,
    chatter: VecDeque<LogLine>,
}

pub struct IrcLog {
    server: String,
    inner: Mutex<Inner>,
}

impl IrcLog {
    pub fn new(server: &str) -> Arc<Self> {
        Arc::new(Self {
            server: server.to_string(),
            inner: Mutex::default(),
        })
    }

    /// A line the server sent.
    pub fn incoming(&self, line: &str) {
        tracing::debug!(target: "xdcc_hub::irc", server = %self.server, "<< {}", redact(line));
        self.push(Dir::In, line);
    }

    /// A line we sent.
    pub fn outgoing(&self, line: &str) {
        tracing::debug!(target: "xdcc_hub::irc", server = %self.server, ">> {}", redact(line));
        self.push(Dir::Out, line);
    }

    /// A remark of our own.
    pub fn info(&self, text: &str) {
        tracing::debug!(target: "xdcc_hub::irc", server = %self.server, "-- {text}");
        self.store(Dir::Info, cut(text), false);
    }

    fn push(&self, dir: Dir, line: &str) {
        let chatter = is_chatter(line);
        self.store(dir, cut(&redact(line)), chatter);
    }

    fn store(&self, dir: Dir, text: String, chatter: bool) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let mut g = self.inner.lock().unwrap();
        g.seq += 1;
        let line = LogLine {
            seq: g.seq,
            ts,
            dir,
            text,
            chatter,
        };
        let ring = if chatter {
            &mut g.chatter
        } else {
            &mut g.control
        };
        if ring.len() == CAP {
            ring.pop_front();
        }
        ring.push_back(line);
    }

    /// All kept lines newer than `after` (0 = everything), oldest first.
    pub fn since(&self, after: u64) -> Vec<LogLine> {
        let g = self.inner.lock().unwrap();
        let mut v: Vec<LogLine> = g
            .control
            .iter()
            .chain(g.chatter.iter())
            .filter(|l| l.seq > after)
            .cloned()
            .collect();
        v.sort_by_key(|l| l.seq);
        v
    }
}

fn cut(s: &str) -> String {
    if s.len() <= MAX_TEXT {
        return s.to_string();
    }
    let mut end = MAX_TEXT;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [{} more bytes]", &s[..end], s.len() - end)
}

fn is_channel(target: &str) -> bool {
    target.starts_with(['#', '&', '+', '!'])
}

/// Channel talk and presence noise.
pub fn is_chatter(line: &str) -> bool {
    let Some(m) = Message::parse(line) else {
        return false;
    };
    match m.command.as_str() {
        "PRIVMSG" | "NOTICE" | "MODE" | "TOPIC" | "KICK" => {
            m.params.first().is_some_and(|t| is_channel(t))
        }
        // presence of others (our own commands have no prefix and stay in the control ring)
        "JOIN" | "PART" | "QUIT" | "NICK" => m.prefix.is_some(),
        "353" | "366" => true,
        _ => false,
    }
}

/// Commands whose arguments are secrets, sent to a service or on their own.
const SECRET_VERBS: &[&str] = &[
    "IDENTIFY",
    "ID",
    "REGISTER",
    "GROUP",
    "LOGIN",
    "AUTH",
    "GHOST",
    "RECOVER",
    "RELEASE",
    "DROP",
    "SET",
    "CONFIRM",
    "RESETPASS",
    "SENDPASS",
    "CERT",
    "OPER",
];
const SERVICES: &[&str] = &[
    "nickserv", "chanserv", "authserv", "userserv", "q", "x", "ns", "cs",
];

fn password_is() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"(?i)(password(?: is|:)\s*)\S+").unwrap())
}

/// Mask passwords and keys in one IRC line. Everything else is kept as it is, so the log stays
/// useful for finding out why a server refuses us.
pub fn redact(line: &str) -> String {
    let Some(mut m) = Message::parse(line) else {
        return line.to_string();
    };
    let mut changed = false;
    match m.command.as_str() {
        "PASS" => {
            m.params = vec!["***".into()];
            changed = true;
        }
        "AUTHENTICATE" => {
            // "+", mechanism names and abort ("*") are fine; the base64 blob is the secret
            let ok = m.params.first().is_none_or(|p| {
                p == "+"
                    || p == "*"
                    || p.chars().all(|c| {
                        c.is_ascii_uppercase() || c == '-' || c == '_' || c.is_ascii_digit()
                    }) && p.len() < 24
            });
            if !ok {
                m.params = vec!["***".into()];
                changed = true;
            }
        }
        "OPER" | "IDENTIFY" | "NS" | "NICKSERV" | "CS" | "CHANSERV" => {
            // `NS IDENTIFY pw`, `IDENTIFY pw`, `OPER name pw`
            let keep = usize::from(matches!(
                m.command.as_str(),
                "NS" | "NICKSERV" | "CS" | "CHANSERV"
            ));
            if m.params.len() > keep {
                m.params.truncate(keep + 1);
                m.params[keep] = "***".into();
                changed = true;
            }
        }
        "JOIN" => {
            if m.params.len() >= 2 {
                m.params[1] = "***".into(); // channel key(s)
                changed = true;
            }
        }
        "PRIVMSG" | "NOTICE" => {
            let to_service = m.params.first().is_some_and(|t| {
                SERVICES.contains(&t.to_ascii_lowercase().split('@').next().unwrap_or(""))
            });
            if let Some(text) = m.params.get(1).cloned() {
                if to_service {
                    let mut it = text.splitn(2, ' ');
                    let verb = it.next().unwrap_or("");
                    if SECRET_VERBS.contains(&verb.to_ascii_uppercase().as_str())
                        && it.next().is_some()
                    {
                        m.params[1] = format!("{verb} ***");
                        changed = true;
                    }
                } else if m
                    .nick()
                    .is_some_and(|n| SERVICES.contains(&n.to_ascii_lowercase().as_str()))
                    && password_is().is_match(&text)
                {
                    m.params[1] = password_is().replace_all(&text, "${1}***").into_owned();
                    changed = true;
                }
            }
        }
        _ => {}
    }
    if changed {
        m.to_string()
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked_but_the_rest_stays_readable() {
        let cases = [
            ("PASS hunter2", "PASS ***"),
            (
                "PRIVMSG NickServ :IDENTIFY hunter2",
                "PRIVMSG NickServ :IDENTIFY ***",
            ),
            (
                "PRIVMSG NickServ :identify acct hunter2",
                "PRIVMSG NickServ :identify ***",
            ),
            (
                "PRIVMSG NickServ :REGISTER hunter2 me@example.com",
                "PRIVMSG NickServ :REGISTER ***",
            ),
            (
                "PRIVMSG NickServ@services.rizon.net :IDENTIFY hunter2",
                "PRIVMSG NickServ@services.rizon.net :IDENTIFY ***",
            ),
            ("NS IDENTIFY hunter2", "NS IDENTIFY ***"),
            ("IDENTIFY hunter2", "IDENTIFY ***"),
            ("OPER admin hunter2", "OPER ***"),
            ("JOIN #secret sesame", "JOIN #secret ***"),
            ("AUTHENTICATE dXNlcgB1c2VyAGh1bnRlcjI=", "AUTHENTICATE ***"),
            (
                ":NickServ!s@x NOTICE me :Your password is hunter2 - remember this",
                ":NickServ!s@x NOTICE me :Your password is *** - remember this",
            ),
        ];
        for (inp, want) in cases {
            let got = redact(inp);
            assert_eq!(got, want, "{inp}");
            assert!(!got.contains("hunter2") && !got.contains("sesame"), "{inp}");
        }
        // harmless lines are untouched, including look-alikes
        for ok in [
            "NICK xdcchub",
            "AUTHENTICATE PLAIN",
            "AUTHENTICATE +",
            "JOIN #movies",
            "PRIVMSG #movies :!s my password is long",
            "PRIVMSG NickServ :INFO xdcchub",
            "PRIVMSG Bot :xdcc send #12",
            ":s 001 me :Welcome",
            "garbage ::",
        ] {
            assert_eq!(redact(ok), ok);
        }
    }

    #[test]
    fn channel_chatter_is_kept_apart_from_control_traffic() {
        for c in [
            ":a!b@c PRIVMSG #x :hi",
            ":a!b@c JOIN #x",
            ":a!b@c QUIT :bye",
            ":s 353 me = #x :a b c",
            ":a!b@c NOTICE #x :hi",
        ] {
            assert!(is_chatter(c), "{c}");
        }
        for c in [
            ":NickServ!s@x NOTICE me :hello",
            ":s 433 * nick :in use",
            "PRIVMSG Bot :xdcc send #1",
            ":Bot!b@h PRIVMSG me :hi",
            "ERROR :Closing Link",
            ":s 001 me :Welcome",
        ] {
            assert!(!is_chatter(c), "{c}");
        }
    }

    #[test]
    fn rings_are_bounded_and_chatter_cannot_push_out_the_login() {
        let l = IrcLog::new("t");
        l.outgoing("NICK me");
        l.incoming(":s 465 * :You are banned");
        for i in 0..(CAP * 3) {
            l.incoming(&format!(":a!b@c PRIVMSG #x :line {i}"));
        }
        let all = l.since(0);
        assert_eq!(
            all.len(),
            2 + CAP,
            "control (2) + the newest {CAP} chatter lines"
        );
        assert_eq!(all[0].text, "NICK me");
        assert!(
            all[1].text.contains("465"),
            "registration lines survive a chatty channel"
        );
        assert!(all.windows(2).all(|w| w[0].seq < w[1].seq), "sorted by seq");
        assert!(
            all.last()
                .unwrap()
                .text
                .ends_with(&format!("line {}", CAP * 3 - 1))
        );
        // incremental fetch
        let last = all.last().unwrap().seq;
        assert!(l.since(last).is_empty());
        l.info("reconnecting in 2 s");
        let n = l.since(last);
        assert_eq!((n.len(), n[0].dir, n[0].seq), (1, Dir::Info, last + 1));
    }

    #[test]
    fn long_lines_are_cut_on_a_char_boundary() {
        let l = IrcLog::new("t");
        l.incoming(&format!(":s NOTICE me :{}", "ä".repeat(3000)));
        let t = &l.since(0)[0].text;
        assert!(
            t.len() < MAX_TEXT + 40 && t.contains("more bytes"),
            "{}",
            t.len()
        );
    }
}
