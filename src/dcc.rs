//! DCC SEND offer parsing (CTCP payload) and filename sanitising.

use std::net::{IpAddr, Ipv4Addr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DccSend {
    pub filename: String,
    pub ip: IpAddr,
    /// 0 means passive/reverse DCC (a `token` is then present).
    pub port: u16,
    pub size: u64,
    pub token: Option<String>,
}

impl DccSend {
    pub fn is_passive(&self) -> bool {
        self.port == 0
    }
}

/// Extract the CTCP payload from a PRIVMSG/NOTICE text (`\x01...\x01`).
pub fn ctcp_payload(text: &str) -> Option<&str> {
    let t = text.strip_prefix('\x01')?;
    Some(t.strip_suffix('\x01').unwrap_or(t))
}

/// Parse `DCC SEND <file> <ip> <port> [<size>] [<token>]`. The IP is a decimal u32 (network order
/// as integer); dotted or IPv6 text is accepted too. Quoted filenames may contain spaces.
pub fn parse_dcc_send(payload: &str) -> Option<DccSend> {
    let rest = payload.trim().strip_prefix("DCC")?.trim_start();
    let rest = strip_word_ci(rest, "SEND")?.trim_start();
    let (filename, rest) = if let Some(q) = rest.strip_prefix('"') {
        let (name, tail) = q.split_once('"')?;
        (name.to_string(), tail)
    } else {
        let (name, tail) = rest.split_once(' ')?;
        (name.to_string(), tail)
    };
    let mut it = rest.split_whitespace();
    let ip = parse_ip(it.next()?)?;
    let port: u16 = it.next()?.parse().ok()?;
    let size: u64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let token = it.next().map(str::to_string);
    let filename = sanitize_filename(&filename)?;
    Some(DccSend {
        filename,
        ip,
        port,
        size,
        token,
    })
}

fn strip_word_ci<'a>(s: &'a str, w: &str) -> Option<&'a str> {
    let head = s.get(..w.len())?;
    head.eq_ignore_ascii_case(w).then(|| &s[w.len()..])
}

fn parse_ip(s: &str) -> Option<IpAddr> {
    if let Ok(n) = s.parse::<u32>() {
        return Some(IpAddr::V4(Ipv4Addr::from(n)));
    }
    s.parse().ok()
}

/// Reduce an offered name to a safe single path component (no dirs, no `..`, no NUL).
pub fn sanitize_filename(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim().trim_start_matches('.').to_string();
    (!clean.is_empty()).then_some(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_u32_ip() {
        let d = parse_dcc_send("DCC SEND Big.Buck.mkv 2130706433 40000 24000000").unwrap();
        assert_eq!(d.ip, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(d.port, 40000);
        assert_eq!(d.size, 24_000_000);
        assert_eq!(d.filename, "Big.Buck.mkv");
        assert!(!d.is_passive());
    }

    #[test]
    fn parses_quoted_and_passive() {
        let d = parse_dcc_send("DCC SEND \"My File.mkv\" 3232235777 0 100 tok42").unwrap();
        assert_eq!(d.filename, "My File.mkv");
        assert_eq!(d.ip.to_string(), "192.168.1.1");
        assert!(d.is_passive());
        assert_eq!(d.token.as_deref(), Some("tok42"));
    }

    #[test]
    fn rejects_garbage_and_traversal() {
        assert!(parse_dcc_send("DCC CHAT chat 1 2").is_none());
        assert!(parse_dcc_send("DCC SEND f notanip 1 2").is_none());
        let d = parse_dcc_send("DCC SEND ../../etc/passwd 2130706433 1 2").unwrap();
        assert_eq!(d.filename, "passwd");
        assert!(sanitize_filename("..").is_none());
    }

    #[test]
    fn extracts_ctcp() {
        assert_eq!(
            ctcp_payload("\x01DCC SEND a 1 2 3\x01"),
            Some("DCC SEND a 1 2 3")
        );
        assert_eq!(ctcp_payload("plain"), None);
    }
}
