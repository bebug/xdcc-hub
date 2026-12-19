//! HTTP Range parsing and file serving for finished downloads.

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Outcome of parsing a `Range` header against a file of known size.
#[derive(Debug, PartialEq, Eq)]
pub enum RangeSpec {
    /// No (or ignorable) range: serve the whole file.
    Full,
    /// Inclusive byte range `start..=end`.
    Partial(u64, u64),
    /// Not satisfiable (416).
    Unsatisfiable,
}

/// Parse a single `bytes=a-b`, `bytes=a-` or `bytes=-n` range.
/// Multi-range and malformed headers fall back to `Full`.
pub fn parse_range(header: Option<&str>, size: u64) -> RangeSpec {
    let Some(h) = header else {
        return RangeSpec::Full;
    };
    let Some(spec) = h.trim().strip_prefix("bytes=") else {
        return RangeSpec::Full;
    };
    if spec.contains(',') {
        return RangeSpec::Full;
    }
    let Some((a, b)) = spec.split_once('-') else {
        return RangeSpec::Full;
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // suffix range: last n bytes
        let Ok(n) = b.parse::<u64>() else {
            return RangeSpec::Full;
        };
        if n == 0 || size == 0 {
            return RangeSpec::Unsatisfiable;
        }
        return RangeSpec::Partial(size.saturating_sub(n), size - 1);
    }
    let Ok(start) = a.parse::<u64>() else {
        return RangeSpec::Full;
    };
    let end = if b.is_empty() {
        size.saturating_sub(1)
    } else {
        match b.parse::<u64>() {
            Ok(e) => e.min(size.saturating_sub(1)),
            Err(_) => return RangeSpec::Full,
        }
    };
    if start >= size || start > end {
        return RangeSpec::Unsatisfiable;
    }
    RangeSpec::Partial(start, end)
}

/// Serve `path` honoring an optional Range header (200 / 206 / 416).
pub async fn serve_file(path: &std::path::Path, range: Option<&str>) -> Response {
    use axum::body::Body;
    use std::io::SeekFrom;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let Ok(mut f) = tokio::fs::File::open(path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(meta) = f.metadata().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let size = meta.len();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().replace(['"', '\\', '\r', '\n'], "_"))
        .unwrap_or_else(|| "download".into());
    let disp = format!("attachment; filename=\"{name}\"");
    let base = |b: axum::http::response::Builder| {
        b.header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_DISPOSITION, disp.clone())
    };
    let (status, start, len, cr) = match parse_range(range, size) {
        RangeSpec::Full => (StatusCode::OK, 0, size, None),
        RangeSpec::Partial(a, b) => (
            StatusCode::PARTIAL_CONTENT,
            a,
            b - a + 1,
            Some(format!("bytes {a}-{b}/{size}")),
        ),
        RangeSpec::Unsatisfiable => {
            return base(Response::builder())
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())
                .unwrap();
        }
    };
    if start > 0 && f.seek(SeekFrom::Start(start)).await.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(f.take(len)));
    let mut b = base(Response::builder())
        .status(status)
        .header(header::CONTENT_LENGTH, len);
    if let Some(cr) = cr {
        b = b.header(header::CONTENT_RANGE, cr);
    }
    b.body(body).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use RangeSpec::*;

    #[tokio::test]
    async fn serve_full_and_partial() {
        let dir = std::env::temp_dir().join(format!("xh-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.bin");
        std::fs::write(&p, b"0123456789").unwrap();
        let body =
            |r: Response| async move { axum::body::to_bytes(r.into_body(), 1024).await.unwrap() };
        let r = serve_file(&p, None).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(body(r).await.as_ref(), b"0123456789");
        let r = serve_file(&p, Some("bytes=2-4")).await;
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 2-4/10");
        assert_eq!(body(r).await.as_ref(), b"234");
        let r = serve_file(&p, Some("bytes=-3")).await;
        assert_eq!(body(r).await.as_ref(), b"789");
        let r = serve_file(&p, Some("bytes=10-")).await;
        assert_eq!(r.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        let r = serve_file(&dir.join("nope"), None).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 100), Full);
        assert_eq!(parse_range(Some("bytes=0-9"), 100), Partial(0, 9));
        assert_eq!(parse_range(Some("bytes=90-"), 100), Partial(90, 99));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Partial(90, 99));
        assert_eq!(parse_range(Some("bytes=-500"), 100), Partial(0, 99));
        assert_eq!(parse_range(Some("bytes=50-500"), 100), Partial(50, 99));
        assert_eq!(parse_range(Some("bytes=100-"), 100), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=9-3"), 100), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=0-1,5-6"), 100), Full);
        assert_eq!(parse_range(Some("items=0-1"), 100), Full);
        assert_eq!(parse_range(Some("bytes=x-1"), 100), Full);
    }
}
