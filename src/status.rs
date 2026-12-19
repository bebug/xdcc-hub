//! Connection/channel status of one IRC server, driven by incoming messages (pure logic, no I/O).

use crate::irc::Message;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnState {
    Connecting,
    Connected,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChanState {
    /// JOIN sent, no answer yet.
    Pending,
    Joined,
    /// Join refused, kicked, parted or the connection is down; see `error`.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChannelStatus {
    pub name: String,
    pub state: ChanState,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServerStatus {
    pub id: String,
    pub state: ConnState,
    pub error: Option<String>,
    pub channels: Vec<ChannelStatus>,
    /// How often the connection was (re)established after the first attempt.
    pub reconnects: u32,
    /// Our nick on this server (known once connected).
    pub nick: Option<String>,
}

/// Numeric replies that mean "JOIN refused" (params: `<nick> <channel> :<text>`).
const JOIN_ERRORS: &[&str] = &[
    "403", "405", "437", "471", "473", "474", "475", "476", "477", "520",
];

impl ServerStatus {
    pub fn new(id: &str, channels: impl IntoIterator<Item = String>) -> Self {
        Self {
            id: id.to_string(),
            state: ConnState::Connecting,
            error: None,
            channels: channels
                .into_iter()
                .map(|name| ChannelStatus {
                    name,
                    state: ChanState::Pending,
                    error: None,
                })
                .collect(),
            reconnects: 0,
            nick: None,
        }
    }

    pub fn begin_connect(&mut self) {
        if self.state == ConnState::Disconnected {
            self.reconnects += 1;
        }
        self.state = ConnState::Connecting;
        for c in &mut self.channels {
            c.state = ChanState::Pending;
            c.error = None;
        }
    }

    /// Registered (and authenticated); JOINs are about to be sent.
    pub fn set_connected(&mut self, nick: &str) {
        self.state = ConnState::Connected;
        self.nick = Some(nick.to_string());
        self.error = None;
    }

    pub fn set_disconnected(&mut self, error: impl Into<String>) {
        let error = error.into();
        self.state = ConnState::Disconnected;
        self.error = Some(error.clone());
        for c in &mut self.channels {
            c.state = ChanState::Failed;
            c.error = Some(format!("not connected: {error}"));
        }
    }

    /// Channels that are not joined (failed): candidates for a retry. Empty while not connected
    /// (the reconnect re-joins everything anyway).
    pub fn failed_channels(&self) -> Vec<String> {
        if self.state != ConnState::Connected {
            return vec![];
        }
        self.channels
            .iter()
            // 474 = banned, kicked = somebody threw us out (channel bots then add a ban for a
            // quick rejoin): retrying only repeats the offence, the user has to look into it
            .filter(|c| {
                c.state == ChanState::Failed
                    && !c
                        .error
                        .as_deref()
                        .is_some_and(|e| e.contains("474") || e.starts_with("kicked"))
            })
            .map(|c| c.name.clone())
            .collect()
    }

    fn chan(&mut self, name: &str) -> Option<&mut ChannelStatus> {
        self.channels
            .iter_mut()
            .find(|c| c.name.eq_ignore_ascii_case(name))
    }

    fn set_chan(&mut self, name: &str, state: ChanState, error: Option<String>) -> bool {
        match self.chan(name) {
            Some(c) if c.state != state || c.error != error => {
                c.state = state;
                c.error = error;
                true
            }
            _ => false,
        }
    }

    /// Update from one server message; `me` is our current nick. Returns true if anything changed.
    pub fn apply(&mut self, me: &str, m: &Message) -> bool {
        let is_me = |n: Option<&str>| n.is_some_and(|n| n.eq_ignore_ascii_case(me));
        match m.command.as_str() {
            "JOIN" if is_me(m.nick()) => match m.params.first() {
                Some(ch) => self.set_chan(ch, ChanState::Joined, None),
                None => false,
            },
            "PART" if is_me(m.nick()) => match m.params.first() {
                Some(ch) => self.set_chan(ch, ChanState::Failed, Some("left the channel".into())),
                None => false,
            },
            "KICK" if m.params.get(1).is_some_and(|n| n.eq_ignore_ascii_case(me)) => {
                let why = m.params.get(2).map(String::as_str).unwrap_or("");
                match m.params.first() {
                    Some(ch) => {
                        self.set_chan(ch, ChanState::Failed, Some(format!("kicked: {why}")))
                    }
                    None => false,
                }
            }
            cmd if JOIN_ERRORS.contains(&cmd) => {
                // <nick> <channel> :<text>
                let (Some(ch), Some(text)) = (m.params.get(1), m.params.last()) else {
                    return false;
                };
                self.set_chan(ch, ChanState::Failed, Some(format!("{cmd}: {text}")))
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(l: &str) -> Message {
        Message::parse(l).unwrap()
    }

    fn st() -> ServerStatus {
        ServerStatus::new("local", ["#a".to_string(), "#b".to_string()])
    }

    #[test]
    fn join_marks_joined_case_insensitive() {
        let mut s = st();
        assert!(s.apply("me", &p(":me!u@h JOIN #A")));
        assert_eq!(s.channels[0].state, ChanState::Joined);
        assert_eq!(s.channels[1].state, ChanState::Pending);
        // someone else joining changes nothing; repeating changes nothing
        assert!(!s.apply("me", &p(":other!u@h JOIN #b")));
        assert!(!s.apply("me", &p(":me!u@h JOIN #a")));
    }

    #[test]
    fn a_kick_is_not_answered_with_an_immediate_rejoin() {
        // real case (#zw-chat): kicked as "Clone/Duplicate", the rejoin 60 s later got "474 +b"
        let mut s = st();
        s.state = ConnState::Connected;
        s.apply("me", &p(":me!u@h JOIN #a"));
        s.apply(
            "me",
            &p(":op!o@h KICK #a me :(Clone/Duplicate Blacklisted - use NICKSERV RECOVER)"),
        );
        assert!(s.failed_channels().is_empty(), "{:?}", s.failed_channels());
        let e = s
            .channels
            .iter()
            .find(|c| c.name == "#a")
            .unwrap()
            .error
            .clone()
            .unwrap();
        assert!(
            e.contains("Clone/Duplicate"),
            "the reason stays visible in the UI: {e}"
        );
        // leaving on our own (PART) or a full channel is still retried
        s.apply("me", &p(":srv 471 me #a :Cannot join channel (+l)"));
        assert_eq!(s.failed_channels(), vec!["#a".to_string()]);
    }

    #[test]
    fn banned_channels_are_not_retried_but_other_failures_are() {
        let mut s = st();
        s.state = ConnState::Connected;
        s.apply("me", &p(":srv 474 me #b :Cannot join channel (+b)"));
        assert!(
            s.failed_channels().is_empty(),
            "a ban is not retried: {:?}",
            s.failed_channels()
        );
        s.apply("me", &p(":srv 471 me #a :Cannot join channel (+l)"));
        assert_eq!(
            s.failed_channels(),
            vec!["#a".to_string()],
            "a full channel may free up"
        );
    }

    #[test]
    fn join_errors_carry_the_reason() {
        let mut s = st();
        assert!(s.apply("me", &p(":srv 474 me #b :Cannot join channel (+b)")));
        assert_eq!(s.channels[1].state, ChanState::Failed);
        let e = s.channels[1].error.as_deref().unwrap();
        assert!(e.contains("474") && e.contains("+b"), "{e}");
        // numerics for unknown channels are ignored
        assert!(!s.apply("me", &p(":srv 474 me #zzz :Cannot join channel (+b)")));
    }

    #[test]
    fn kick_and_part() {
        let mut s = st();
        s.apply("me", &p(":me!u@h JOIN #a"));
        assert!(s.apply("me", &p(":op!u@h KICK #a me :bye")));
        assert_eq!(s.channels[0].error.as_deref(), Some("kicked: bye"));
        s.apply("me", &p(":me!u@h JOIN #b"));
        assert!(s.apply("me", &p(":me!u@h PART #b")));
        assert_eq!(s.channels[1].state, ChanState::Failed);
        // someone else being kicked is irrelevant
        assert!(!s.apply("me", &p(":op!u@h KICK #a other :x")));
    }

    #[test]
    fn disconnect_and_reconnect_cycle() {
        let mut s = st();
        s.set_connected("me");
        s.apply("me", &p(":me!u@h JOIN #a"));
        s.set_disconnected("connection reset");
        assert_eq!(s.state, ConnState::Disconnected);
        assert!(s.channels.iter().all(|c| c.state == ChanState::Failed));
        assert_eq!(s.reconnects, 0);
        s.begin_connect();
        assert_eq!(s.reconnects, 1);
        assert_eq!(s.state, ConnState::Connecting);
        assert!(
            s.channels
                .iter()
                .all(|c| c.state == ChanState::Pending && c.error.is_none())
        );
        // first connect attempt does not count as a reconnect
        let mut f = st();
        f.begin_connect();
        assert_eq!(f.reconnects, 0);
    }

    #[test]
    fn serializes_for_the_api() {
        let v = serde_json::to_value(st()).unwrap();
        assert_eq!(v["state"], "connecting");
        assert_eq!(v["channels"][0]["state"], "pending");
    }
}
