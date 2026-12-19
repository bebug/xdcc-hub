//! Minimal IRC line parser/serializer (RFC 1459 style, no IRCv3 tags).

use std::fmt;

/// A parsed IRC message: `[:prefix] COMMAND [params...] [:trailing]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub prefix: Option<String>,
    pub command: String,
    pub params: Vec<String>,
}

impl Message {
    pub fn new(command: &str, params: &[&str]) -> Self {
        Self {
            prefix: None,
            command: command.to_ascii_uppercase(),
            params: params.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// Parse one line (without trailing CRLF). Returns `None` for empty/invalid lines.
    pub fn parse(line: &str) -> Option<Self> {
        let mut rest = line.trim_end_matches(['\r', '\n']).trim_start();
        let mut prefix = None;
        if let Some(r) = rest.strip_prefix(':') {
            let (p, tail) = r.split_once(' ')?;
            prefix = Some(p.to_string());
            rest = tail.trim_start();
        }
        let mut params = Vec::new();
        let mut command = None;
        while !rest.is_empty() {
            if let Some(trailing) = rest.strip_prefix(':') {
                if command.is_some() {
                    params.push(trailing.to_string());
                    break;
                }
                return None;
            }
            let (tok, tail) = rest.split_once(' ').unwrap_or((rest, ""));
            if command.is_none() {
                command = Some(tok.to_ascii_uppercase());
            } else {
                params.push(tok.to_string());
            }
            rest = tail.trim_start();
        }
        Some(Self {
            prefix,
            command: command?,
            params,
        })
    }

    /// Nick part of the prefix (`nick!user@host` -> `nick`).
    pub fn nick(&self) -> Option<&str> {
        let p = self.prefix.as_deref()?;
        Some(p.split(['!', '@']).next().unwrap_or(p))
    }
}

/// Remove CR, LF and NUL (they would end the line and let the rest act as a second command).
fn clean(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains(['\r', '\n', '\0']) {
        std::borrow::Cow::Owned(s.replace(['\r', '\n', '\0'], " "))
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

impl fmt::Display for Message {
    /// Serializes without CRLF. The last param gets a `:` if it needs one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // S4: one Message is exactly one IRC line, whatever the params contain
        if let Some(p) = &self.prefix {
            write!(f, ":{} ", clean(p))?;
        }
        write!(f, "{}", clean(&self.command))?;
        let last = self.params.len().saturating_sub(1);
        for (i, p) in self.params.iter().enumerate() {
            let p = &clean(p);
            if i == last && (p.is_empty() || p.contains(' ') || p.starts_with(':')) {
                write!(f, " :{p}")?;
            } else {
                write!(f, " {p}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializer_never_emits_a_second_line() {
        let m = Message::new("PRIVMSG", &["#a", "hi\r\nPRIVMSG victim :evil\nQUIT\0x"]);
        let line = m.to_string();
        assert!(!line.contains(['\r', '\n', '\0']), "{line:?}");
        assert!(line.starts_with("PRIVMSG #a :hi"), "{line}");
        // also in the command and in params that are not the last one
        let m = Message::new("PRIVMSG\r\nQUIT", &["#a\nJOIN #x", "t"]);
        assert!(!m.to_string().contains(['\r', '\n']));
        assert_eq!(m.to_string().lines().count(), 1);
    }

    #[test]
    fn parses_privmsg_with_prefix() {
        let m = Message::parse(":bot!u@h PRIVMSG #movies :hello world\r\n").unwrap();
        assert_eq!(m.prefix.as_deref(), Some("bot!u@h"));
        assert_eq!(m.command, "PRIVMSG");
        assert_eq!(m.params, ["#movies", "hello world"]);
        assert_eq!(m.nick(), Some("bot"));
    }

    #[test]
    fn parses_ping_without_prefix() {
        let m = Message::parse("PING :irc.local").unwrap();
        assert_eq!(m.prefix, None);
        assert_eq!(m.params, ["irc.local"]);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Message::parse("").is_none());
        assert!(Message::parse(":onlyprefix").is_none());
        assert!(Message::parse(":p :x").is_none());
    }

    #[test]
    fn roundtrip() {
        let m = Message::new("privmsg", &["#c", "hi there"]);
        assert_eq!(m.to_string(), "PRIVMSG #c :hi there");
        assert_eq!(Message::parse(&m.to_string()).unwrap(), m);
    }
}
