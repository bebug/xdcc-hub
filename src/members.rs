//! Who is in which channel of one server (from NAMES / JOIN / PART / KICK / QUIT / NICK), so the UI can
//! offer the nicks of a channel (bots!) in the manual download form. Rebuilt on every connection.

use crate::irc::Message;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Member {
    pub nick: String,
    /// Highest status symbol in the channel (`~ & @ % +`), empty for a plain user.
    pub prefix: String,
}

#[derive(Default)]
pub struct Members {
    /// channel (lower case) -> nick (lower case) -> member
    chans: HashMap<String, BTreeMap<String, Member>>,
}

/// Status symbols in front of a nick in a NAMES reply (several with `multi-prefix`).
const PREFIXES: &[char] = &['~', '&', '@', '%', '+'];

fn key(s: &str) -> String {
    s.to_ascii_lowercase()
}

impl Members {
    /// Forget everything (a new connection starts empty).
    pub fn clear(&mut self) {
        self.chans.clear();
    }

    /// Whether we are in `channel` (and know its members).
    pub fn is_in(&self, channel: &str) -> bool {
        self.chans.contains_key(&key(channel))
    }

    /// Members of `channel`, sorted by nick (case-insensitive).
    pub fn list(&self, channel: &str) -> Vec<Member> {
        self.chans
            .get(&key(channel))
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Update from one server message; `me` is our current nick.
    pub fn apply(&mut self, me: &str, m: &Message) {
        let is_me = |n: &str| n.eq_ignore_ascii_case(me);
        match m.command.as_str() {
            // :server 353 me = #chan :@op +voiced plain
            "353" => {
                let (Some(chan), Some(names)) = (m.params.get(2), m.params.last()) else {
                    return;
                };
                let set = self.chans.entry(key(chan)).or_default();
                for raw in names.split_whitespace() {
                    let nick = raw.trim_start_matches(PREFIXES);
                    // userhost-in-names: nick!user@host
                    let nick = nick.split('!').next().unwrap_or(nick);
                    if nick.is_empty() {
                        continue;
                    }
                    let prefix = raw
                        .chars()
                        .find(|c| PREFIXES.contains(c))
                        .map(String::from)
                        .unwrap_or_default();
                    set.insert(
                        key(nick),
                        Member {
                            nick: nick.to_string(),
                            prefix,
                        },
                    );
                }
            }
            "JOIN" => {
                let (Some(nick), Some(chan)) = (m.nick(), m.params.first()) else {
                    return;
                };
                if is_me(nick) {
                    // a fresh NAMES list follows
                    self.chans.insert(key(chan), BTreeMap::new());
                } else if let Some(set) = self.chans.get_mut(&key(chan)) {
                    set.insert(
                        key(nick),
                        Member {
                            nick: nick.to_string(),
                            prefix: String::new(),
                        },
                    );
                }
            }
            "PART" => {
                let (Some(nick), Some(chan)) = (m.nick(), m.params.first()) else {
                    return;
                };
                if is_me(nick) {
                    self.chans.remove(&key(chan));
                } else if let Some(set) = self.chans.get_mut(&key(chan)) {
                    set.remove(&key(nick));
                }
            }
            "KICK" => {
                let (Some(chan), Some(who)) = (m.params.first(), m.params.get(1)) else {
                    return;
                };
                if is_me(who) {
                    self.chans.remove(&key(chan));
                } else if let Some(set) = self.chans.get_mut(&key(chan)) {
                    set.remove(&key(who));
                }
            }
            "QUIT" => {
                if let Some(nick) = m.nick() {
                    for set in self.chans.values_mut() {
                        set.remove(&key(nick));
                    }
                }
            }
            "NICK" => {
                let (Some(old), Some(new)) = (m.nick(), m.params.first()) else {
                    return;
                };
                for set in self.chans.values_mut() {
                    if let Some(mut mem) = set.remove(&key(old)) {
                        mem.nick = new.clone();
                        set.insert(key(new), mem);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(l: &str) -> Message {
        Message::parse(l).unwrap()
    }

    fn nicks(m: &Members, c: &str) -> Vec<String> {
        m.list(c).into_iter().map(|x| x.nick).collect()
    }

    #[test]
    fn names_join_part_quit_nick_and_kick_are_followed() {
        let mut m = Members::default();
        assert!(!m.is_in("#zw"));
        m.apply("me", &p(":me!u@h JOIN :#ZW"));
        // two NAMES lines; prefixes (also several at once) are cut off, the highest one is kept
        m.apply("me", &p(":s 353 me = #ZW :me @Op +Voiced Plain"));
        m.apply(
            "me",
            &p(":s 353 me = #ZW :&@Multi ~Owner Zombie-AI!bot@host"),
        );
        m.apply("me", &p(":s 366 me #ZW :End of /NAMES list."));
        assert!(m.is_in("#zw"), "channel names are case-insensitive");
        assert_eq!(
            nicks(&m, "#ZW"),
            ["me", "Multi", "Op", "Owner", "Plain", "Voiced", "Zombie-AI"]
        );
        let get = |n: &str| {
            m.list("#zw")
                .into_iter()
                .find(|x| x.nick == n)
                .unwrap()
                .prefix
        };
        assert_eq!(
            (get("Op"), get("Voiced"), get("Plain"), get("Multi")),
            ("@".into(), "+".into(), "".into(), "&".into())
        );

        m.apply("me", &p(":New!u@h JOIN #zw"));
        m.apply("me", &p(":Plain!u@h PART #zw :bye"));
        m.apply("me", &p(":Op!u@h QUIT :gone"));
        m.apply("me", &p(":Voiced!u@h NICK :Renamed"));
        m.apply("me", &p(":Op2!u@h KICK #zw Owner :out"));
        assert_eq!(
            nicks(&m, "#zw"),
            ["me", "Multi", "New", "Renamed", "Zombie-AI"]
        );
        assert_eq!(
            m.list("#zw")
                .iter()
                .find(|x| x.nick == "Renamed")
                .unwrap()
                .prefix,
            "+",
            "status survives a nick change"
        );

        // our own PART / KICK / a new JOIN: the list is dropped or rebuilt
        m.apply("me", &p(":me!u@h KICK #zw me :bye"));
        assert!(!m.is_in("#zw") && m.list("#zw").is_empty());
        m.apply("me", &p(":me!u@h JOIN #zw"));
        assert!(
            m.is_in("#zw") && m.list("#zw").is_empty(),
            "rejoin starts empty until NAMES arrives"
        );
        m.clear();
        assert!(!m.is_in("#zw"));
    }

    #[test]
    fn unrelated_and_broken_lines_are_ignored() {
        let mut m = Members::default();
        m.apply("me", &p(":s 353 me")); // no channel / names
        m.apply("me", &p(":x!u@h PRIVMSG #a :hi"));
        m.apply("me", &p(":x!u@h JOIN")); // no channel
        m.apply("me", &p("JOIN #a")); // no prefix: not a join of someone
        assert!(!m.is_in("#a"));
    }
}
