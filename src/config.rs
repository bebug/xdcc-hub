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
    /// Address to listen on, e.g. `0.0.0.0:8080` (reachable from other devices) or `127.0.0.1:8080`.
    /// The command line argument wins; default `127.0.0.1:8080`.
    #[serde(default)]
    pub bind: Option<String>,
    /// Announce the app as `<name>.local` on the local network (multicast DNS).
    #[serde(default)]
    pub mdns: Option<Mdns>,
    /// Optional HTTP Basic login for the whole web interface (UI, API, downloads).
    #[serde(default)]
    pub web_auth: Option<crate::webauth::WebAuthConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Mdns {
    /// Host label, e.g. `xdcc` -> `http://xdcc.local:8080`.
    pub name: String,
}

/// Download behaviour (optional in the JSON file).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DownloadSettings {
    /// How long to wait for the bot's DCC offer (bots often have long queues). Default 30 min.
    pub offer_wait_ms: u64,
    /// Your public IPv4 address, needed when a bot offers PASSIVE DCC (we listen, the bot connects).
    pub passive_ip: Option<String>,
    /// Port range we listen on for passive DCC, e.g. "49152-49199". Forward it on your router.
    pub passive_ports: String,
    /// How long we wait for the bot to connect to us in a passive transfer.
    pub passive_accept_secs: u64,
    /// Files in `download_dir` older than this many seconds are deleted (default 3600 = 1 hour,
    /// 0 = keep forever). The directory is treated as a cache owned by the app.
    pub retention_secs: u64,
    /// Accept DCC offers that point to loopback/private/link-local addresses. Default false: a
    /// malicious bot could otherwise make this host connect to your LAN or localhost services.
    /// Only for the local test bed.
    pub allow_private_dcc: bool,
    /// Largest file in MiB (also enforced while receiving when the bot announces no size).
    pub max_file_size_mb: u64,
    /// TCP connect timeout for active DCC.
    pub dcc_connect_timeout_secs: u64,
    /// A transfer is aborted after this many seconds without data.
    pub dcc_idle_timeout_secs: u64,
    /// Downloads running or waiting in a bot queue at the same time; the next request gets HTTP 429.
    pub max_parallel_downloads: usize,
    /// Continue left-over partial files with `DCC RESUME` (a failed download that is retried).
    pub resume: bool,
    /// Seconds to wait for the bot's `DCC ACCEPT`; then the file is downloaded from the start.
    pub resume_wait_secs: u64,
    /// Executable file types (exe, bat, apk, double extensions like film.mp4.exe ...): `warn`
    /// (UI marks them red and asks first, default) or `block` (refused when the bot offers them).
    pub risky_files: String,
    /// Optional virus scan of finished downloads with ClamAV (off by default).
    pub scan: crate::scan::ScanSettings,
}

impl DownloadSettings {
    /// Passive settings plus the safety limits, as used by `transfer::fetch_pack`.
    pub fn dcc_opts(&self) -> Result<crate::dcc::DccOpts, String> {
        Ok(crate::dcc::DccOpts {
            passive: self.passive()?,
            limits: crate::dcc::DccLimits {
                allow_private: self.allow_private_dcc,
                max_file_size: self.max_file_size_mb.saturating_mul(1024 * 1024),
                connect_timeout: Duration::from_secs(self.dcc_connect_timeout_secs),
                idle_timeout: Duration::from_secs(self.dcc_idle_timeout_secs),
                block_risky: crate::risk::RiskyMode::parse(&self.risky_files)
                    == Some(crate::risk::RiskyMode::Block),
                resume: self.resume,
                resume_wait: Duration::from_secs(self.resume_wait_secs),
                keep_parts: Default::default(),
            },
        })
    }

    /// Parsed passive-DCC settings (validated in `Config::validate`).
    pub fn passive(&self) -> Result<crate::dcc::PassiveCfg, String> {
        let ip = match self.passive_ip.as_deref() {
            None | Some("") => None,
            Some(s) => Some(
                s.parse::<std::net::Ipv4Addr>()
                    .map_err(|_| format!("passive_ip '{s}' is not an IPv4 address"))?,
            ),
        };
        let (a, b) = self.passive_ports.split_once('-').ok_or_else(|| {
            format!(
                "passive_ports '{}' must look like 49152-49199",
                self.passive_ports
            )
        })?;
        let (a, b): (u16, u16) = (
            a.trim()
                .parse()
                .map_err(|_| "passive_ports: bad start port".to_string())?,
            b.trim()
                .parse()
                .map_err(|_| "passive_ports: bad end port".to_string())?,
        );
        if a == 0 || a > b {
            return Err(format!(
                "passive_ports '{}': start must be 1..=end",
                self.passive_ports
            ));
        }
        Ok(crate::dcc::PassiveCfg {
            ip,
            ports: a..=b,
            accept_timeout: Duration::from_secs(self.passive_accept_secs.max(1)),
        })
    }
}

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            offer_wait_ms: 30 * 60 * 1000,
            passive_ip: None,
            passive_ports: "49152-49199".into(),
            passive_accept_secs: 120,
            retention_secs: 3600,
            allow_private_dcc: false,
            max_file_size_mb: 20 * 1024,
            dcc_connect_timeout_secs: 20,
            dcc_idle_timeout_secs: 60,
            max_parallel_downloads: 8,
            resume: true,
            resume_wait_secs: 10,
            risky_files: "warn".into(),
            scan: Default::default(),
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
    /// Results kept per search; further ones are dropped and the search is marked `truncated`.
    pub max_results: usize,
    /// Minimum time between two search commands on the same server. Many channels ban for repeated
    /// identical messages ("duplicate"); a search that comes too early waits. 0 = off.
    pub min_gap_ms: u64,
}

impl Default for SearchSettings {
    fn default() -> Self {
        Self {
            first_wait_ms: 15_000,
            idle_ms: 5_000,
            max_ms: 45_000,
            max_queued: 10,
            max_results: 500,
            min_gap_ms: 8_000,
        }
    }
}

fn default_verify() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct Server {
    pub id: String,
    pub host: String,
    pub port: u16,
    /// Connect with TLS (usually port 6697).
    #[serde(default)]
    pub tls: bool,
    /// Verify the server certificate (default true). `false` accepts ANY certificate.
    /// Set to `false` for servers with invalid/expired/self-signed certificates.
    #[serde(default = "default_verify")]
    pub tls_verify: bool,
    /// Extra trusted CA or server certificate (PEM file) for private networks.
    #[serde(default)]
    pub tls_ca_file: Option<String>,
    /// Fixed nick. Absent, empty or `"auto"`: a random nick (`xh` + 6 characters) is generated on first
    /// start and kept in `accounts.json`, one per server. That keeps a shared config free of names.
    #[serde(default)]
    pub nick: String,
    /// Fallbacks for 433/432/436/437. With an automatic nick and no list: `<nick>_` and `<nick>__`.
    #[serde(default)]
    pub alt_nicks: Vec<String>,
    #[serde(default)]
    pub auth: Auth,
    pub channels: Vec<Channel>,
    /// Raw IRC lines sent after login/auth and before joining, e.g. `MODE mynick +x` or
    /// `PRIVMSG HostServ :ON`. Not logged (may contain secrets).
    #[serde(default)]
    pub perform: Vec<String>,
    /// Wait this long after `perform` before joining (vHost/cloak must be active first).
    #[serde(default)]
    pub join_delay_ms: u64,
    /// Re-send JOIN for channels that are not joined every N seconds (invite-only, banned, +R,
    /// bad key, kicked ...). 0 = never retry.
    #[serde(default = "default_join_retry")]
    pub join_retry_secs: u64,
}

fn default_join_retry() -> u64 {
    60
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
    /// Channel password (mode +k): sent as `JOIN #chan <key>`.
    #[serde(default)]
    pub key: Option<String>,
    /// Only join, never search here (e.g. a channel you must stay in while downloading).
    #[serde(default)]
    pub join_only: bool,
    #[serde(default)]
    pub search: Search,
    /// Regex for one result line with the named groups `pack`, `size` and `name`; optional group
    /// `bot` = the nick to send `xdcc send #pack` to (use it when the search bot lists packs of
    /// OTHER bots; without it the nick that sent the line is used). Not needed for `join_only`.
    #[serde(default)]
    pub result_pattern: String,
}

/// The search trigger most XDCC channels understand.
pub const DEFAULT_SEARCH_COMMAND: &str = "!s {query}";

impl Default for Search {
    fn default() -> Self {
        Self {
            command: default_search_command(),
            reply: "channel".into(),
            match_query: false,
        }
    }
}

fn default_search_command() -> String {
    DEFAULT_SEARCH_COMMAND.into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Search {
    /// Message sent to the channel; `{query}` is replaced. Default: `!s {query}`.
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
        Self::parse_with(s, |k| std::env::var(k).ok())
    }

    fn parse_with(s: &str, env: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
        let mut c: Config = serde_json::from_str(s)?;
        c.apply_env(env)?;
        c.validate()?;
        Ok(c)
    }

    /// Environment overrides, so that `docker run -e ...` works without editing the file. They win
    /// over the config file; empty values are ignored. `XDCC_AUTH_METHOD_<SERVER_ID>` wins over
    /// `XDCC_AUTH_METHOD` (all servers).
    fn apply_env(&mut self, env: impl Fn(&str) -> Option<String>) -> Result<(), ConfigError> {
        let get = |k: &str| {
            env(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        if let Some(v) = get("XDCC_MAX_FILE_SIZE_MB") {
            self.download.max_file_size_mb = v.parse().map_err(|_| {
                ConfigError::Invalid(format!("XDCC_MAX_FILE_SIZE_MB '{v}' is not a whole number"))
            })?;
        }
        if let Some(v) = get("XDCC_PASSIVE_IP") {
            self.download.passive_ip = Some(v);
        }
        for s in &mut self.servers {
            let id: String =
                s.id.chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() {
                            c.to_ascii_uppercase()
                        } else {
                            '_'
                        }
                    })
                    .collect();
            if let Some(m) =
                get(&format!("XDCC_AUTH_METHOD_{id}")).or_else(|| get("XDCC_AUTH_METHOD"))
            {
                s.auth.method = m;
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let bad = |m: String| Err(ConfigError::Invalid(m));
        if self.servers.is_empty() {
            return bad("no servers configured".into());
        }
        if let Some(m) = &self.mdns
            && !crate::mdns::valid_name(&m.name)
        {
            return bad(format!(
                "mdns.name '{}' must be a DNS label: a-z, 0-9 and '-' (max 63 characters)",
                m.name
            ));
        }
        if let Some(w) = &self.web_auth
            && let Err(e) = w.validate()
        {
            return bad(e);
        }
        if let Some(b) = &self.bind
            && b.parse::<std::net::SocketAddr>().is_err()
        {
            return bad(format!("bind '{b}' must look like 0.0.0.0:8080"));
        }
        let t = &self.search;
        if t.first_wait_ms == 0
            || t.idle_ms == 0
            || t.max_ms == 0
            || t.max_queued == 0
            || t.max_results == 0
        {
            return bad(
                "search: first_wait_ms, idle_ms, max_ms, max_queued and max_results must be > 0"
                    .into(),
            );
        }
        if let Err(e) = self.download.passive() {
            return bad(format!("download: {e}"));
        }
        let d = &self.download;
        if let Err(e) = d.scan.validate() {
            return bad(e);
        }
        if crate::risk::RiskyMode::parse(&d.risky_files).is_none() {
            return bad(format!(
                "download.risky_files must be \"warn\" or \"block\", not '{}'",
                d.risky_files
            ));
        }
        if d.max_file_size_mb == 0
            || d.dcc_connect_timeout_secs == 0
            || d.dcc_idle_timeout_secs == 0
            || d.max_parallel_downloads == 0
            || d.resume_wait_secs == 0
        {
            return bad("download: max_file_size_mb, dcc_connect_timeout_secs, dcc_idle_timeout_secs, max_parallel_downloads and resume_wait_secs must be > 0".into());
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
            if s.host.is_empty() || s.port == 0 {
                return bad(format!("server '{}': host/port required", s.id));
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
            for line in &s.perform {
                if line.trim().is_empty() || line.contains(['\r', '\n', '\0']) {
                    return bad(format!(
                        "server '{}': perform lines must be non-empty single IRC lines",
                        s.id
                    ));
                }
            }
            for ch in &s.channels {
                if let Some(k) = &ch.key
                    && (k.is_empty() || k.contains([' ', ',', '\r', '\n', '\0']))
                {
                    return bad(format!(
                        "{}/{}: key must be non-empty without spaces or commas",
                        s.id, ch.name
                    ));
                }
                if !(ch.name.starts_with('#') || ch.name.starts_with('&')) {
                    return bad(format!("server '{}': bad channel '{}'", s.id, ch.name));
                }
                if ch.join_only {
                    continue;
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
                for g in ["pack", "size", "name"] {
                    if !re.capture_names().flatten().any(|n| n == g) {
                        return bad(format!("{}/{}: regex lacks group '{g}'", s.id, ch.name));
                    }
                }
            }
        }
        Ok(())
    }
}

impl Config {
    /// Fill in the nicks of servers that have no fixed one (see [`Server::nick`]).
    pub fn resolve_nicks(
        &mut self,
        store: &mut crate::accounts::AccountStore,
    ) -> anyhow::Result<()> {
        for s in &mut self.servers {
            let auto = crate::accounts::is_auto_nick(&s.nick);
            s.nick = store.resolve_nick(&s.id, &s.nick)?;
            if auto {
                tracing::info!(server = %s.id, nick = %s.nick, "nick generated (kept in accounts.json)");
                if s.alt_nicks.is_empty() {
                    s.alt_nicks = vec![format!("{}_", s.nick), format!("{}__", s.nick)];
                }
            }
        }
        Ok(())
    }
}

impl Server {
    pub fn to_spec(&self) -> ServerSpec {
        if self.tls && !self.tls_verify {
            tracing::warn!(server = %self.id, "TLS certificate verification is OFF for this server");
        }
        let mut nicks = vec![self.nick.clone()];
        nicks.extend(self.alt_nicks.iter().cloned());
        ServerSpec {
            addr: format!("{}:{}", self.host, self.port),
            host: self.host.clone(),
            tls: self.tls.then(|| crate::tls::TlsOpts {
                verify: self.tls_verify,
                ca_file: self.tls_ca_file.as_ref().map(std::path::PathBuf::from),
            }),
            nicks,
            channels: self
                .channels
                .iter()
                .map(|c| (c.name.clone(), c.key.clone()))
                .collect(),
            perform: self.perform.clone(),
            join_delay: Duration::from_millis(self.join_delay_ms),
            join_retry: (self.join_retry_secs > 0)
                .then(|| Duration::from_secs(self.join_retry_secs)),
            backoff_base: Duration::from_secs(2),
            backoff_max: Duration::from_secs(300),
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
        assert_eq!(
            spec.channels
                .iter()
                .map(|c| c.0.as_str())
                .collect::<Vec<_>>(),
            vec!["#movies", "#music"]
        );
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
        let bad = EXAMPLE.replacen("@search {query}", "@search", 1);
        assert!(Config::parse(&bad).is_err());
    }

    #[test]
    fn passive_settings_are_validated() {
        let mini = |extra: &str| {
            format!(
                r##"{{"download_dir":"d","download":{{{extra}}},"servers":[{{"id":"a","host":"h","port":1,"nick":"n",
                "channels":[{{"name":"#a","search":{{"command":"@f {{query}}","reply":"channel"}},
                "result_pattern":"(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}}]}}]}}"##
            )
        };
        assert!(
            Config::parse(&mini(
                r#""passive_ip":"203.0.113.5","passive_ports":"49200-49210""#
            ))
            .is_ok()
        );
        assert!(Config::parse(&mini(r#""passive_ip":"example.com""#)).is_err());
        assert!(Config::parse(&mini(r#""passive_ports":"49200""#)).is_err());
        assert!(Config::parse(&mini(r#""passive_ports":"50000-49000""#)).is_err());
        assert!(Config::parse(&mini(r#""passive_ports":"0-10""#)).is_err());
        let c = Config::parse(&mini("")).unwrap();
        assert!(c.download.passive().unwrap().ip.is_none());
    }

    #[test]
    fn tls_verify_can_be_disabled_per_server() {
        let json = |extra: &str| {
            format!(
                r##"{{"download_dir":"d","servers":[{{"id":"a","host":"h","port":6697,"tls":true{extra},"nick":"n",
                "channels":[{{"name":"#a","search":{{"reply":"channel"}},
                "result_pattern":"(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}}]}}]}}"##
            )
        };
        let strict = Config::parse(&json("")).unwrap().servers[0].to_spec();
        assert!(strict.tls.unwrap().verify, "verification is on by default");
        let lax = Config::parse(&json(r#","tls_verify":false"#))
            .unwrap()
            .servers[0]
            .to_spec();
        assert!(!lax.tls.unwrap().verify);
    }

    #[test]
    fn search_command_defaults_to_bang_s() {
        let json = r##"{"download_dir":"d","servers":[{"id":"a","host":"h","port":1,"nick":"n",
            "channels":[{"name":"#a","search":{"reply":"channel"},
            "result_pattern":"(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}]}]}"##;
        let c = Config::parse(json).unwrap();
        assert_eq!(c.servers[0].channels[0].search.command, "!s {query}");
        assert_eq!(
            crate::search::render_command(&c.servers[0].channels[0].search.command, "big"),
            "!s big"
        );
        // an explicit command still wins
        let json2 = json.replace("\"reply\"", "\"command\":\"@search {query}\",\"reply\"");
        let c = Config::parse(&json2).unwrap();
        assert_eq!(c.servers[0].channels[0].search.command, "@search {query}");
    }

    #[test]
    fn rejects_bad_keys_and_perform_lines() {
        let mk = |extra: &str, key: &str| {
            format!(
                r##"{{"download_dir":"d","servers":[{{"id":"a","host":"h","port":1,"nick":"n"{extra},
                "channels":[{{"name":"#a"{key},"search":{{"reply":"channel"}},
                "result_pattern":"(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}}]}}]}}"##
            )
        };
        assert!(Config::parse(&mk(r#","perform":["MODE n +x"]"#, r#","key":"pw""#)).is_ok());
        assert!(Config::parse(&mk("", r#","key":"has space""#)).is_err());
        assert!(Config::parse(&mk("", r#","key":"""#)).is_err());
        assert!(Config::parse(&mk(r#","perform":["MODE n +x\r\nQUIT"]"#, "")).is_err());
        assert!(Config::parse(&mk(r#","perform":[""]"#, "")).is_err());
        let c = Config::parse(&mk("", "")).unwrap();
        assert_eq!(c.servers[0].join_retry_secs, 60);
        assert_eq!(c.servers[0].join_delay_ms, 0);
    }

    #[test]
    fn join_only_channels_need_no_search_settings() {
        let json = r##"{"download_dir":"d","servers":[{"id":"a","host":"h","port":1,"nick":"n","channels":[
            {"name":"#xdcc","join_only":true},
            {"name":"#chat","search":{"reply":"notice"},"result_pattern":"(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}]}]}"##;
        let c = Config::parse(json).unwrap();
        assert!(c.servers[0].channels[0].join_only);
        // a searchable channel still needs a valid pattern, incl. the size group
        let bad = json.replace("(?P<size>\\\\S+) ", "");
        assert!(Config::parse(&bad).is_err());
        let bad = json.replace(
            "\"result_pattern\":\"(?P<pack>\\\\d+) (?P<size>\\\\S+) (?P<name>.+)\"",
            "\"x\":1",
        );
        assert!(Config::parse(&bad).is_err());
    }

    #[test]
    fn dcc_safety_settings_have_strict_defaults_and_are_validated() {
        let mk = |extra: &str| {
            format!(
                r##"{{"download_dir":"d","download":{{{extra}}},"servers":[{{"id":"a","host":"h","port":1,"nick":"n",
                "channels":[{{"name":"#a","search":{{"reply":"channel"}},
                "result_pattern":"(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}}]}}]}}"##
            )
        };
        let c = Config::parse(&mk("")).unwrap();
        let o = c.download.dcc_opts().unwrap();
        assert!(
            !o.limits.allow_private,
            "private DCC targets are refused by default"
        );
        assert_eq!(o.limits.max_file_size, 20 * 1024 * 1024 * 1024);
        assert_eq!(o.limits.connect_timeout.as_secs(), 20);
        assert_eq!(o.limits.idle_timeout.as_secs(), 60);
        assert_eq!(c.download.max_parallel_downloads, 8);
        let c = Config::parse(&mk(r#""allow_private_dcc":true,"max_file_size_mb":5"#)).unwrap();
        let o = c.download.dcc_opts().unwrap();
        assert!(o.limits.allow_private);
        assert_eq!(o.limits.max_file_size, 5 * 1024 * 1024);
        for zero in [
            "max_file_size_mb",
            "dcc_connect_timeout_secs",
            "dcc_idle_timeout_secs",
            "max_parallel_downloads",
        ] {
            assert!(
                Config::parse(&mk(&format!(r#""{zero}":0"#))).is_err(),
                "{zero}=0 must be rejected"
            );
        }
    }

    #[test]
    fn bind_and_mdns_are_validated() {
        let mk = |extra: &str| {
            format!(
                r##"{{"download_dir":"d"{extra},"servers":[{{"id":"a","host":"h","port":1,"nick":"n",
                "channels":[{{"name":"#a","search":{{"reply":"channel"}},
                "result_pattern":"(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}}]}}]}}"##
            )
        };
        let c = Config::parse(&mk(r#","bind":"0.0.0.0:8080","mdns":{"name":"xdcc"}"#)).unwrap();
        assert_eq!(c.bind.as_deref(), Some("0.0.0.0:8080"));
        assert_eq!(c.mdns.unwrap().name, "xdcc");
        let c = Config::parse(&mk("")).unwrap();
        assert!(c.bind.is_none() && c.mdns.is_none());
        assert!(Config::parse(&mk(r#","bind":"8080""#)).is_err());
        assert!(
            Config::parse(&mk(r#","bind":"localhost:8080""#)).is_err(),
            "IP:port only"
        );
        assert!(Config::parse(&mk(r#","mdns":{"name":"xdcc.local"}"#)).is_err());
        assert!(Config::parse(&mk(r#","mdns":{"name":"Has Space"}"#)).is_err());
    }

    /// The ready-made test bed config for other machines must stay valid and complete.
    #[test]
    fn lan_testbed_config_parses_and_has_the_expected_settings() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/testenv/testbed.lan.config.json"
        );
        let c = Config::load(std::path::Path::new(path)).unwrap();
        assert_eq!(c.bind.as_deref(), Some("0.0.0.0:8080"));
        assert_eq!(c.mdns.as_ref().unwrap().name, "xdcc");
        let w = c.web_auth.as_ref().unwrap();
        assert_eq!(
            (w.user.as_str(), w.password.as_deref()),
            ("xdcc", Some("xdcc"))
        );
        assert!(!c.download.scan.enabled, "no virus scan");
        assert!(
            c.download.allow_private_dcc,
            "the test bots offer DCC on 127.0.0.1"
        );
        assert_eq!(c.servers[0].channels.len(), 11);
    }

    #[test]
    fn servers_without_a_nick_get_a_generated_one_with_fallbacks() {
        let cfg = |servers: &str| {
            Config::parse(&format!(
                r##"{{"download_dir":"d","servers":[{servers}]}}"##
            ))
            .unwrap()
        };
        let chan = r##""channels":[{"name":"#a","join_only":true}]"##;
        let mut c = cfg(&format!(
            r##"{{"id":"a","host":"h","port":1,{chan}}},
               {{"id":"b","host":"h","port":1,"nick":"auto",{chan}}},
               {{"id":"c","host":"h","port":1,"nick":"mine","alt_nicks":["mine2"],{chan}}},
               {{"id":"d","host":"h","port":1,"alt_nicks":["x1"],{chan}}}"##
        ));
        let path = std::env::temp_dir().join(format!("xh-cfgnick-{}.json", std::process::id()));
        std::fs::remove_file(&path).ok();
        let mut store = crate::accounts::AccountStore::open(&path).unwrap();
        c.resolve_nicks(&mut store).unwrap();
        let s = |id: &str| c.servers.iter().find(|s| s.id == id).unwrap();
        assert!(
            s("a").nick.starts_with("xh") && s("a").nick.len() == 8,
            "{}",
            s("a").nick
        );
        assert_ne!(s("a").nick, s("b").nick, "every server gets its own nick");
        assert_eq!(
            s("a").alt_nicks,
            [format!("{}_", s("a").nick), format!("{}__", s("a").nick)]
        );
        assert_eq!(
            (s("c").nick.as_str(), s("c").alt_nicks.as_slice()),
            ("mine", ["mine2".to_string()].as_slice())
        );
        assert_eq!(s("d").alt_nicks, ["x1"], "own fallbacks are kept");
        assert!(s("d").nick.starts_with("xh"));
        // a second start (same accounts.json) yields the same nicks
        let mut c2 = cfg(&format!(r##"{{"id":"a","host":"h","port":1,{chan}}}"##));
        c2.resolve_nicks(&mut crate::accounts::AccountStore::open(&path).unwrap())
            .unwrap();
        assert_eq!(c2.servers[0].nick, s("a").nick);
        std::fs::remove_file(&path).ok();
    }

    /// The Docker image starts from `docker/config.default.json`: it must load, and it must list the
    /// same servers as the repo's `config.json` (so the two cannot drift apart unnoticed).
    #[test]
    fn docker_default_config_loads_and_matches_the_repo_config() {
        let dir = env!("CARGO_MANIFEST_DIR");
        let docker = format!("{dir}/docker/config.default.json");
        let c = Config::load(std::path::Path::new(&docker)).unwrap();
        assert!(c.bind.is_none(), "the bind address comes from XDCC_BIND");
        assert!(c.web_auth.is_none(), "no login is baked into an image");
        let read = |p: &str| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
        };
        let a = read(&docker);
        let b = read(&format!("{dir}/config.json"));
        assert_eq!(
            a["servers"], b["servers"],
            "docker/config.default.json and config.json list different servers"
        );
        assert_eq!(a["search"], b["search"]);
        assert_eq!(a["download"], b["download"]);
    }

    #[test]
    fn environment_overrides_the_file() {
        let json = include_str!("../docker/config.default.json");
        let c = Config::parse_with(json, |k| match k {
            "XDCC_MAX_FILE_SIZE_MB" => Some("51200".into()),
            "XDCC_PASSIVE_IP" => Some("203.0.113.7".into()),
            "XDCC_AUTH_METHOD" => Some("none".into()),
            "XDCC_AUTH_METHOD_RIZON" => Some("nickserv".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(c.download.max_file_size_mb, 51200);
        assert_eq!(c.download.passive_ip.as_deref(), Some("203.0.113.7"));
        for s in &c.servers {
            let want = if s.id == "rizon" { "nickserv" } else { "none" };
            assert_eq!(s.auth.method, want, "{}", s.id);
        }
        for (key, bad) in [
            ("XDCC_MAX_FILE_SIZE_MB", "50GB"),
            ("XDCC_MAX_FILE_SIZE_MB", "0"),
            ("XDCC_PASSIVE_IP", "example.org"),
            ("XDCC_AUTH_METHOD", "sasl"),
        ] {
            let r = Config::parse_with(json, |k| (k == key).then(|| bad.to_string()));
            assert!(r.is_err(), "{key}={bad} must be refused");
        }
        // empty = not set
        assert!(Config::parse_with(json, |_| Some(String::new())).is_ok());
    }
}
