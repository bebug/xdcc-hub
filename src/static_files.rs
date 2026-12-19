//! Statische UI (SvelteKit-Build) per rust-embed ausliefern, SPA-Fallback auf index.html.

use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "web/build"]
struct Assets;

fn serve(path: &str) -> Option<Response> {
    let file = Assets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("_app/immutable/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Some(
        (
            [
                (header::CONTENT_TYPE, mime.as_ref().to_string()),
                (header::CACHE_CONTROL, cache.to_string()),
            ],
            file.data.into_owned(),
        )
            .into_response(),
    )
}

/// Fallback-Handler: Datei suchen, sonst index.html (SPA); /api/* bleibt 404.
pub async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = if path.is_empty() { "index.html" } else { path };
    if let Some(r) = serve(path) {
        return r;
    }
    // Dateien mit Endung, die fehlen, sind echte 404; sonst SPA-Route.
    let last = path.rsplit('/').next().unwrap_or("");
    if last.contains('.') {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve("index.html").unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::Request};
    use tower::ServiceExt;

    async fn get(path: &str) -> (StatusCode, String) {
        let app = Router::new().fallback(static_handler);
        let r = app
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let ct = r
            .headers()
            .get(header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        (r.status(), ct)
    }

    #[tokio::test]
    async fn index_and_spa_fallback() {
        let (s, ct) = get("/").await;
        assert_eq!(s, StatusCode::OK);
        assert!(ct.starts_with("text/html"));
        let (s, ct) = get("/some/route").await;
        assert_eq!(s, StatusCode::OK);
        assert!(ct.starts_with("text/html"));
    }

    #[tokio::test]
    async fn missing_asset_and_api_are_404() {
        assert_eq!(get("/missing.js").await.0, StatusCode::NOT_FOUND);
        assert_eq!(get("/api/nope").await.0, StatusCode::NOT_FOUND);
    }
}
