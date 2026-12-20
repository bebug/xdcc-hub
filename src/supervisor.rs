//! Persistent connection per IRC server: connect, authenticate, join, keep alive, reconnect with
//! backoff. Everyone else talks to it through a [`ServerHandle`] (send commands, subscribe to
//! incoming messages, watch status).

use crate::accounts::AccountStore;
use crate::auth::authenticate;
use crate::backoff::Backoff;
use crate::client::{Client, Endpoint};
use crate::config::Server;
use crate::irc::Message;
use crate::status::{ChanState, ConnState, ServerStatus};
use anyhow::{Result, bail};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, watch};

#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub addr: String,
    /// Host name for TLS (SNI / certificate check).
    pub host: String,
    pub tls: Option<crate::tls::TlsOpts>,
    pub nicks: Vec<String>,
    /// (name, optional key)
    pub channels: Vec<(String, Option<String>)>,
    pub perform: Vec<String>,
    pub join_delay: Duration,
    pub join_retry: Option<Duration>,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
}

struct AbortOnDrop(tokio::task::AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Cheap to clone. The connection task stops when the last handle is dropped.
#[derive(Clone)]
pub struct ServerHandle {
    pub id: String,
    cmd_tx: mpsc::Sender<Message>,
    events: broadcast::Sender<Message>,
    status: watch::Receiver<ServerStatus>,
    log: Arc<crate::irclog::IrcLog>,
    members: Arc<Mutex<crate::members::Members>>,
    search_lock: Arc<tokio::sync::Mutex<()>>,
    /// When the last search command went out (for `search.min_gap_ms`).
    last_search: Arc<Mutex<Option<std::time::Instant>>>,
    /// One lock per bot nick (lower case): a bot serves one transfer per user at a time.
    bot_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    _guard: Arc<AbortOnDrop>,
}

impl ServerHandle {
    /// Leave the network politely: send `QUIT`, give the server a moment to close the connection,
    /// then stop the connection task for good (no reconnect). Safe to call on a connection that is
    /// not up (it is simply stopped).
    pub async fn quit(&self, reason: &str, wait: Duration) {
        if self.status.borrow().state == ConnState::Connected {
            let _ = self
                .cmd_tx
                .send_timeout(Message::new("QUIT", &[reason]), Duration::from_millis(500))
                .await;
            self.wait_status(wait, |s| s.state != ConnState::Connected)
                .await;
        }
        self._guard.0.abort();
    }

    /// The raw IRC traffic of this server (last lines, secrets masked).
    pub fn log(&self) -> &Arc<crate::irclog::IrcLog> {
        &self.log
    }

    /// Whether we are in `channel`, and its nicks (empty when we are not in it).
    pub fn channel_members(&self, channel: &str) -> (bool, Vec<crate::members::Member>) {
        let m = self.members.lock().unwrap();
        (m.is_in(channel), m.list(channel))
    }

    pub fn status(&self) -> ServerStatus {
        self.status.borrow().clone()
    }

    /// Only one search at a time per server: the bots' answers carry no request id, so while one
    /// search collects replies nobody else may send a query on this connection.
    pub async fn lock_search(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.search_lock).lock_owned().await
    }

    /// Wait until at least `gap` has passed since the previous search command on this server and
    /// remember now as the new send time. Channels ban for repeated identical messages ("duplicate"),
    /// so searches must not follow each other too fast. Call while holding the search lock.
    pub async fn pace_search(&self, gap: std::time::Duration) {
        let wait = {
            let last = self.last_search.lock().unwrap();
            last.map(|t| (t + gap).saturating_duration_since(std::time::Instant::now()))
        };
        if let Some(w) = wait.filter(|w| !w.is_zero()) {
            tracing::info!(server = %self.id, wait_ms = w.as_millis() as u64, "search paced to avoid flood protection");
            tokio::time::sleep(w).await;
        }
        *self.last_search.lock().unwrap() = Some(std::time::Instant::now());
    }

    /// The lock that serializes downloads from the same bot (two concurrent requests would
    /// confuse the bot's queue and the DCC offers). Hold the owned guard until the transfer is over.
    pub fn bot_lock(&self, bot: &str) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(
            self.bot_locks
                .lock()
                .unwrap()
                .entry(bot.to_ascii_lowercase())
                .or_default(),
        )
    }

    pub fn watch_status(&self) -> watch::Receiver<ServerStatus> {
        self.status.clone()
    }

    /// All messages the server sends us (call BEFORE sending the command you expect answers to).
    pub fn subscribe(&self) -> broadcast::Receiver<Message> {
        self.events.subscribe()
    }

    /// Queue a message; fails fast if we are not connected (no stale commands after reconnect).
    pub async fn send(&self, m: Message) -> Result<()> {
        if self.status.borrow().state != ConnState::Connected {
            bail!("server '{}' is not connected", self.id);
        }
        self.cmd_tx
            .send(m)
            .await
            .map_err(|_| anyhow::anyhow!("connection task of '{}' has stopped", self.id))
    }

    /// Wait until `pred(status)` holds or `timeout` passes; returns the status at that point.
    pub async fn wait_status(
        &self,
        timeout: Duration,
        pred: impl Fn(&ServerStatus) -> bool,
    ) -> ServerStatus {
        let mut rx = self.status.clone();
        let _ = tokio::time::timeout(timeout, async {
            while !pred(&rx.borrow_and_update()) {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
        rx.borrow().clone()
    }

    /// Wait until the connection has settled: connected with no channel `Pending`, or
    /// disconnected (then there is nothing to wait for; callers report the error). `timeout` caps it.
    pub async fn wait_settled(&self, timeout: Duration) -> ServerStatus {
        self.wait_status(timeout, |s| {
            s.state == ConnState::Disconnected
                || (s.state == ConnState::Connected
                    && s.channels.iter().all(|c| c.state != ChanState::Pending))
        })
        .await
    }
}

/// Start the connection task for `server`.
pub fn spawn(server: Server, accounts: Arc<Mutex<AccountStore>>) -> ServerHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    let (events, _) = broadcast::channel(2048);
    let (status_tx, status_rx) = watch::channel(ServerStatus::new(
        &server.id,
        server.channels.iter().map(|c| c.name.clone()),
    ));
    let id = server.id.clone();
    let log = crate::irclog::IrcLog::new(&server.id);
    let members: Arc<Mutex<crate::members::Members>> = Arc::default();
    let task = tokio::spawn(run(
        server,
        accounts,
        cmd_rx,
        events.clone(),
        status_tx,
        Arc::clone(&log),
        Arc::clone(&members),
    ));
    ServerHandle {
        id,
        cmd_tx,
        events,
        status: status_rx,
        log,
        members,
        search_lock: Arc::default(),
        last_search: Arc::default(),
        bot_locks: Arc::default(),
        _guard: Arc::new(AbortOnDrop(task.abort_handle())),
    }
}

/// All configured servers, each with its persistent connection.
#[derive(Clone)]
pub struct Hub {
    handles: Arc<Vec<ServerHandle>>,
}

impl Hub {
    /// Must be called inside a tokio runtime (spawns one task per server).
    pub fn start(servers: &[Server], accounts: &Arc<Mutex<AccountStore>>) -> Self {
        let handles = servers
            .iter()
            .map(|s| spawn(s.clone(), Arc::clone(accounts)))
            .collect();
        Self {
            handles: Arc::new(handles),
        }
    }

    pub fn get(&self, id: &str) -> Option<&ServerHandle> {
        self.handles.iter().find(|h| h.id == id)
    }

    /// QUIT on every server in parallel, then stop all connection tasks.
    pub async fn shutdown(&self, reason: &str, wait: Duration) {
        futures_util::future::join_all(self.handles.iter().map(|h| h.quit(reason, wait))).await;
    }

    pub fn handles(&self) -> &[ServerHandle] {
        &self.handles
    }

    pub fn statuses(&self) -> Vec<ServerStatus> {
        self.handles.iter().map(ServerHandle::status).collect()
    }
}

/// What the connection task records about its server for the UI: raw traffic and channel members.
struct Tap {
    log: Arc<crate::irclog::IrcLog>,
    members: Arc<Mutex<crate::members::Members>>,
}

/// A connection that lasted this long counts as healthy: the reconnect delay starts over.
const STABLE_AFTER: Duration = Duration::from_secs(30);

async fn run(
    server: Server,
    accounts: Arc<Mutex<AccountStore>>,
    mut cmd_rx: mpsc::Receiver<Message>,
    events: broadcast::Sender<Message>,
    status: watch::Sender<ServerStatus>,
    log: Arc<crate::irclog::IrcLog>,
    members: Arc<Mutex<crate::members::Members>>,
) {
    let spec = server.to_spec();
    let tap = Tap {
        log: Arc::clone(&log),
        members,
    };
    let mut backoff = Backoff::new(spec.backoff_base, spec.backoff_max);
    loop {
        status.send_modify(|s| s.begin_connect());
        let started = std::time::Instant::now();
        let r = session(
            &server,
            &spec,
            &accounts,
            &mut cmd_rx,
            &events,
            &status,
            &tap,
        )
        .await;
        // only a connection that stayed up resets the backoff: a server that drops us right after
        // login (and a client that reconnects every second) would be flood-throttled
        if started.elapsed() >= STABLE_AFTER {
            backoff.reset();
        }
        let why = match r {
            Ok(()) => "connection closed by server".to_string(),
            Err(e) => format!("{e:#}"),
        };
        tracing::warn!(server = %server.id, "disconnected: {why}");
        status.send_modify(|s| s.set_disconnected(why.clone()));
        let delay = backoff.next_delay();
        log.info(&format!(
            "disconnected: {why}; reconnecting in {} s",
            delay.as_secs()
        ));
        tokio::time::sleep(delay).await;
    }
}

async fn session(
    server: &Server,
    spec: &ServerSpec,
    accounts: &Mutex<AccountStore>,
    cmd_rx: &mut mpsc::Receiver<Message>,
    events: &broadcast::Sender<Message>,
    status: &watch::Sender<ServerStatus>,
    tap: &Tap,
) -> Result<()> {
    let (log, members) = (&tap.log, &tap.members);
    members.lock().unwrap().clear();
    let ep = Endpoint {
        addr: spec.addr.clone(),
        host: spec.host.clone(),
        tls: spec.tls.clone(),
    };
    let mut c = Client::connect_logged(&ep, &spec.nicks, Some(Arc::clone(log))).await?;
    authenticate(&mut c, &server.id, &server.auth, accounts).await?;
    while cmd_rx.try_recv().is_ok() {} // drop commands queued for the previous connection
    let me = c.nick.clone();
    status.send_modify(|s| s.set_connected(&me));
    for line in &spec.perform {
        c.send_raw(line).await?;
    }
    if !spec.perform.is_empty() || !spec.join_delay.is_zero() {
        // keep answering PINGs while we wait for vhost/cloak to become active
        let until = tokio::time::Instant::now() + spec.join_delay.max(Duration::from_millis(300));
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => break,
                m = c.next_message() => {
                    let Some(m) = m? else { return Ok(()) };
                    status.send_if_modified(|s| s.apply(&me, &m));
                    members.lock().unwrap().apply(&me, &m);
                    let _ = events.send(m);
                }
            }
        }
    }
    for (ch, key) in &spec.channels {
        c.join_with_key(ch, key.as_deref()).await?;
    }
    let mut retry = tokio::time::interval(spec.join_retry.unwrap_or(Duration::from_secs(3600)));
    retry.tick().await; // first tick fires immediately
    loop {
        tokio::select! {
            _ = retry.tick(), if spec.join_retry.is_some() => {
                let failed = status.borrow().failed_channels();
                for (ch, key) in spec.channels.iter().filter(|(n, _)| failed.iter().any(|f| f.eq_ignore_ascii_case(n))) {
                    tracing::info!(server = %server.id, channel = %ch, "retrying join");
                    c.join_with_key(ch, key.as_deref()).await?;
                }
            }
            m = c.next_message() => {
                let Some(m) = m? else { return Ok(()) };
                status.send_if_modified(|s| s.apply(&me, &m));
                    members.lock().unwrap().apply(&me, &m);
                let _ = events.send(m); // no subscribers is fine
            }
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { return Ok(()) };
                c.send(&cmd).await?;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::Config;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    pub(crate) fn server_json(port: u16, nick: &str, channels: &[&str]) -> Server {
        let chans: Vec<String> = channels
            .iter()
            .map(|c| format!(r##"{{"name":"{c}","search":{{"command":"!s {{query}}","reply":"channel"}},"result_pattern":"xdcc send #(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}}"##))
            .collect();
        let json = format!(
            r#"{{"download_dir":"d","servers":[{{"id":"t","host":"127.0.0.1","port":{port},"nick":"{nick}","channels":[{}]}}]}}"#,
            chans.join(",")
        );
        Config::parse(&json).unwrap().servers.remove(0)
    }

    pub(crate) fn no_accounts() -> Arc<Mutex<AccountStore>> {
        Arc::new(Mutex::new(
            AccountStore::open("/nonexistent/accounts.json").unwrap(),
        ))
    }

    /// Fake server: welcome, accept JOIN #a, then drop the first connection; the second one is
    /// kept open. The status must go Connected/Joined -> Disconnected -> Connected/Joined.
    /// A server that drops us right after login must not see a reconnect every second (flood
    /// throttling, "Connection reset by peer"): the delay keeps growing until a connection is stable.
    #[tokio::test]
    async fn reconnect_delay_keeps_growing_while_connections_do_not_last() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                tx.send(std::time::Instant::now()).unwrap();
                let (r, mut w) = s.into_split();
                let mut r = BufReader::new(r).lines();
                while let Ok(Some(line)) = r.next_line().await {
                    if line.starts_with("NICK") {
                        w.write_all(b":s 001 n :hi\r\n").await.unwrap();
                        break; // welcome, then hang up
                    }
                }
            }
        });
        let _h = spawn(server_json(port, "n", &["#a"]), no_accounts());
        let mut t = vec![];
        while t.len() < 3 {
            t.push(
                tokio::time::timeout(Duration::from_secs(20), rx.recv())
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }
        let (g1, g2) = (t[1] - t[0], t[2] - t[1]);
        assert!(
            g1 >= Duration::from_millis(1800),
            "first retry waits the base delay: {g1:?}"
        );
        assert!(
            g2 >= g1 + Duration::from_millis(1500),
            "second retry waits longer (no reset after a short session): {g1:?} then {g2:?}"
        );
    }

    /// Shutdown: the server sees QUIT, and the connection is NOT re-established afterwards.
    #[tokio::test]
    async fn quit_says_goodbye_and_does_not_reconnect() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let accepts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let a2 = Arc::clone(&accepts);
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                a2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let (r, mut w) = s.into_split();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut r = BufReader::new(r).lines();
                    while let Ok(Some(line)) = r.next_line().await {
                        if line.starts_with("NICK") {
                            w.write_all(b":s 001 n :hi\r\n").await.unwrap();
                        } else if line.starts_with("QUIT") {
                            let _ = tx.send(line);
                            return; // closes the connection like a real server
                        }
                    }
                });
            }
        });
        let h = spawn(server_json(port, "n", &["#a"]), no_accounts());
        let mut st = h.watch_status();
        tokio::time::timeout(
            Duration::from_secs(5),
            st.wait_for(|s| s.state == ConnState::Connected),
        )
        .await
        .unwrap()
        .unwrap();
        let t = std::time::Instant::now();
        h.quit("bye now", Duration::from_secs(2)).await;
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "quit returns as soon as the server closed: {:?}",
            t.elapsed()
        );
        let line = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line, "QUIT :bye now");
        // well past the first reconnect delay: no second connection
        tokio::time::sleep(Duration::from_millis(3500)).await;
        assert_eq!(
            accepts.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "no reconnect after QUIT"
        );
    }

    #[tokio::test]
    async fn quit_on_a_connection_that_is_down_just_stops_it() {
        // nothing listens: the task keeps trying to connect
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let h = spawn(server_json(port, "n", &["#a"]), no_accounts());
        tokio::time::sleep(Duration::from_millis(200)).await;
        let t = std::time::Instant::now();
        h.quit("bye", Duration::from_secs(2)).await;
        assert!(t.elapsed() < Duration::from_millis(500));
    }

    #[tokio::test]
    async fn reconnects_rejoins_and_reports_status() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            for round in 0..2 {
                let (s, _) = l.accept().await.unwrap();
                let (r, mut w) = s.into_split();
                let mut r = BufReader::new(r).lines();
                while let Some(line) = r.next_line().await.unwrap() {
                    if line.starts_with("NICK") {
                        w.write_all(b":s 001 n :hi\r\n").await.unwrap();
                    } else if line == "JOIN #a" {
                        w.write_all(b":n!u@h JOIN #a\r\n").await.unwrap();
                        if round == 0 {
                            break; // drop connection
                        }
                    }
                }
                if round == 1 {
                    std::future::pending::<()>().await;
                }
            }
        });
        let h = spawn(server_json(port, "n", &["#a"]), no_accounts());
        let mut rx = h.watch_status();
        let mut saw_disconnect = false;
        let ok = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                {
                    let s = rx.borrow_and_update();
                    if s.state == ConnState::Disconnected {
                        saw_disconnect = true;
                        assert!(s.error.is_some());
                    }
                    if saw_disconnect
                        && s.state == ConnState::Connected
                        && s.channels[0].state == ChanState::Joined
                    {
                        assert_eq!(s.reconnects, 1);
                        return;
                    }
                }
                rx.changed().await.unwrap();
            }
        })
        .await;
        assert!(ok.is_ok(), "no reconnect: {:?}", h.status());
    }

    #[tokio::test]
    async fn send_fails_fast_when_not_connected() {
        // nothing listens on this port
        let h = spawn(server_json(1, "n", &["#a"]), no_accounts());
        let e = h
            .send(Message::new("PRIVMSG", &["#a", "x"]))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("not connected"));
    }

    #[tokio::test]
    async fn wait_settled_returns_fast_when_server_is_down() {
        let h = spawn(server_json(1, "n", &["#a"]), no_accounts());
        let t = std::time::Instant::now();
        let st = h.wait_settled(Duration::from_secs(10)).await;
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        assert_eq!(st.state, ConnState::Disconnected);
        assert!(st.error.is_some());
        assert!(st.channels.iter().all(|c| c.state == ChanState::Failed));
    }

    fn spawn_ergo() -> std::process::Child {
        // created by testenv/setup.sh
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testenv/.ergo/second");
        std::process::Command::new("./ergo")
            .args(["run", "--conf", "ircd.yaml"])
            .current_dir(dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start ergo: run testenv/setup.sh first")
    }

    /// Own Ergo on :6668. Kill + restart it; status must show Disconnected, then Joined again.
    /// Run with `cargo test -- --ignored --test-threads=1`.
    #[tokio::test]
    #[ignore]
    async fn live_reconnect_after_server_restart() {
        let mut ergo = spawn_ergo();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let h = spawn(server_json(6668, "hubrecon", &["#movies"]), no_accounts());
        let s = h.wait_settled(Duration::from_secs(10)).await;
        assert_eq!(s.channels[0].state, ChanState::Joined, "initial: {s:?}");
        ergo.kill().unwrap();
        ergo.wait().unwrap();
        let mut rx = h.watch_status();
        tokio::time::timeout(Duration::from_secs(10), async {
            while rx.borrow_and_update().state != ConnState::Disconnected {
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("never saw Disconnected");
        let mut ergo2 = spawn_ergo();
        let s = h
            .wait_status(Duration::from_secs(20), |s| {
                s.state == ConnState::Connected && s.channels[0].state == ChanState::Joined
            })
            .await;
        ergo2.kill().unwrap();
        ergo2.wait().unwrap();
        assert_eq!(
            s.channels[0].state,
            ChanState::Joined,
            "after restart: {s:?}"
        );
        assert!(s.reconnects >= 1);
    }

    /// Fake server: logs every line; JOIN #a needs key "sesame" (475 otherwise); JOIN #b is refused
    /// with 477 the first time and accepted afterwards.
    async fn fussy_server() -> (u16, Arc<Mutex<Vec<String>>>) {
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let l2 = Arc::clone(&log);
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut b_tries = 0;
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let (r, mut w) = s.into_split();
                let mut r = BufReader::new(r).lines();
                while let Ok(Some(line)) = r.next_line().await {
                    l2.lock().unwrap().push(line.clone());
                    if line.starts_with("NICK") {
                        w.write_all(b":s 001 me :hi\r\n").await.unwrap();
                    } else if line == "JOIN #a sesame" {
                        w.write_all(b":me!u@h JOIN #a\r\n").await.unwrap();
                    } else if line.starts_with("JOIN #a") {
                        w.write_all(b":s 475 me #a :Cannot join channel (+k)\r\n")
                            .await
                            .unwrap();
                    } else if line == "JOIN #b" {
                        b_tries += 1;
                        if b_tries == 1 {
                            w.write_all(b":s 477 me #b :You need a registered nick\r\n")
                                .await
                                .unwrap();
                        } else {
                            w.write_all(b":me!u@h JOIN #b\r\n").await.unwrap();
                        }
                    }
                }
            }
        });
        (port, log)
    }

    fn fussy_config(port: u16, key: &str, extra: &str) -> Server {
        let ch = |n: &str, k: &str| {
            format!(
                r##"{{"name":"{n}"{k},"search":{{"reply":"channel"}},"result_pattern":"(?P<pack>\\d+) (?P<size>\\S+) (?P<name>.+)"}}"##
            )
        };
        let json = format!(
            r#"{{"download_dir":"d","servers":[{{"id":"t","host":"127.0.0.1","port":{port},"nick":"me",{extra}"channels":[{},{}]}}]}}"#,
            ch("#a", key),
            ch("#b", "")
        );
        Config::parse(&json).unwrap().servers.remove(0)
    }

    async fn wait_status(
        h: &ServerHandle,
        what: &str,
        f: impl Fn(&ServerStatus) -> bool,
    ) -> ServerStatus {
        let rx = h.status.clone();
        for _ in 0..100 {
            let s = rx.borrow().clone();
            if f(&s) {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timeout waiting for {what}: {:?}", rx.borrow());
    }

    #[tokio::test]
    async fn channel_key_perform_lines_and_join_retry() {
        let (port, log) = fussy_server().await;
        let srv = fussy_config(
            port,
            r#","key":"sesame""#,
            r#""perform":["MODE me +x","PRIVMSG HostServ :ON"],"join_delay_ms":100,"join_retry_secs":1,"#,
        );
        let hub = Hub::start(&[srv], &no_accounts());
        let h = hub.get("t").unwrap();
        // #a joins with its key; #b is refused (477) first and joins on the retry
        let st = wait_status(h, "both joined", |s| {
            s.channels.iter().all(|c| c.state == ChanState::Joined)
        })
        .await;
        assert_eq!(st.state, ConnState::Connected);
        let lines = log.lock().unwrap().clone();
        let pos = |needle: &str| {
            lines
                .iter()
                .position(|l| l == needle)
                .unwrap_or_else(|| panic!("{needle} missing in {lines:?}"))
        };
        assert!(
            pos("MODE me +x") < pos("JOIN #a sesame"),
            "perform before join: {lines:?}"
        );
        assert!(pos("PRIVMSG HostServ :ON") < pos("JOIN #b"), "{lines:?}");
        assert_eq!(
            lines.iter().filter(|l| *l == "JOIN #b").count(),
            2,
            "one retry: {lines:?}"
        );
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("JOIN #a")).count(),
            1,
            "no needless re-join"
        );
    }

    #[tokio::test]
    async fn wrong_key_is_reported_and_retried_without_retry_disabled() {
        let (port, log) = fussy_server().await;
        let srv = fussy_config(port, r#","key":"wrong""#, r#""join_retry_secs":0,"#);
        let hub = Hub::start(&[srv], &no_accounts());
        let h = hub.get("t").unwrap();
        let st = wait_status(h, "a failed", |s| s.channels[0].state == ChanState::Failed).await;
        assert!(
            st.channels[0].error.as_deref().unwrap().contains("475"),
            "{st:?}"
        );
        tokio::time::sleep(Duration::from_millis(1300)).await;
        let n = log
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.starts_with("JOIN #a"))
            .count();
        assert_eq!(n, 1, "join_retry_secs=0 means no retry");
    }
}
