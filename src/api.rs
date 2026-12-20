//! axum REST API.

use crate::accounts::AccountStore;
use crate::config::Config;
use crate::dcc::Progress;
use crate::livesearch::{ServerFailure, Timing, search_all, search_all_stream};
use crate::search::SearchResult;
use crate::status::ServerStatus;
use crate::supervisor::Hub;
use crate::transfer::fetch_pack;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, watch};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    /// The bot put us in its queue; waiting for the DCC offer (see `note`).
    Queued,
    /// The file is complete and being checked by the virus scanner.
    Scanning,
    Done,
    Failed,
    Cancelled,
}

/// State of one download, as exposed via REST and SSE.
#[derive(Debug, Clone, Serialize)]
pub struct DownloadInfo {
    pub id: u64,
    pub server: String,
    pub bot: String,
    pub pack: u32,
    pub status: Status,
    pub received: u64,
    pub total: u64,
    pub file: Option<String>,
    /// File name as saved (known once the bot's offer arrived).
    pub name: Option<String>,
    /// The partial file while the transfer runs; never sent to clients.
    #[serde(skip_serializing)]
    pub part: Option<String>,
    pub error: Option<String>,
    /// Last queue message of the bot while `status == queued`.
    pub note: Option<String>,
    /// Why the finished file looks dangerous (executable type, double extension), if it does.
    pub risky: Option<String>,
    /// Virus scan result when scanning is on: `clean` or `not scanned: <why>`.
    pub scan: Option<String>,
    /// The finished file was removed by the cleanup job (older than `download.retention_secs`).
    pub expired: bool,
    /// Browser window (client id) that started the download; never sent to clients.
    #[serde(skip_serializing)]
    pub owner: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchState {
    Running,
    Done,
}

/// A live search job (results arrive over time).
#[derive(Debug, Clone, Serialize)]
pub struct SearchInfo {
    pub id: u64,
    pub query: String,
    pub state: SearchState,
    pub results: Vec<SearchResult>,
    /// Servers that could not be searched (not connected, no channel joined, ...).
    pub errors: Vec<ServerFailure>,
    /// More results arrived than `search.max_results`; the extra ones were dropped.
    pub truncated: bool,
    #[serde(skip_serializing)]
    pub owner: String,
}

/// SSE payload `search`: what changed in one search job.
#[derive(Debug, Clone, Serialize)]
pub struct SearchEvent {
    pub id: u64,
    pub query: String,
    pub state: SearchState,
    pub added: Vec<SearchResult>,
    pub errors: Vec<ServerFailure>,
    pub truncated: bool,
    #[serde(skip_serializing)]
    pub owner: String,
}

/// Finished searches kept in memory (oldest finished ones are dropped first).
const KEEP_SEARCHES: usize = 100;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub search_window: Duration,
    pub offer_wait: Duration,
    dcc: crate::dcc::DccOpts,
    max_parallel: usize,
    downloads: Arc<Mutex<BTreeMap<u64, DownloadInfo>>>,
    next_id: Arc<AtomicU64>,
    aborts: Arc<Mutex<BTreeMap<u64, tokio::task::AbortHandle>>>,
    pub events: broadcast::Sender<DownloadInfo>,
    searches: Arc<Mutex<BTreeMap<u64, SearchInfo>>>,
    next_search_id: Arc<AtomicU64>,
    search_events: broadcast::Sender<SearchEvent>,
    pub hub: Hub,
    status_events: broadcast::Sender<ServerStatus>,
    /// `true` once the app is shutting down: event streams end so that open connections can close.
    stopping: Arc<tokio::sync::watch::Sender<bool>>,
}

/// Identifies one browser window (random id kept in its sessionStorage). This separates what each
/// window sees; it is NOT authentication. Sent as header `x-client-id`, or as `?client=` where
/// headers are impossible (EventSource, plain download links).
#[derive(Deserialize, Default)]
struct ClientQuery {
    client: Option<String>,
}

fn valid_client_id(s: &str) -> bool {
    (8..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn client_id(headers: &HeaderMap, q: &ClientQuery) -> Result<String, (StatusCode, &'static str)> {
    let v = headers
        .get("x-client-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| q.client.clone());
    match v {
        Some(v) if valid_client_id(&v) => Ok(v),
        _ => Err((StatusCode::BAD_REQUEST, "missing or invalid client id")),
    }
}

impl AppState {
    /// Is download `id` owned by `owner`? `None` = unknown id.
    fn owned_by(&self, id: u64, owner: &str) -> Option<bool> {
        self.downloads
            .lock()
            .unwrap()
            .get(&id)
            .map(|d| d.owner == owner)
    }
}

/// `accounts.json` path: `XDCC_HUB_ACCOUNTS` or `./accounts.json`. A broken file makes startup
/// fail loudly instead of being overwritten (it may hold the only copy of a password).
fn open_accounts() -> AccountStore {
    let path = std::env::var("XDCC_HUB_ACCOUNTS").unwrap_or_else(|_| "accounts.json".into());
    AccountStore::open(&path).unwrap_or_else(|e| {
        panic!("cannot read {path}: {e:#} (fix or remove the file)");
    })
}

impl AppState {
    pub fn new(cfg: Config) -> Self {
        let mut cfg = cfg;
        let mut store = open_accounts();
        cfg.resolve_nicks(&mut store)
            .unwrap_or_else(|e| panic!("cannot save the generated nicks: {e:#}"));
        let accounts = Arc::new(Mutex::new(store));
        let hub = Hub::start(&cfg.servers, &accounts);
        let status_events = broadcast::channel(256).0;
        let offer_wait = Duration::from_millis(cfg.download.offer_wait_ms);
        let dcc = cfg
            .download
            .dcc_opts()
            .expect("validated by Config::validate");
        let max_parallel = cfg.download.max_parallel_downloads;
        for h in hub.handles() {
            // forward every status change of this server to the SSE stream
            let mut rx = h.watch_status();
            let tx = status_events.clone();
            tokio::spawn(async move {
                while rx.changed().await.is_ok() {
                    let s = rx.borrow_and_update().clone();
                    let _ = tx.send(s);
                }
            });
        }
        Self {
            cfg: Arc::new(cfg),
            search_window: Duration::from_secs(4),
            offer_wait,
            dcc,
            max_parallel,
            downloads: Arc::default(),
            next_id: Arc::new(AtomicU64::new(1)),
            aborts: Arc::default(),
            stopping: Arc::new(tokio::sync::watch::channel(false).0),
            events: broadcast::channel(256).0,
            searches: Arc::default(),
            next_search_id: Arc::new(AtomicU64::new(1)),
            search_events: broadcast::channel(512).0,
            hub,
            status_events,
        }
    }

    /// Add a result to a search (no duplicates, capped at `search.max_results`).
    /// Returns `(added, newly_truncated)`.
    fn add_search_result(&self, id: u64, r: &SearchResult) -> (bool, bool) {
        let mut map = self.searches.lock().unwrap();
        let Some(j) = map.get_mut(&id) else {
            return (false, false);
        };
        // the same bot+pack may arrive from two channels: keep one
        if j.results
            .iter()
            .any(|x| x.server == r.server && x.bot == r.bot && x.pack == r.pack)
        {
            return (false, false);
        }
        if j.results.len() >= self.cfg.search.max_results {
            let first = !j.truncated;
            j.truncated = true;
            return (false, first);
        }
        j.results.push(r.clone());
        (true, false)
    }

    fn emit_search(&self, id: u64, added: Vec<SearchResult>) {
        let map = self.searches.lock().unwrap();
        if let Some(j) = map.get(&id) {
            let _ = self.search_events.send(SearchEvent {
                id,
                query: j.query.clone(),
                state: j.state,
                added,
                errors: j.errors.clone(),
                truncated: j.truncated,
                owner: j.owner.clone(),
            });
        }
    }

    /// Start a live search. `Err(max)` = queue full (refused immediately, nothing is queued).
    fn start_search(&self, owner: String, query: String) -> Result<SearchInfo, usize> {
        let max = self.cfg.search.max_queued;
        let info = {
            let mut map = self.searches.lock().unwrap();
            let active = map
                .values()
                .filter(|j| j.state == SearchState::Running)
                .count();
            if active >= max {
                return Err(max);
            }
            let id = self.next_search_id.fetch_add(1, Ordering::SeqCst);
            let info = SearchInfo {
                id,
                query: query.clone(),
                state: SearchState::Running,
                results: vec![],
                errors: vec![],
                truncated: false,
                owner,
            };
            map.insert(id, info.clone());
            // drop the oldest finished searches beyond the cap
            while map.len() > KEEP_SEARCHES {
                let Some(old) = map
                    .iter()
                    .find(|(_, j)| j.state == SearchState::Done)
                    .map(|(k, _)| *k)
                else {
                    break;
                };
                map.remove(&old);
            }
            info
        };
        self.emit_search(info.id, vec![]);

        let st = self.clone();
        let id = info.id;
        tokio::spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let (ftx, mut frx) = tokio::sync::mpsc::unbounded_channel();
            let (hub, servers) = (st.hub.clone(), st.cfg.servers.clone());
            let timing = Timing::from(&st.cfg.search);
            tokio::spawn(async move {
                search_all_stream(&hub, &servers, &query, timing, &tx, &ftx).await;
                // tx/ftx are dropped here, which ends the loop below
            });
            let (mut results_open, mut fails_open) = (true, true);
            while results_open || fails_open {
                tokio::select! {
                    r = rx.recv(), if results_open => match r {
                        Some(r) => {
                            match st.add_search_result(id, &r) {
                                (true, _) => st.emit_search(id, vec![r]),
                                (false, true) => st.emit_search(id, vec![]), // carries `truncated`
                                (false, false) => {}
                            }
                        }
                        None => results_open = false,
                    },
                    f = frx.recv(), if fails_open => match f {
                        Some(f) => {
                            if let Some(j) = st.searches.lock().unwrap().get_mut(&id) {
                                j.errors.push(f);
                            }
                            st.emit_search(id, vec![]);
                        }
                        None => fails_open = false,
                    },
                }
            }
            if let Some(j) = st.searches.lock().unwrap().get_mut(&id) {
                j.state = SearchState::Done;
            }
            st.emit_search(id, vec![]);
        });
        Ok(info)
    }

    /// Downloads that are running or waiting in a bot queue.
    fn active_downloads(&self) -> usize {
        self.downloads
            .lock()
            .unwrap()
            .values()
            .filter(|d| {
                matches!(
                    d.status,
                    Status::Running | Status::Queued | Status::Scanning
                )
            })
            .count()
    }

    /// Start the background job that deletes old files (see `download.retention_secs`).
    /// Must be called inside a tokio runtime.
    /// First step of a shutdown: end the live event streams (they would keep the HTTP server from
    /// finishing) and make aborted transfers keep their partial files for the next start.
    pub fn begin_shutdown(&self) {
        self.dcc
            .limits
            .keep_parts
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.stopping.send_replace(true);
    }

    /// Second step, after the HTTP server is done: stop running downloads (their `.part` files stay,
    /// a later start resumes them), say QUIT to every IRC server and stop the connections.
    pub async fn finish_shutdown(&self) {
        self.begin_shutdown();
        let running: Vec<_> = std::mem::take(&mut *self.aborts.lock().unwrap())
            .into_values()
            .collect();
        if !running.is_empty() {
            tracing::info!(
                "stopping {} running download(s); partial files are kept for resume",
                running.len()
            );
        }
        for h in running {
            h.abort();
        }
        self.hub
            .shutdown("xdcc-hub shutting down", Duration::from_secs(2))
            .await;
    }

    pub fn spawn_cleanup(&self) {
        let secs = self.cfg.download.retention_secs;
        if secs == 0 {
            tracing::info!("cleanup disabled (download.retention_secs = 0)");
            return;
        }
        tracing::info!(dir = %self.cfg.download_dir, "cleanup: deleting files older than {secs} s");
        let st = self.clone();
        let every = Duration::from_secs((secs / 4).clamp(1, 60));
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                st.cleanup_once(Duration::from_secs(secs));
            }
        });
    }

    /// One cleanup pass; returns the removed files.
    pub fn cleanup_once(&self, max_age: Duration) -> Vec<std::path::PathBuf> {
        let busy = self
            .downloads
            .lock()
            .unwrap()
            .values()
            .any(|d| matches!(d.status, Status::Running | Status::Queued));
        let dir = std::path::PathBuf::from(&self.cfg.download_dir);
        let removed = crate::cleanup::sweep(&dir, max_age, std::time::SystemTime::now(), busy);
        for p in &removed {
            tracing::info!(file = %p.display(), "cleanup: removed");
            let shown = p.display().to_string();
            let ids: Vec<u64> = self
                .downloads
                .lock()
                .unwrap()
                .values()
                .filter(|d| d.file.as_deref() == Some(shown.as_str()))
                .map(|d| d.id)
                .collect();
            for id in ids {
                self.update(id, |d| {
                    d.file = None;
                    d.expired = true;
                });
            }
        }
        removed
    }

    /// Mutate a download entry and broadcast the new state.
    fn update(&self, id: u64, f: impl FnOnce(&mut DownloadInfo)) {
        let mut map = self.downloads.lock().unwrap();
        if let Some(d) = map.get_mut(&id) {
            f(d);
            let _ = self.events.send(d.clone());
        }
    }

    fn start_download(
        &self,
        server: &str,
        bot: String,
        pack: u32,
        owner: String,
    ) -> Option<DownloadInfo> {
        let handle = self.hub.get(server)?.clone();
        let srv_id = server.to_string();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let info = DownloadInfo {
            id,
            server: srv_id,
            bot: bot.clone(),
            pack,
            status: Status::Running,
            received: 0,
            total: 0,
            file: None,
            name: None,
            part: None,
            error: None,
            note: None,
            risky: None,
            scan: None,
            expired: false,
            owner,
        };
        self.downloads.lock().unwrap().insert(id, info.clone());
        let _ = self.events.send(info.clone());

        let st = self.clone();
        tokio::spawn(async move {
            let (tx, mut rx) = watch::channel(Progress::default());
            let dir = std::path::PathBuf::from(&st.cfg.download_dir);
            let offer_wait = st.offer_wait;
            let dcc = st.dcc.clone();
            let (ntx, mut nrx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let fetch = tokio::spawn(async move {
                fetch_pack(&handle, &bot, pack, &dir, offer_wait, &tx, &ntx, &dcc).await
            });
            // queue messages of the bot ("position 3 of 7") -> status "queued" + note
            let st_notes = st.clone();
            tokio::spawn(async move {
                while let Some(n) = nrx.recv().await {
                    st_notes.update(id, |d| {
                        if matches!(d.status, Status::Running | Status::Queued) {
                            d.status = Status::Queued;
                            d.note = Some(n);
                        }
                    });
                }
            });
            st.aborts.lock().unwrap().insert(id, fetch.abort_handle());
            while rx.changed().await.is_ok() {
                let p = rx.borrow_and_update().clone();
                st.update(id, |d| {
                    d.received = p.received;
                    d.total = p.total;
                    if let Some(part) = &p.part {
                        d.part = Some(part.display().to_string());
                        d.name = part
                            .file_name()
                            .map(|n| n.to_string_lossy().trim_end_matches(".part").to_string());
                    }
                    if d.status == Status::Queued {
                        d.status = Status::Running; // the offer arrived, data flows
                        d.note = None;
                    }
                });
            }
            let res = fetch.await;
            st.aborts.lock().unwrap().remove(&id);
            // optional virus scan of the finished file (the download is "scanning" meanwhile)
            let mut scan_note = None;
            let mut rejected = None;
            let scan_cfg = &st.cfg.download.scan;
            if scan_cfg.enabled
                && let Ok(Ok(path)) = &res
            {
                let mut proceed = false;
                st.update(id, |d| {
                    if matches!(d.status, Status::Running | Status::Queued) {
                        d.status = Status::Scanning;
                        d.note = None;
                        proceed = true;
                    }
                });
                if proceed {
                    match crate::scan::process(
                        scan_cfg,
                        std::path::Path::new(&st.cfg.download_dir),
                        path,
                    )
                    .await
                    {
                        crate::scan::Outcome::Keep(t) => scan_note = Some(t),
                        crate::scan::Outcome::Rejected(why) => rejected = Some(why),
                    }
                }
            }
            st.update(id, |d| {
                if !matches!(
                    d.status,
                    Status::Running | Status::Queued | Status::Scanning
                ) {
                    return; // e.g. already cancelled
                }
                if let Some(why) = rejected {
                    d.status = Status::Failed;
                    d.error = Some(why);
                    d.file = None;
                    return;
                }
                match res {
                    Ok(Ok(path)) => {
                        d.risky = path
                            .file_name()
                            .and_then(|n| crate::risk::risk(&n.to_string_lossy()));
                        d.scan = scan_note;
                        d.status = Status::Done;
                        d.file = Some(path.display().to_string());
                        d.part = None;
                        d.name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                        if d.total > 0 {
                            d.received = d.total;
                        }
                    }
                    Ok(Err(e)) => {
                        d.status = Status::Failed;
                        d.error = Some(format!("{e:#}"));
                    }
                    Err(e) if e.is_cancelled() => d.status = Status::Cancelled,
                    Err(e) => {
                        d.status = Status::Failed;
                        d.error = Some(format!("task failed: {e}"));
                    }
                }
            });
        });
        Some(info)
    }

    /// Cancel a running download. `Err(true)` = unknown id, `Err(false)` = not running.
    fn cancel(&self, id: u64) -> Result<DownloadInfo, bool> {
        {
            let map = self.downloads.lock().unwrap();
            match map.get(&id) {
                None => return Err(true),
                Some(d) if !matches!(d.status, Status::Running | Status::Queued) => {
                    return Err(false);
                }
                Some(_) => {}
            }
        }
        if let Some(h) = self.aborts.lock().unwrap().remove(&id) {
            h.abort();
        }
        self.update(id, |d| d.status = Status::Cancelled);
        Ok(self.downloads.lock().unwrap().get(&id).cloned().unwrap())
    }
}

/// Browser hardening for every response (S6): no MIME sniffing, no referrer, no framing, and a
/// content security policy that only allows the app's own scripts, styles and connections.
/// Wrap the finished router (including the UI fallback) so that no response misses them.
pub fn harden(app: Router) -> Router {
    app.layer(axum::middleware::map_response(security_headers))
        .layer(axum::middleware::from_fn(log_failures))
}

/// Log requests that end in an error (4xx except the usual 401 challenge, and 5xx) with method, path,
/// status and Host header, so "it does not work from my other computer" is visible in the log.
/// Query strings and credentials are never logged.
async fn log_failures(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let host = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("-")
        .to_string();
    let res = next.run(req).await;
    let s = res.status();
    if s.is_server_error() {
        tracing::error!(%method, %path, %host, status = s.as_u16(), "request failed");
    } else if s.is_client_error() && s != StatusCode::UNAUTHORIZED && s != StatusCode::NOT_FOUND {
        tracing::warn!(%method, %path, %host, status = s.as_u16(), "request refused");
    }
    res
}

async fn security_headers(mut res: axum::response::Response) -> axum::response::Response {
    if res.status().is_server_error() {
        tracing::error!(status = res.status().as_u16(), "server error response");
    }
    use axum::http::HeaderValue;
    const CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; \
        img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; \
        form-action 'self'; frame-ancestors 'none'";
    let h = res.headers_mut();
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("content-security-policy", HeaderValue::from_static(CSP));
    res
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/search", get(search))
        .route("/api/searches", post(create_search))
        .route("/api/searches/{id}", get(get_search))
        .route("/api/downloads", get(list_downloads).post(create_download))
        .route("/api/downloads/{id}", get(get_download))
        .route("/api/downloads/{id}/file", get(download_file))
        .route("/api/downloads/{id}/stream", get(download_stream))
        .route("/api/downloads/{id}/cancel", post(cancel_download))
        .route("/api/status", get(list_status))
        .route("/api/servers/{id}/log", get(server_log))
        .route("/api/servers/{id}/users", get(server_users))
        .route("/api/events", get(events))
        .with_state(state)
}

async fn list_status(State(st): State<AppState>) -> Json<Vec<ServerStatus>> {
    Json(st.hub.statuses())
}

#[derive(Deserialize)]
struct LogParams {
    after: Option<u64>,
}

#[derive(Serialize)]
struct LogReply {
    /// Lines kept per kind (control / channel chatter).
    capacity: usize,
    lines: Vec<crate::irclog::LogLine>,
}

/// The last IRC lines of one server (both directions, passwords masked). `?after=<seq>` returns
/// only newer lines, so the UI can follow along cheaply.
async fn server_log(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(p): Query<LogParams>,
) -> Result<Json<LogReply>, StatusCode> {
    let h = st.hub.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(LogReply {
        capacity: crate::irclog::CAP,
        lines: h.log().since(p.after.unwrap_or(0)),
    }))
}

#[derive(Deserialize)]
struct UsersParams {
    channel: String,
}

#[derive(Serialize)]
struct UsersReply {
    channel: String,
    /// We are in the channel (otherwise the list is empty).
    joined: bool,
    users: Vec<crate::members::Member>,
}

/// Nicks in one channel of a server (for the manual download form: pick the bot).
async fn server_users(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(p): Query<UsersParams>,
) -> Result<Json<UsersReply>, StatusCode> {
    let h = st.hub.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let (joined, users) = h.channel_members(&p.channel);
    Ok(Json(UsersReply {
        channel: p.channel,
        joined,
        users,
    }))
}

async fn health() -> &'static str {
    "ok"
}

#[derive(Deserialize)]
struct SearchParams {
    q: Option<String>,
}

#[derive(Serialize)]
struct SearchResponse {
    query: String,
    results: Vec<SearchResult>,
}

async fn search(
    State(st): State<AppState>,
    Query(p): Query<SearchParams>,
) -> Result<Json<SearchResponse>, (StatusCode, &'static str)> {
    let q = p.q.map(|s| s.trim().to_string()).unwrap_or_default();
    if q.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "missing query parameter q"));
    }
    if q.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "invalid query"));
    }
    let results = search_all(&st.hub, &st.cfg.servers, &q, st.search_window).await;
    Ok(Json(SearchResponse { query: q, results }))
}

#[derive(Deserialize)]
struct NewSearch {
    q: String,
}

async fn create_search(
    State(st): State<AppState>,
    Query(cq): Query<ClientQuery>,
    headers: HeaderMap,
    Json(req): Json<NewSearch>,
) -> Result<(StatusCode, Json<SearchInfo>), (StatusCode, String)> {
    let owner = client_id(&headers, &cq).map_err(|(c, m)| (c, m.to_string()))?;
    let q = req.q.trim().to_string();
    if q.is_empty() || q.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, "invalid query".into()));
    }
    st.start_search(owner, q)
        .map(|i| (StatusCode::ACCEPTED, Json(i)))
        .map_err(|max| {
            (
                StatusCode::TOO_MANY_REQUESTS,
                format!("search queue full ({max} searches running or waiting), try again later"),
            )
        })
}

async fn get_search(
    State(st): State<AppState>,
    Path(id): Path<u64>,
    Query(cq): Query<ClientQuery>,
    headers: HeaderMap,
) -> Result<Json<SearchInfo>, (StatusCode, &'static str)> {
    let owner = client_id(&headers, &cq)?;
    st.searches
        .lock()
        .unwrap()
        .get(&id)
        .filter(|j| j.owner == owner)
        .cloned()
        .map(Json)
        .ok_or((StatusCode::NOT_FOUND, "unknown search"))
}

fn search_event(e: &SearchEvent) -> Result<Event, Infallible> {
    Ok(Event::default()
        .event("search")
        .json_data(e)
        .unwrap_or_else(|_| Event::default().comment("serialize error")))
}

fn status_event(s: &ServerStatus) -> Result<Event, Infallible> {
    Ok(Event::default()
        .event("status")
        .json_data(s)
        .unwrap_or_else(|_| Event::default().comment("serialize error")))
}

fn to_event(d: &DownloadInfo) -> Result<Event, Infallible> {
    Ok(Event::default()
        .event("download")
        .json_data(d)
        .unwrap_or_else(|_| Event::default().comment("serialize error")))
}

/// Server-sent events: one `download` event per download change (JSON `DownloadInfo`) and one
/// `status` event per connection/channel status change (JSON `ServerStatus`). Starts with a
/// snapshot of both.
async fn events(
    State(st): State<AppState>,
    Query(cq): Query<ClientQuery>,
    headers: HeaderMap,
) -> Result<
    Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>,
    (StatusCode, &'static str),
> {
    let owner = client_id(&headers, &cq)?;
    // Subscribe before taking the snapshot so no update is lost.
    let rx = st.events.subscribe();
    let status_rx = st.status_events.subscribe();
    let search_rx = st.search_events.subscribe();
    let snapshot: Vec<DownloadInfo> = st
        .downloads
        .lock()
        .unwrap()
        .values()
        .filter(|d| d.owner == owner)
        .cloned()
        .collect();
    let statuses = st.hub.statuses();
    // the window's latest searches (so a reload shows the running/finished search again)
    let search_snapshot: Vec<SearchEvent> = {
        let map = st.searches.lock().unwrap();
        let mut mine: Vec<&SearchInfo> = map.values().filter(|j| j.owner == owner).collect();
        let skip = mine.len().saturating_sub(5);
        mine.drain(..skip);
        mine.into_iter()
            .map(|j| SearchEvent {
                id: j.id,
                query: j.query.clone(),
                state: j.state,
                added: j.results.clone(),
                errors: j.errors.clone(),
                truncated: j.truncated,
                owner: j.owner.clone(),
            })
            .collect()
    };
    let first = futures_util::stream::iter(
        statuses
            .iter()
            .map(status_event)
            .chain(snapshot.iter().map(to_event))
            .chain(search_snapshot.iter().map(search_event))
            .collect::<Vec<_>>(),
    );
    let owner_s = owner.clone();
    let search_live = futures_util::stream::unfold(search_rx, move |mut rx| {
        let owner = owner_s.clone();
        async move {
            loop {
                match rx.recv().await {
                    Ok(e) if e.owner != owner => continue, // another window's search
                    Ok(e) => return Some((search_event(&e), rx)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    });
    let status_live = futures_util::stream::unfold(status_rx, move |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(s) => return Some((status_event(&s), rx)),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    let live = futures_util::stream::unfold(rx, move |mut rx| {
        let owner = owner.clone();
        async move {
            loop {
                match rx.recv().await {
                    Ok(d) if d.owner != owner => continue, // another window's download
                    Ok(d) => return Some((to_event(&d), rx)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    });
    let mut stop = st.stopping.subscribe();
    let stream = first
        .chain(futures_util::stream::select(
            futures_util::stream::select(live, status_live),
            search_live,
        ))
        .take_until(async move {
            let _ = stop.wait_for(|s| *s).await;
        });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
struct NewDownload {
    server: String,
    bot: String,
    pack: u32,
}

async fn create_download(
    State(st): State<AppState>,
    Query(cq): Query<ClientQuery>,
    headers: HeaderMap,
    Json(req): Json<NewDownload>,
) -> Result<(StatusCode, Json<DownloadInfo>), (StatusCode, &'static str)> {
    let owner = client_id(&headers, &cq)?;
    if req.bot.trim().is_empty()
        || req
            .bot
            .contains(|c: char| c.is_whitespace() || c.is_control())
    {
        return Err((StatusCode::BAD_REQUEST, "invalid bot nick"));
    }
    if st.active_downloads() >= st.max_parallel {
        return Err((StatusCode::TOO_MANY_REQUESTS, "too many downloads running"));
    }
    st.start_download(&req.server, req.bot, req.pack, owner)
        .map(|d| (StatusCode::ACCEPTED, Json(d)))
        .ok_or((StatusCode::NOT_FOUND, "unknown server"))
}

async fn list_downloads(
    State(st): State<AppState>,
    Query(cq): Query<ClientQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<DownloadInfo>>, (StatusCode, &'static str)> {
    let owner = client_id(&headers, &cq)?;
    Ok(Json(
        st.downloads
            .lock()
            .unwrap()
            .values()
            .filter(|d| d.owner == owner)
            .cloned()
            .collect(),
    ))
}

async fn get_download(
    State(st): State<AppState>,
    Path(id): Path<u64>,
    Query(cq): Query<ClientQuery>,
    headers: HeaderMap,
) -> Result<Json<DownloadInfo>, (StatusCode, &'static str)> {
    let owner = client_id(&headers, &cq)?;
    // other windows' downloads look exactly like unknown ids
    if st.owned_by(id, &owner) != Some(true) {
        return Err((StatusCode::NOT_FOUND, "unknown download"));
    }
    st.downloads
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .map(Json)
        .ok_or((StatusCode::NOT_FOUND, "unknown download"))
}

async fn cancel_download(
    State(st): State<AppState>,
    Path(id): Path<u64>,
    Query(cq): Query<ClientQuery>,
    headers: HeaderMap,
) -> Result<Json<DownloadInfo>, (StatusCode, &'static str)> {
    let owner = client_id(&headers, &cq)?;
    if st.owned_by(id, &owner) != Some(true) {
        return Err((StatusCode::NOT_FOUND, "unknown download"));
    }
    st.cancel(id).map(Json).map_err(|unknown| {
        if unknown {
            (StatusCode::NOT_FOUND, "unknown download")
        } else {
            (StatusCode::CONFLICT, "download not running")
        }
    })
}

async fn download_file(
    State(st): State<AppState>,
    Path(id): Path<u64>,
    Query(cq): Query<ClientQuery>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Ok(owner) = client_id(&headers, &cq) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if st.owned_by(id, &owner) != Some(true) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let file = {
        let map = st.downloads.lock().unwrap();
        match map.get(&id) {
            None => return StatusCode::NOT_FOUND.into_response(),
            Some(d) if d.status != Status::Done => {
                return (StatusCode::CONFLICT, "download not finished").into_response();
            }
            Some(d) => d.file.clone(),
        }
    };
    let Some(file) = file else {
        let expired = st
            .downloads
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|d| d.expired);
        return if expired {
            (StatusCode::GONE, "file removed by cleanup").into_response()
        } else {
            StatusCode::NOT_FOUND.into_response()
        };
    };
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok());
    crate::files::serve_file(std::path::Path::new(&file), range).await
}

/// Play a movie while it is still downloading (or after it finished): `GET .../stream` answers
/// Range requests like `/file`, but inline, with a video content type, and for a running transfer
/// it follows the partial file as it grows. Only video files; not before the virus scan when that is on.
async fn download_stream(
    State(st): State<AppState>,
    Path(id): Path<u64>,
    Query(cq): Query<ClientQuery>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Ok(owner) = client_id(&headers, &cq) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if st.owned_by(id, &owner) != Some(true) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(info) = st.downloads.lock().unwrap().get(&id).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok());
    let name = info.name.clone().or_else(|| {
        info.file.as_ref().and_then(|f| {
            std::path::Path::new(f)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
    });
    let Some(ctype) = name.as_deref().and_then(crate::files::video_mime) else {
        return if name.is_none() {
            (StatusCode::CONFLICT, "the bot has not offered the file yet").into_response()
        } else {
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, "not a video file").into_response()
        };
    };
    match info.status {
        Status::Done => match &info.file {
            Some(f) => {
                crate::files::serve_file_as(std::path::Path::new(f), range, Some(ctype)).await
            }
            None if info.expired => (StatusCode::GONE, "file removed by cleanup").into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        },
        Status::Failed | Status::Cancelled => {
            (StatusCode::GONE, "download stopped").into_response()
        }
        Status::Queued | Status::Scanning => {
            (StatusCode::CONFLICT, "download not started yet").into_response()
        }
        Status::Running => {
            if st.cfg.download.scan.enabled {
                return (
                    StatusCode::CONFLICT,
                    "virus scan is on: playback starts after the scan",
                )
                    .into_response();
            }
            let (Some(part), true) = (info.part.clone(), info.total > 0) else {
                return (StatusCode::CONFLICT, "size not known yet").into_response();
            };
            let me = st.clone();
            let phase = move || match me.downloads.lock().unwrap().get(&id).map(|d| d.status) {
                Some(Status::Running | Status::Queued) => crate::files::Phase::Growing,
                Some(Status::Done | Status::Scanning) => crate::files::Phase::Complete,
                _ => crate::files::Phase::Aborted,
            };
            let r = crate::files::serve_growing(
                std::path::Path::new(&part),
                info.total,
                range,
                ctype,
                phase,
            )
            .await;
            if r.status() == StatusCode::NOT_FOUND {
                // finished (renamed) between the lookup and the open: serve the final file
                let done_file = st
                    .downloads
                    .lock()
                    .unwrap()
                    .get(&id)
                    .and_then(|d| d.file.clone());
                if let Some(f) = done_file {
                    return crate::files::serve_file_as(
                        std::path::Path::new(&f),
                        range,
                        Some(ctype),
                    )
                    .await;
                }
            }
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn file_endpoint() {
        let dir = std::env::temp_dir().join(format!("xh-api-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.bin");
        std::fs::write(&p, b"abcdefghij").unwrap();
        let st = empty_state();
        let mk = |id, status, file: Option<String>| DownloadInfo {
            id,
            server: "s".into(),
            bot: "b".into(),
            pack: 1,
            status,
            received: 0,
            total: 0,
            file,
            name: None,
            part: None,
            error: None,
            note: None,
            risky: None,
            scan: None,
            expired: false,
            owner: "testclient1".into(),
        };
        {
            let mut m = st.downloads.lock().unwrap();
            m.insert(1, mk(1, Status::Done, Some(p.display().to_string())));
            m.insert(2, mk(2, Status::Running, None));
        }
        let (s, b) = get_req(router(st.clone()), "/api/downloads/1/file").await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "abcdefghij"));
        let (s, _) = get_req(router(st.clone()), "/api/downloads/2/file").await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = get_req(router(st.clone()), "/api/downloads/9/file").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let r = router(st)
            .oneshot(
                Request::get("/api/downloads/1/file")
                    .header("x-client-id", "testclient1")
                    .header("range", "bytes=3-5")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        let b = axum::body::to_bytes(r.into_body(), 100).await.unwrap();
        assert_eq!(b.as_ref(), b"def");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn cleanup_removes_old_files_and_marks_downloads_expired() {
        let dir = std::env::temp_dir().join(format!("xh-api-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (old, fresh) = (dir.join("old.bin"), dir.join("fresh.bin"));
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&fresh, b"new").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
        let st = AppState::new(Config {
            bind: None,
            mdns: None,
            web_auth: None,
            download_dir: dir.display().to_string(),
            servers: vec![],
            search: Default::default(),
            download: Default::default(),
        });
        let mk = |id, file: &std::path::Path| DownloadInfo {
            id,
            server: "s".into(),
            bot: "b".into(),
            pack: 1,
            status: Status::Done,
            received: 3,
            total: 3,
            file: Some(file.display().to_string()),
            name: None,
            part: None,
            error: None,
            note: None,
            risky: None,
            scan: None,
            expired: false,
            owner: "testclient1".into(),
        };
        {
            let mut m = st.downloads.lock().unwrap();
            m.insert(1, mk(1, &old));
            m.insert(2, mk(2, &fresh));
        }
        let mut rx = st.events.subscribe();
        let removed = st.cleanup_once(Duration::from_secs(3600));
        assert_eq!(removed, vec![old.clone()]);
        assert!(!old.exists() && fresh.exists());
        {
            let m = st.downloads.lock().unwrap();
            assert!(m[&1].expired && m[&1].file.is_none() && m[&1].status == Status::Done);
            assert!(!m[&2].expired && m[&2].file.is_some());
        }
        // the UI is told via the normal download event
        let ev = rx.try_recv().unwrap();
        assert!(ev.id == 1 && ev.expired);
        // the removed file answers 410 Gone, the fresh one is still served
        let (s, _) = get_req(router(st.clone()), "/api/downloads/1/file").await;
        assert_eq!(s, StatusCode::GONE);
        let (s, b) = get_req(router(st.clone()), "/api/downloads/2/file").await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "new"));
        // the JSON exposes `expired`
        let v = serde_json::to_value(&st.downloads.lock().unwrap()[&1]).unwrap();
        assert_eq!(v["expired"], true);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn cleanup_job_runs_in_the_background_and_can_be_disabled() {
        let dir = std::env::temp_dir().join(format!("xh-api-bg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.bin");
        std::fs::write(&f, b"x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
            .unwrap();
        let mut cfg = Config {
            bind: None,
            mdns: None,
            web_auth: None,
            download_dir: dir.display().to_string(),
            servers: vec![],
            search: Default::default(),
            download: Default::default(),
        };
        cfg.download.retention_secs = 0; // off: nothing happens
        AppState::new(cfg.clone()).spawn_cleanup();
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(f.exists(), "retention_secs = 0 keeps files");
        cfg.download.retention_secs = 10; // file is 60 s old -> gone at the first tick
        AppState::new(cfg).spawn_cleanup();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!f.exists(), "background job removed the old file");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn too_many_active_downloads_are_refused_with_429() {
        let st = AppState::new(Config {
            bind: None,
            mdns: None,
            web_auth: None,
            download_dir: "d".into(),
            servers: vec![],
            search: Default::default(),
            download: crate::config::DownloadSettings {
                max_parallel_downloads: 2,
                ..Default::default()
            },
        });
        let mk = |id, status| DownloadInfo {
            id,
            server: "s".into(),
            bot: "b".into(),
            pack: 1,
            status,
            received: 0,
            total: 0,
            file: None,
            name: None,
            part: None,
            error: None,
            note: None,
            risky: None,
            scan: None,
            expired: false,
            owner: "testclient1".into(),
        };
        let body = r#"{"server":"nope","bot":"Bot","pack":1}"#;
        {
            let mut m = st.downloads.lock().unwrap();
            m.insert(1, mk(1, Status::Running));
            m.insert(2, mk(2, Status::Done)); // finished ones do not count
        }
        // one slot free: passes the limit (and fails later on the unknown server)
        assert_eq!(
            post_json(router(st.clone()), "/api/downloads", body).await,
            StatusCode::NOT_FOUND
        );
        st.downloads
            .lock()
            .unwrap()
            .insert(3, mk(3, Status::Queued)); // queued counts
        assert_eq!(
            post_json(router(st.clone()), "/api/downloads", body).await,
            StatusCode::TOO_MANY_REQUESTS
        );
        // cancelling one frees a slot again
        st.downloads.lock().unwrap().get_mut(&3).unwrap().status = Status::Cancelled;
        assert_eq!(
            post_json(router(st), "/api/downloads", body).await,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn every_response_carries_the_security_headers() {
        let app = harden(router(empty_state()).fallback(|| async { "ui" }));
        for uri in ["/api/health", "/api/downloads/9/file", "/nope"] {
            let r = app
                .clone()
                .oneshot(
                    Request::get(uri)
                        .header("x-client-id", "testclient1")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let h = r.headers();
            assert_eq!(h["x-content-type-options"], "nosniff", "{uri}");
            assert_eq!(h["referrer-policy"], "no-referrer", "{uri}");
            assert_eq!(h["x-frame-options"], "DENY", "{uri}");
            let csp = h["content-security-policy"].to_str().unwrap();
            assert!(
                csp.contains("default-src 'self'") && csp.contains("frame-ancestors 'none'"),
                "{csp}"
            );
        }
    }

    #[tokio::test]
    async fn control_characters_in_queries_and_bot_names_are_refused() {
        let st = empty_state();
        // old GET endpoint: %0D%0A in the query
        let (s, _) = get_req(
            router(st.clone()),
            "/api/search?q=big%0D%0APRIVMSG%20x%20:evil",
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = get_req(router(st.clone()), "/api/search?q=big%00").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        // new POST endpoint
        assert_eq!(
            post_json(
                router(st.clone()),
                "/api/searches",
                r#"{"q":"big\r\nQUIT"}"#
            )
            .await,
            StatusCode::BAD_REQUEST
        );
        // bot nick with NUL / newline
        for bot in ["Bot\\u0000", "Bot\\r\\nQUIT", "Bo t"] {
            let body = format!(r#"{{"server":"s","bot":"{bot}","pack":1}}"#);
            assert_eq!(
                post_json(router(st.clone()), "/api/downloads", &body).await,
                StatusCode::BAD_REQUEST,
                "{bot}"
            );
        }
    }

    pub fn empty_state() -> AppState {
        AppState::new(Config {
            bind: None,
            mdns: None,
            web_auth: None,
            download_dir: "d".into(),
            servers: vec![],
            search: Default::default(),
            download: Default::default(),
        })
    }

    async fn get_req(app: Router, uri: &str) -> (StatusCode, String) {
        let r = app
            .oneshot(
                Request::get(uri)
                    .header("x-client-id", "testclient1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let st = r.status();
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        (st, String::from_utf8_lossy(&b).into_owned())
    }

    async fn post_json(app: Router, uri: &str, body: &str) -> StatusCode {
        app.oneshot(
            Request::post(uri)
                .header("content-type", "application/json")
                .header("x-client-id", "testclient1")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
    }

    #[tokio::test]
    async fn downloads_validation_and_listing() {
        let st = empty_state();
        let u = "/api/downloads";
        let b = r#"{"server":"nope","bot":"B","pack":1}"#;
        assert_eq!(
            post_json(router(st.clone()), u, b).await,
            StatusCode::NOT_FOUND
        );
        let b = r#"{"server":"nope","bot":"a b","pack":1}"#;
        assert_eq!(
            post_json(router(st.clone()), u, b).await,
            StatusCode::BAD_REQUEST
        );
        let b = r#"{"server":"nope"}"#;
        assert_eq!(
            post_json(router(st.clone()), u, b).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let (s, b) = get_req(router(st.clone()), u).await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "[]"));
        let (s, _) = get_req(router(st), "/api/downloads/7").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn stream_endpoint_follows_the_state_of_the_download() {
        let dir = std::env::temp_dir().join(format!("xh-stream-api-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("Movie.mp4.part");
        std::fs::write(&part, b"0123456789").unwrap(); // 10 of 20 bytes written
        let done = dir.join("Done.mkv");
        std::fs::write(&done, b"abcdefghij").unwrap();
        let st = empty_state();
        let mk =
            |id, status, name: Option<&str>, part: Option<String>, file: Option<String>, total| {
                DownloadInfo {
                    id,
                    server: "s".into(),
                    bot: "b".into(),
                    pack: 1,
                    status,
                    received: 10,
                    total,
                    file,
                    name: name.map(Into::into),
                    part,
                    error: None,
                    note: None,
                    risky: None,
                    scan: None,
                    expired: false,
                    owner: "testclient1".into(),
                }
            };
        {
            let mut m = st.downloads.lock().unwrap();
            m.insert(
                1,
                mk(
                    1,
                    Status::Running,
                    Some("Movie.mp4"),
                    Some(part.display().to_string()),
                    None,
                    20,
                ),
            );
            m.insert(
                2,
                mk(
                    2,
                    Status::Done,
                    Some("Done.mkv"),
                    None,
                    Some(done.display().to_string()),
                    10,
                ),
            );
            m.insert(
                3,
                mk(
                    3,
                    Status::Running,
                    Some("tool.exe"),
                    Some(part.display().to_string()),
                    None,
                    20,
                ),
            );
            m.insert(4, mk(4, Status::Queued, None, None, None, 0));
            m.insert(5, mk(5, Status::Running, Some("Movie.mp4"), None, None, 0)); // size not known
            m.insert(6, mk(6, Status::Failed, Some("Movie.mp4"), None, None, 20));
        }
        let call = |id: u64, range: Option<&'static str>, client: &'static str| {
            let app = router(st.clone());
            async move {
                let mut r = Request::get(format!("/api/downloads/{id}/stream"));
                r = r.header("x-client-id", client);
                if let Some(rg) = range {
                    r = r.header("range", rg);
                }
                let r = app.oneshot(r.body(Body::empty()).unwrap()).await.unwrap();
                (r.status(), r.headers().clone(), r.into_body())
            }
        };
        // running, first 10 bytes are there: a range inside them is answered at once, with the FINAL size
        let (s, h, b) = call(1, Some("bytes=2-5"), "testclient1").await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        assert_eq!(h["content-range"], "bytes 2-5/20");
        assert_eq!(h["content-type"], "video/mp4");
        assert_eq!(h["content-disposition"], "inline");
        assert_eq!(&axum::body::to_bytes(b, 100).await.unwrap()[..], b"2345");
        // finished: the final file, inline, with the container's type
        let (s, h, b) = call(2, None, "testclient1").await;
        assert_eq!(
            (s, &h["content-type"]),
            (
                StatusCode::OK,
                &axum::http::HeaderValue::from_static("video/x-matroska")
            )
        );
        assert_eq!(
            &axum::body::to_bytes(b, 100).await.unwrap()[..],
            b"abcdefghij"
        );
        // not a movie, not offered yet, size unknown, stopped, someone else's download
        assert_eq!(
            call(3, None, "testclient1").await.0,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(call(4, None, "testclient1").await.0, StatusCode::CONFLICT);
        assert_eq!(call(5, None, "testclient1").await.0, StatusCode::CONFLICT);
        assert_eq!(call(6, None, "testclient1").await.0, StatusCode::GONE);
        assert_eq!(
            call(1, None, "otherclient99").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(call(99, None, "testclient1").await.0, StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn stream_waits_for_the_virus_scan_when_scanning_is_on() {
        let mut cfg = Config {
            bind: None,
            mdns: None,
            web_auth: None,
            download_dir: "d".into(),
            servers: vec![],
            search: Default::default(),
            download: Default::default(),
        };
        cfg.download.scan.enabled = true;
        let st = AppState::new(cfg);
        st.downloads.lock().unwrap().insert(
            1,
            DownloadInfo {
                id: 1,
                server: "s".into(),
                bot: "b".into(),
                pack: 1,
                status: Status::Running,
                received: 10,
                total: 20,
                file: None,
                name: Some("Movie.mp4".into()),
                part: Some("/tmp/whatever.part".into()),
                error: None,
                note: None,
                risky: None,
                scan: None,
                expired: false,
                owner: "testclient1".into(),
            },
        );
        let (s, body) = get_req(router(st), "/api/downloads/1/stream").await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(body.contains("virus scan"), "{body}");
    }

    #[tokio::test]
    async fn server_log_endpoint_returns_lines_incrementally() {
        // a server nobody listens on: the log shows the connect attempt and the failure
        let mut cfg = empty_state().cfg.as_ref().clone();
        cfg.servers = vec![crate::supervisor::tests::server_json(1, "n", &["#a"])];
        let st = AppState::new(cfg);
        let (s, _) = get_req(router(st.clone()), "/api/servers/nope/log").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let mut v = serde_json::Value::Null;
        for _ in 0..50 {
            let (s, body) = get_req(router(st.clone()), "/api/servers/t/log").await;
            assert_eq!(s, StatusCode::OK);
            v = serde_json::from_str(&body).unwrap();
            if v["lines"].as_array().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(v["capacity"], 500);
        let lines = v["lines"].as_array().unwrap();
        assert!(
            lines[0]["text"]
                .as_str()
                .unwrap()
                .starts_with("connecting to 127.0.0.1:1"),
            "{v}"
        );
        assert_eq!(lines[0]["dir"], "info");
        let last = lines.last().unwrap()["seq"].as_u64().unwrap();
        let (_, body) = get_req(router(st), &format!("/api/servers/t/log?after={last}")).await;
        let v2: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(
            v2["lines"]
                .as_array()
                .unwrap()
                .iter()
                .all(|l| l["seq"].as_u64().unwrap() > last)
        );
    }

    #[tokio::test]
    async fn users_endpoint_lists_the_nicks_of_a_joined_channel() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r).lines();
            while let Ok(Some(line)) = r.next_line().await {
                if line.starts_with("NICK") {
                    w.write_all(b":s 001 n :hi\r\n").await.unwrap();
                } else if line.starts_with("JOIN") {
                    w.write_all(b":n!u@h JOIN :#a\r\n:s 353 n = #a :n @Op +Bot|One Plain\r\n:s 366 n #a :End\r\n")
                        .await
                        .unwrap();
                }
            }
        });
        let mut cfg = empty_state().cfg.as_ref().clone();
        cfg.servers = vec![crate::supervisor::tests::server_json(port, "n", &["#a"])];
        let st = AppState::new(cfg);
        let mut v = serde_json::Value::Null;
        for _ in 0..50 {
            let (s, body) = get_req(router(st.clone()), "/api/servers/t/users?channel=%23A").await;
            assert_eq!(s, StatusCode::OK);
            v = serde_json::from_str(&body).unwrap();
            if v["joined"] == true && v["users"].as_array().unwrap().len() >= 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(v["joined"], true, "{v}");
        let users: Vec<(String, String)> = v["users"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| {
                (
                    u["nick"].as_str().unwrap().into(),
                    u["prefix"].as_str().unwrap().into(),
                )
            })
            .collect();
        assert_eq!(
            users,
            [("Bot|One", "+"), ("n", ""), ("Op", "@"), ("Plain", "")]
                .map(|(a, b)| (a.to_string(), b.to_string()))
        );
        // a channel we are not in, an unknown server, a missing parameter
        let (_, body) = get_req(router(st.clone()), "/api/servers/t/users?channel=%23zzz").await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            (v["joined"].clone(), v["users"].as_array().unwrap().len()),
            (false.into(), 0)
        );
        assert_eq!(
            get_req(router(st.clone()), "/api/servers/nope/users?channel=%23a")
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get_req(router(st), "/api/servers/t/users").await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn event_streams_end_when_the_app_shuts_down() {
        let st = empty_state();
        let r = router(st.clone())
            .oneshot(
                Request::get("/api/events?client=testclient1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut s = r.into_body().into_data_stream();
        // while the app runs the stream stays open (nothing to send yet)
        assert!(
            tokio::time::timeout(Duration::from_millis(300), s.next())
                .await
                .is_err()
        );
        st.begin_shutdown();
        let ended = tokio::time::timeout(Duration::from_secs(3), async {
            while s.next().await.is_some() {}
        })
        .await;
        assert!(
            ended.is_ok(),
            "the event stream must end, otherwise the HTTP server never stops"
        );
        assert!(
            st.dcc
                .limits
                .keep_parts
                .load(std::sync::atomic::Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn sse_snapshot_then_live() {
        let st = empty_state();
        let mk = |id, received| DownloadInfo {
            id,
            server: "s".into(),
            bot: "B".into(),
            pack: 1,
            status: Status::Running,
            received,
            total: 100,
            file: None,
            name: None,
            part: None,
            error: None,
            note: None,
            risky: None,
            scan: None,
            expired: false,
            owner: "testclient1".into(),
        };
        st.downloads.lock().unwrap().insert(1, mk(1, 10));
        let r = router(st.clone())
            .oneshot(
                Request::get("/api/events?client=testclient1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.headers()["content-type"], "text/event-stream");
        let mut s = r.into_body().into_data_stream();
        let a = s.next().await.unwrap().unwrap();
        let a = String::from_utf8_lossy(&a).into_owned();
        assert!(
            a.contains("event: download") && a.contains(r#""received":10"#),
            "{a}"
        );
        st.events.send(mk(1, 50)).unwrap();
        let b = s.next().await.unwrap().unwrap();
        let b = String::from_utf8_lossy(&b).into_owned();
        assert!(b.contains(r#""received":50"#), "{b}");
    }

    #[tokio::test]
    async fn cancel_endpoint() {
        let st = empty_state();
        let mk = |id, status| DownloadInfo {
            id,
            server: "s".into(),
            bot: "b".into(),
            pack: 1,
            status,
            received: 0,
            total: 0,
            file: None,
            name: None,
            part: None,
            error: None,
            note: None,
            risky: None,
            scan: None,
            expired: false,
            owner: "testclient1".into(),
        };
        {
            let mut m = st.downloads.lock().unwrap();
            m.insert(1, mk(1, Status::Running));
            m.insert(2, mk(2, Status::Done));
        }
        let task = tokio::spawn(std::future::pending::<()>());
        st.aborts.lock().unwrap().insert(1, task.abort_handle());
        let mut ev = st.events.subscribe();
        let u = |id: u64| format!("/api/downloads/{id}/cancel");
        assert_eq!(
            post_json(router(st.clone()), &u(9), "").await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post_json(router(st.clone()), &u(2), "").await,
            StatusCode::CONFLICT
        );
        assert_eq!(
            post_json(router(st.clone()), &u(1), "").await,
            StatusCode::OK
        );
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(ev.recv().await.unwrap().status, Status::Cancelled);
        let (_, b) = get_req(router(st.clone()), "/api/downloads/1").await;
        assert!(b.contains(r#""status":"cancelled""#), "{b}");
        // second cancel: no longer running
        assert_eq!(post_json(router(st), &u(1), "").await, StatusCode::CONFLICT);
    }

    /// Two browser windows (client ids) must not see or touch each other's downloads.
    #[tokio::test]
    async fn windows_are_isolated() {
        let dir = std::env::temp_dir().join(format!("xh-iso-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.bin");
        std::fs::write(&p, b"secret").unwrap();
        let st = empty_state();
        st.downloads.lock().unwrap().insert(
            1,
            DownloadInfo {
                id: 1,
                server: "s".into(),
                bot: "b".into(),
                pack: 1,
                status: Status::Done,
                received: 6,
                total: 6,
                file: Some(p.display().to_string()),
                name: None,
                part: None,
                error: None,
                note: None,
                risky: None,
                scan: None,
                expired: false,
                owner: "windowAAAA".into(),
            },
        );
        let as_b = |uri: &str| format!("{uri}?client=windowBBBB");
        let as_a = |uri: &str| format!("{uri}?client=windowAAAA");

        // owner sees it
        let (s, b) = get_req_anon(router(st.clone()), &as_a("/api/downloads")).await;
        assert!(s == StatusCode::OK && b.contains("\"id\":1"), "{s} {b}");
        let (s, b) = get_req_anon(router(st.clone()), &as_a("/api/downloads/1/file")).await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "secret"));

        // another window: empty list, 404 for get/file/cancel, never the content
        let (s, b) = get_req_anon(router(st.clone()), &as_b("/api/downloads")).await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "[]"));
        for uri in ["/api/downloads/1", "/api/downloads/1/file"] {
            let (s, b) = get_req_anon(router(st.clone()), &as_b(uri)).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
            assert!(!b.contains("secret"));
        }
        let r = router(st.clone())
            .oneshot(
                Request::post(as_b("/api/downloads/1/cancel"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND);

        // no / malformed client id -> 400
        for uri in [
            "/api/downloads",
            "/api/downloads?client=x",
            "/api/downloads?client=bad%20id!!!",
        ] {
            let (s, _) = get_req_anon(router(st.clone()), uri).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        }

        // SSE: window B gets no download events of window A (only status events)
        let r = router(st.clone())
            .oneshot(
                Request::get(as_b("/api/events"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut stream = r.into_body().into_data_stream();
        st.events
            .send(st.downloads.lock().unwrap().get(&1).cloned().unwrap())
            .unwrap();
        let got = tokio::time::timeout(std::time::Duration::from_millis(300), stream.next()).await;
        assert!(
            got.is_err(),
            "window B received A's download event: {got:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    async fn get_req_anon(app: Router, uri: &str) -> (StatusCode, String) {
        let r = app
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let st = r.status();
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        (st, String::from_utf8_lossy(&b).into_owned())
    }

    fn running_search(id: u64, owner: &str) -> SearchInfo {
        SearchInfo {
            id,
            query: "q".into(),
            state: SearchState::Running,
            results: vec![],
            errors: vec![],
            truncated: false,
            owner: owner.into(),
        }
    }

    async fn post_search(st: &AppState, client: &str, q: &str) -> (StatusCode, String) {
        let r = router(st.clone())
            .oneshot(
                Request::post("/api/searches")
                    .header("content-type", "application/json")
                    .header("x-client-id", client)
                    .body(Body::from(format!(r#"{{"q":"{q}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        let s = r.status();
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        (s, String::from_utf8_lossy(&b).into_owned())
    }

    /// With 10 searches running/waiting the 11th is refused immediately (429), nothing is queued.
    #[tokio::test]
    async fn eleventh_search_is_refused_immediately() {
        let st = empty_state();
        assert_eq!(st.cfg.search.max_queued, 10);
        for i in 1..=10 {
            st.searches
                .lock()
                .unwrap()
                .insert(i, running_search(i, "windowAAAA"));
        }
        let t = std::time::Instant::now();
        let (s, b) = post_search(&st, "windowBBBB", "foo").await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
        assert!(b.contains("queue full") && b.contains("10"), "{b}");
        assert!(t.elapsed() < std::time::Duration::from_millis(500));
        assert_eq!(st.searches.lock().unwrap().len(), 10, "nothing was queued");
        // one finishes -> the next one is accepted again
        st.searches.lock().unwrap().get_mut(&3).unwrap().state = SearchState::Done;
        let (s, _) = post_search(&st, "windowBBBB", "foo").await;
        assert_eq!(s, StatusCode::ACCEPTED);
    }

    #[tokio::test]
    async fn search_job_runs_to_done_and_is_private_to_its_window() {
        let st = empty_state(); // no servers: finishes right away with no results
        let (s, b) = post_search(&st, "windowAAAA", "hello").await;
        assert_eq!(s, StatusCode::ACCEPTED, "{b}");
        let id: u64 = serde_json::from_str::<serde_json::Value>(&b).unwrap()["id"]
            .as_u64()
            .unwrap();
        let uri = |c: &str| format!("/api/searches/{id}?client={c}");
        let mut done = false;
        for _ in 0..50 {
            let (s, b) = get_req_anon(router(st.clone()), &uri("windowAAAA")).await;
            assert_eq!(s, StatusCode::OK);
            if b.contains(r#""state":"done""#) {
                done = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(done, "search never finished");
        let (s, _) = get_req_anon(router(st.clone()), &uri("windowBBBB")).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // invalid input
        assert_eq!(
            post_search(&st, "windowAAAA", "  ").await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            post_search(&st, "bad id", "x").await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn search_events_only_reach_their_window() {
        let st = empty_state();
        let open = |c: &str| {
            let app = router(st.clone());
            let uri = format!("/api/events?client={c}");
            async move {
                app.oneshot(Request::get(uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .into_body()
                    .into_data_stream()
            }
        };
        let mut a = open("windowAAAA").await;
        let mut b = open("windowBBBB").await;
        let (s, _) = post_search(&st, "windowAAAA", "hello").await;
        assert_eq!(s, StatusCode::ACCEPTED);
        let got_a = tokio::time::timeout(std::time::Duration::from_secs(2), a.next())
            .await
            .expect("A gets its own search event")
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&got_a).contains("event: search"));
        let got_b = tokio::time::timeout(std::time::Duration::from_millis(300), b.next()).await;
        assert!(got_b.is_err(), "window B received A's search event");
    }

    /// Bot queues us first, then offers the file: the download shows `queued` + the bot's
    /// message, switches to `running`/`done`, and the file is identical to what the bot sent.
    #[tokio::test]
    async fn download_shows_bot_queue_then_completes() {
        let (port, data) = crate::transfer::tests::fake_bot(false).await;
        let dir = std::env::temp_dir().join(format!("xh-apiq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = AppState::new(Config {
            bind: None,
            mdns: None,
            web_auth: None,
            download_dir: dir.display().to_string(),
            servers: vec![crate::supervisor::tests::server_json(port, "me", &["#a"])],
            search: Default::default(),
            download: crate::config::DownloadSettings {
                allow_private_dcc: true,
                ..Default::default()
            },
        });
        let (s, b) = {
            let r = router(st.clone())
                .oneshot(
                    Request::post("/api/downloads")
                        .header("content-type", "application/json")
                        .header("x-client-id", "testclient1")
                        .body(Body::from(r#"{"server":"t","bot":"Bot","pack":1}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            let s = r.status();
            (
                s,
                axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap(),
            )
        };
        assert_eq!(s, StatusCode::ACCEPTED, "{b:?}");
        let id = serde_json::from_slice::<serde_json::Value>(&b).unwrap()["id"]
            .as_u64()
            .unwrap();
        let (mut saw_queued, mut done) = (false, false);
        for _ in 0..200 {
            let (_, body) = get_req(router(st.clone()), &format!("/api/downloads/{id}")).await;
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            match v["status"].as_str().unwrap() {
                "queued" => {
                    saw_queued = true;
                    assert!(v["note"].as_str().unwrap().contains("position 2"), "{v}");
                }
                "done" => {
                    done = true;
                    break;
                }
                "failed" => panic!("failed: {v}"),
                _ => {}
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(saw_queued, "never saw status queued");
        assert!(done, "never finished");
        let (_, b) = get_req(router(st.clone()), &format!("/api/downloads/{id}")).await;
        let v: serde_json::Value = serde_json::from_str(&b).unwrap();
        assert_eq!(std::fs::read(v["file"].as_str().unwrap()).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn search_results_are_capped_deduped_and_flagged() {
        let mut cfg = Config {
            bind: None,
            mdns: None,
            web_auth: None,
            download_dir: "d".into(),
            servers: vec![],
            search: Default::default(),
            download: crate::config::DownloadSettings {
                allow_private_dcc: true,
                ..Default::default()
            },
        };
        cfg.search.max_results = 3;
        let st = AppState::new(cfg);
        st.searches
            .lock()
            .unwrap()
            .insert(1, running_search(1, "windowAAAA"));
        let hit = |n: u32, bot: &str| SearchResult {
            server: "s".into(),
            channel: "#a".into(),
            bot: bot.into(),
            pack: n,
            size: "1MB".into(),
            name: format!("f{n}.mkv"),
            risky: None,
        };
        assert_eq!(st.add_search_result(1, &hit(1, "B")), (true, false));
        assert_eq!(
            st.add_search_result(1, &hit(1, "B")),
            (false, false),
            "duplicate"
        );
        assert_eq!(
            st.add_search_result(1, &hit(1, "C")),
            (true, false),
            "same pack, other bot"
        );
        assert_eq!(st.add_search_result(1, &hit(2, "B")), (true, false));
        assert_eq!(
            st.add_search_result(1, &hit(3, "B")),
            (false, true),
            "cap hit: flagged once"
        );
        assert_eq!(
            st.add_search_result(1, &hit(4, "B")),
            (false, false),
            "already flagged"
        );
        let j = st.searches.lock().unwrap().get(&1).cloned().unwrap();
        assert_eq!(j.results.len(), 3);
        assert!(j.truncated);
        let v = serde_json::to_value(&j).unwrap();
        assert_eq!(v["truncated"], true);
    }

    #[tokio::test]
    async fn health_ok() {
        let (s, b) = get_req(router(empty_state()), "/api/health").await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "ok"));
    }

    #[tokio::test]
    async fn search_requires_query() {
        let (s, _) = get_req(router(empty_state()), "/api/search").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = get_req(router(empty_state()), "/api/search?q=%20").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn search_without_servers_is_empty() {
        let (s, b) = get_req(router(empty_state()), "/api/search?q=x").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b, r#"{"query":"x","results":[]}"#);
    }
}
