//! Static JSON config: loading, validation, conversion to `ServerSpec`.

use crate::supervisor::ServerSpec;
use regex::Regex;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub download_dir: String,
    pub servers: Vec<Server>,
    #[serde(default)]
    pub search: SearchSettings,
    #[serde(default)]
    pub download: DownloadSettings,
}

/// Download behaviour (optional in the JSON file).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DownloadSettings {
    /// How long to wait for the bot's DCC offer (bots often have long queues). Default 30 min.
    pub offer_wait_ms: u64,
}

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            offer_wait_ms: 30 * 60 * 1000,
        }
    }
}

/// Timing and queue limits of live searches (all optional in the JSON file).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SearchSettings {
    /// How long to wait for the FIRST reply of a server (bots can be slow).
    pub first_wait_ms: u64,
    /// A search on a server ends this long after its last new result.
    pub idle_ms: u64,
    /// Hard upper bound for one search on one server.
    pub max_ms: u64,
    /// Searches running or waiting at the same time; the next one is refused immediately.
    pub max_queued: usize,
}

impl Default for SearchSettings {
    fn default() -> Self {
        Self {
            first_wait_ms: 15_000,
            idle_ms: 5_000,
            max_ms: 45_000,
            max_queued: 10,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Server {
    pub id: String,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub tls: bool,
    pub nick: String,
    #[serde(default)]
    pub alt_nicks: Vec<String>,
    #[serde(default)]
    pub auth: Auth,
    pub channels: Vec<Channel>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Auth {
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub auto_register: bool,
    pub register_command: Option<String>,
    pub email: Option<String>,
    pub identify_command: Option<String>,
    pub wait_for_identify_ms: Option<u64>,
}

fn default_method() -> String {
    "none".into()
}

impl Default for Auth {
    fn default() -> Self {
        Auth {
            method: default_method(),
            auto_register: false,
            register_command: None,
            email: None,
            identify_command: None,
            wait_for_identify_ms: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Channel {
    pub name: String,
    pub search: Search,
    pub result_pattern: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Search {
    pub command: String,
    /// Where the bot answers: `channel` (message in the channel), `notice` (NOTICE to our nick)
    /// or `private` (PRIVMSG or NOTICE to our nick).
    pub reply: String,
    /// Keep only results whose name contains every query word (filters replies the bots send to
    /// OTHER users' searches in the same channel). Default: OFF - better one superfluous hit
    /// than a missing one. Turn on for busy channels.
    #[serde(default)]
    pub match_query: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid config: {0}")]
    Invalid(String),
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    pub fn parse(s: &str) -> Result<Config, ConfigError> {
        let c: Config = serde_json::from_str(s)?;
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let bad = |m: String| Err(ConfigError::Invalid(m));
        if self.servers.is_empty() {
            return bad("no servers configured".into());
        }
        let t = &self.search;
        if t.first_wait_ms == 0 || t.idle_ms == 0 || t.max_ms == 0 || t.max_queued == 0 {
            return bad("search: first_wait_ms, idle_ms, max_ms and max_queued must be > 0".into());
        }
        if self.download.offer_wait_ms == 0 {
            return bad("download.offer_wait_ms must be > 0".into());
        }
        if t.max_ms < t.first_wait_ms.min(t.idle_ms) {
            return bad("search: max_ms must not be smaller than first_wait_ms/idle_ms".into());
        }
        let mut ids = HashSet::new();
        for s in &self.servers {
            if !ids.insert(&s.id) {
                return bad(format!("duplicate server id '{}'", s.id));
            }
            if s.host.is_empty() || s.port == 0 || s.nick.is_empty() {
                return bad(format!("server '{}': host/port/nick required", s.id));
            }
            if s.channels.is_empty() {
                return bad(format!("server '{}': no channels", s.id));
            }
            if !["none", "nickserv"].contains(&s.auth.method.as_str()) {
                return bad(format!(
                    "server '{}': unknown auth method '{}'",
                    s.id, s.auth.method
                ));
            }
            for ch in &s.channels {
                if !(ch.name.starts_with('#') || ch.name.starts_with('&')) {
                    return bad(format!("server '{}': bad channel '{}'", s.id, ch.name));
                }
                if !ch.search.command.contains("{query}") {
                    return bad(format!(
                        "{}/{}: search.command needs {{query}}",
                        s.id, ch.name
                    ));
                }
                if ch.search.reply == "dcc_list" {
                    return bad(format!(
                        "{}/{}: reply 'dcc_list' is not supported yet (use channel, notice or private)",
                        s.id, ch.name
                    ));
                }
                if !["channel", "notice", "private"].contains(&ch.search.reply.as_str()) {
                    return bad(format!(
                        "{}/{}: unknown reply '{}'",
                        s.id, ch.name, ch.search.reply
                    ));
                }
                let re = Regex::new(&ch.result_pattern).map_err(|e| {
                    ConfigError::Invalid(format!("{}/{}: regex: {e}", s.id, ch.name))
                })?;
                for g in ["pack", "name"] {
                    if !re.capture_names().flatten().any(|n| n == g) {
                        return bad(format!("{}/{}: regex lacks group '{g}'", s.id, ch.name));
                    }
                }
            }
        }
        Ok(())
    }
}

impl Server {
    pub fn to_spec(&self) -> ServerSpec {
        let mut nicks = vec![self.nick.clone()];
        nicks.extend(self.alt_nicks.iter().cloned());
        ServerSpec {
            addr: format!("{}:{}", self.host, self.port),
            nicks,
            channels: self.channels.iter().map(|c| c.name.clone()).collect(),
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../config.example.json");

    #[test]
    fn example_config_is_valid() {
        let c = Config::parse(EXAMPLE).unwrap();
        assert_eq!(c.servers.len(), 2);
        let spec = c.servers[0].to_spec();
        assert_eq!(spec.addr, "127.0.0.1:6667");
        assert_eq!(spec.nicks.len(), 3);
        assert_eq!(spec.channels, vec!["#movies", "#music"]);
    }

    #[test]
    fn rejects_bad_regex_and_missing_groups() {
        let bad = EXAMPLE.replacen("(?P<pack>", "(?P<pk>", 1);
        assert!(Config::parse(&bad).is_err());
        let bad = EXAMPLE.replacen("\"^#(?P<pack>", "\"^#(", 1);
        assert!(Config::parse(&bad).is_err());
    }

    #[test]
    fn rejects_dup_ids_and_missing_query() {
        let bad = EXAMPLE.replace("example-net", "local");
        assert!(matches!(Config::parse(&bad), Err(ConfigError::Invalid(_))));
        let bad = EXAMPLE.replacen("@find {query}", "@find", 1);
        assert!(Config::parse(&bad).is_err());
    }
}
