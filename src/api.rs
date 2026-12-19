//! axum REST API.

use crate::config::Config;
use crate::livesearch::search_all;
use crate::search::SearchResult;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub search_window: Duration,
}

impl AppState {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg: Arc::new(cfg),
            search_window: Duration::from_secs(4),
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/search", get(search))
        .with_state(state)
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
    let results = search_all(&st.cfg.servers, &q, st.search_window).await;
    Ok(Json(SearchResponse { query: q, results }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    pub fn empty_state() -> AppState {
        AppState::new(Config {
            download_dir: "d".into(),
            servers: vec![],
        })
    }

    async fn get_req(app: Router, uri: &str) -> (StatusCode, String) {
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
