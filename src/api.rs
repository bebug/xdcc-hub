//! axum REST API.

use crate::accounts::AccountStore;
use crate::config::Config;
use crate::dcc::Progress;
use crate::livesearch::search_all;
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
    pub error: Option<String>,
    /// Browser window (client id) that started the download; never sent to clients.
    #[serde(skip_serializing)]
    pub owner: String,
}

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub search_window: Duration,
    pub offer_wait: Duration,
    downloads: Arc<Mutex<BTreeMap<u64, DownloadInfo>>>,
    next_id: Arc<AtomicU64>,
    aborts: Arc<Mutex<BTreeMap<u64, tokio::task::AbortHandle>>>,
    pub events: broadcast::Sender<DownloadInfo>,
    pub hub: Hub,
    status_events: broadcast::Sender<ServerStatus>,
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
        let accounts = Arc::new(Mutex::new(open_accounts()));
        let hub = Hub::start(&cfg.servers, &accounts);
        let status_events = broadcast::channel(256).0;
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
            offer_wait: Duration::from_secs(30),
            downloads: Arc::default(),
            next_id: Arc::new(AtomicU64::new(1)),
            aborts: Arc::default(),
            events: broadcast::channel(256).0,
            hub,
            status_events,
        }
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
            error: None,
            owner,
        };
        self.downloads.lock().unwrap().insert(id, info.clone());
        let _ = self.events.send(info.clone());

        let st = self.clone();
        tokio::spawn(async move {
            let (tx, mut rx) = watch::channel(Progress::default());
            let dir = std::path::PathBuf::from(&st.cfg.download_dir);
            let offer_wait = st.offer_wait;
            let fetch = tokio::spawn(async move {
                fetch_pack(&handle, &bot, pack, &dir, offer_wait, &tx).await
            });
            st.aborts.lock().unwrap().insert(id, fetch.abort_handle());
            while rx.changed().await.is_ok() {
                let p = *rx.borrow_and_update();
                st.update(id, |d| {
                    d.received = p.received;
                    d.total = p.total;
                });
            }
            let res = fetch.await;
            st.aborts.lock().unwrap().remove(&id);
            st.update(id, |d| {
                if d.status != Status::Running {
                    return; // e.g. already cancelled
                }
                match res {
                    Ok(Ok(path)) => {
                        d.status = Status::Done;
                        d.file = Some(path.display().to_string());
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
                Some(d) if d.status != Status::Running => return Err(false),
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

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/search", get(search))
        .route("/api/downloads", get(list_downloads).post(create_download))
        .route("/api/downloads/{id}", get(get_download))
        .route("/api/downloads/{id}/file", get(download_file))
        .route("/api/downloads/{id}/cancel", post(cancel_download))
        .route("/api/status", get(list_status))
        .route("/api/events", get(events))
        .with_state(state)
}

async fn list_status(State(st): State<AppState>) -> Json<Vec<ServerStatus>> {
    Json(st.hub.statuses())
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
    let results = search_all(&st.hub, &st.cfg.servers, &q, st.search_window).await;
    Ok(Json(SearchResponse { query: q, results }))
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
    let snapshot: Vec<DownloadInfo> = st
        .downloads
        .lock()
        .unwrap()
        .values()
        .filter(|d| d.owner == owner)
        .cloned()
        .collect();
    let statuses = st.hub.statuses();
    let first = futures_util::stream::iter(
        statuses
            .iter()
            .map(status_event)
            .chain(snapshot.iter().map(to_event))
            .collect::<Vec<_>>(),
    );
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
    Ok(
        Sse::new(first.chain(futures_util::stream::select(live, status_live)))
            .keep_alive(KeepAlive::default()),
    )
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
    if req.bot.trim().is_empty() || req.bot.contains(char::is_whitespace) {
        return Err((StatusCode::BAD_REQUEST, "invalid bot nick"));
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
        return StatusCode::NOT_FOUND.into_response();
    };
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok());
    crate::files::serve_file(std::path::Path::new(&file), range).await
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
            error: None,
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

    pub fn empty_state() -> AppState {
        AppState::new(Config {
            download_dir: "d".into(),
            servers: vec![],
            search: Default::default(),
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
            error: None,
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
            error: None,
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
                error: None,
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
