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

/// Browser playable (or at least playable-in-some-browser) video containers and their MIME types.
/// Anything else is not streamed (it is a download, not a movie).
pub fn video_mime(name: &str) -> Option<&'static str> {
    let ext = name.trim().rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "ogv" => "video/ogg",
        _ => return None,
    })
}

/// Serve `path` honoring an optional Range header (200 / 206 / 416).
pub async fn serve_file(path: &std::path::Path, range: Option<&str>) -> Response {
    serve_file_as(path, range, None).await
}

/// Like [`serve_file`]; with `inline_type` the file is delivered for playing in the page
/// (`Content-Type: <type>`, `Content-Disposition: inline`) instead of as an attachment.
pub async fn serve_file_as(
    path: &std::path::Path,
    range: Option<&str>,
    inline_type: Option<&str>,
) -> Response {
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
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".into());
    let disp = match inline_type {
        Some(_) => "inline".to_string(),
        None => content_disposition(&name),
    };
    let ctype = inline_type
        .unwrap_or("application/octet-stream")
        .to_string();
    let base = |b: axum::http::response::Builder| {
        b.header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_TYPE, ctype.clone())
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
            return finish(
                base(Response::builder())
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{size}")),
                Body::empty(),
            );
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
    finish(b, body)
}

/// How a file that is still being written is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// More data will arrive.
    Growing,
    /// The file is complete (renamed to its final name; our open handle stays valid).
    Complete,
    /// The transfer failed or was cancelled: no more data will come.
    Aborted,
}

/// No new bytes for this long: the stream gives up (the browser sees a broken connection).
const STREAM_IDLE: std::time::Duration = std::time::Duration::from_secs(120);
const STREAM_POLL: std::time::Duration = std::time::Duration::from_millis(150);

/// Serve a file that is still being written (a DCC transfer), as if it already had its final size
/// `total`: Range requests are answered against `total`, and a body that reaches the end of the
/// bytes written so far waits for more (`phase` tells whether more can come). This lets a player
/// start at the beginning, and seek ahead (the response simply waits until the data is there).
pub async fn serve_growing<F>(
    path: &std::path::Path,
    total: u64,
    range: Option<&str>,
    content_type: &str,
    phase: F,
) -> Response
where
    F: Fn() -> Phase + Send + 'static,
{
    use axum::body::Body;
    use std::io::SeekFrom;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let Ok(mut f) = tokio::fs::File::open(path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (status, start, len, cr) = match parse_range(range, total) {
        RangeSpec::Full => (StatusCode::OK, 0, total, None),
        RangeSpec::Partial(a, b) => (
            StatusCode::PARTIAL_CONTENT,
            a,
            b - a + 1,
            Some(format!("bytes {a}-{b}/{total}")),
        ),
        RangeSpec::Unsatisfiable => {
            return finish(
                Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{total}")),
                Body::empty(),
            );
        }
    };
    if start > 0 && f.seek(SeekFrom::Start(start)).await.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    struct St<F> {
        f: tokio::fs::File,
        pos: u64,
        end: u64, // exclusive
        phase: F,
        idle_since: std::time::Instant,
    }
    let st = St {
        f,
        pos: start,
        end: start + len,
        phase,
        idle_since: std::time::Instant::now(),
    };
    let stream = futures_util::stream::unfold(st, |mut st| async move {
        loop {
            if st.pos >= st.end {
                return None;
            }
            let written = match st.f.metadata().await {
                Ok(m) => m.len(),
                Err(e) => return Some((Err(e), st)),
            };
            if written > st.pos {
                let want = (written - st.pos).min(st.end - st.pos).min(256 * 1024) as usize;
                let mut buf = vec![0u8; want];
                return match st.f.read(&mut buf).await {
                    Ok(0) => continue,
                    Ok(n) => {
                        buf.truncate(n);
                        st.pos += n as u64;
                        st.idle_since = std::time::Instant::now();
                        Some((Ok(axum::body::Bytes::from(buf)), st))
                    }
                    Err(e) => Some((Err(e), st)),
                };
            }
            // caught up with the writer
            match (st.phase)() {
                Phase::Growing => {
                    if st.idle_since.elapsed() > STREAM_IDLE {
                        let e = std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "no data from the bot",
                        );
                        return Some((Err(e), st));
                    }
                }
                Phase::Complete => {
                    // one more look: the last bytes may have been written just before the phase changed
                    let written = st.f.metadata().await.map(|m| m.len()).unwrap_or(0);
                    if written <= st.pos {
                        let e = std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "file shorter than announced",
                        );
                        return Some((Err(e), st));
                    }
                    continue;
                }
                Phase::Aborted => {
                    let e = std::io::Error::new(
                        std::io::ErrorKind::ConnectionAborted,
                        "download stopped",
                    );
                    return Some((Err(e), st));
                }
            }
            tokio::time::sleep(STREAM_POLL).await;
        }
    });
    let mut b = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_DISPOSITION, "inline")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_LENGTH, len);
    if let Some(cr) = cr {
        b = b.header(header::CONTENT_RANGE, cr);
    }
    finish(b, Body::from_stream(stream))
}

/// Build the response; a header problem becomes a 500 instead of a panic.
fn finish(b: axum::http::response::Builder, body: axum::body::Body) -> Response {
    b.body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `attachment; filename="<ascii fallback>"; filename*=UTF-8''<percent-encoded>` (RFC 6266 / 8187).
/// The fallback replaces everything but safe ASCII, so any file name (emoji, quotes, control
/// characters) yields a valid header value.
pub fn content_disposition(name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%' | ';' | '/') || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut enc = String::new();
    for b in name.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'!'
            | b'#'
            | b'$'
            | b'&'
            | b'+'
            | b'-'
            | b'.'
            | b'^'
            | b'_'
            | b'`'
            | b'|'
            | b'~' => enc.push(b as char),
            _ => enc.push_str(&format!("%{b:02X}")),
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{enc}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use RangeSpec::*;
    use futures_util::StreamExt;

    #[test]
    fn content_disposition_is_always_a_valid_header() {
        for name in [
            "a.bin",
            "Film (2020) [1080p].mkv",
            "ünï.mkv",
            "🎬 movie.mp4",
            "q\"uote\\.bin",
            "a;b%c.bin",
            "tab\there\r\n.bin",
            "日本語.txt",
        ] {
            let d = content_disposition(name);
            assert!(axum::http::HeaderValue::from_str(&d).is_ok(), "{name}: {d}");
            assert!(d.starts_with("attachment; filename=\""), "{d}");
            assert!(d.is_ascii());
        }
        let d = content_disposition("🎬 a.mp4");
        assert!(d.contains("filename*=UTF-8''%F0%9F%8E%AC%20a.mp4"), "{d}");
        assert!(d.contains("filename=\"_ a.mp4\""), "{d}");
        assert!(
            !content_disposition("q\"x").contains("q\"x"),
            "quote must not survive in the fallback"
        );
    }

    #[tokio::test]
    async fn unicode_and_emoji_file_names_do_not_panic() {
        let dir = std::env::temp_dir().join(format!("xh-files-uni-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["🎬 Film – Ünïcode.mkv", "日本語.bin", "q\"uote.bin"] {
            let p = dir.join(name);
            std::fs::write(&p, b"abc").unwrap();
            let r = serve_file(&p, None).await;
            assert_eq!(r.status(), StatusCode::OK, "{name}");
            assert!(
                r.headers()[header::CONTENT_DISPOSITION]
                    .to_str()
                    .unwrap()
                    .contains("filename*=UTF-8''")
            );
            let r = serve_file(&p, Some("bytes=10-")).await;
            assert_eq!(r.status(), StatusCode::RANGE_NOT_SATISFIABLE, "{name}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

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

    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, Ordering};

    const GROWING: u8 = 0;
    const COMPLETE: u8 = 1;
    const ABORTED: u8 = 2;

    fn phase_of(a: &Arc<AtomicU8>) -> impl Fn() -> Phase + Send + 'static + use<> {
        let a = Arc::clone(a);
        move || match a.load(Ordering::SeqCst) {
            GROWING => Phase::Growing,
            COMPLETE => Phase::Complete,
            _ => Phase::Aborted,
        }
    }

    /// Writes `data` to `path` in pieces (like a DCC transfer), then sets the phase.
    fn writer(
        path: std::path::PathBuf,
        data: Vec<u8>,
        piece: usize,
        every_ms: u64,
        stop_at: Option<usize>,
        phase: Arc<AtomicU8>,
    ) {
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::File::create(&path).await.unwrap();
            let mut done = 0;
            for chunk in data.chunks(piece) {
                if stop_at.is_some_and(|s| done >= s) {
                    phase.store(ABORTED, Ordering::SeqCst);
                    return;
                }
                f.write_all(chunk).await.unwrap();
                f.flush().await.unwrap();
                done += chunk.len();
                tokio::time::sleep(std::time::Duration::from_millis(every_ms)).await;
            }
            phase.store(COMPLETE, Ordering::SeqCst);
        });
    }

    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("xh-grow-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    #[test]
    fn only_video_containers_are_streamable() {
        assert_eq!(video_mime("Film.2020.mkv"), Some("video/x-matroska"));
        assert_eq!(video_mime("a.MP4"), Some("video/mp4"));
        assert_eq!(video_mime("a.webm"), Some("video/webm"));
        for no in [
            "a.exe",
            "a.mp3",
            "a.txt",
            "mkv",
            "a.mkv.exe",
            "",
            "a.iso",
            "a.rar",
        ] {
            assert_eq!(video_mime(no), None, "{no}");
        }
    }

    #[tokio::test]
    async fn a_growing_file_is_delivered_while_it_is_written() {
        let dir = tmp("full");
        let p = dir.join("m.mp4.part");
        let data = sample(2000);
        let phase = Arc::new(AtomicU8::new(GROWING));
        writer(p.clone(), data.clone(), 200, 40, None, phase.clone());
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        let r = serve_growing(&p, 2000, None, "video/mp4", phase_of(&phase)).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(
            r.headers()[header::CONTENT_LENGTH],
            "2000",
            "announces the final size"
        );
        assert_eq!(r.headers()[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(r.headers()[header::CONTENT_DISPOSITION], "inline");
        let mut body = r.into_body().into_data_stream();
        let t0 = std::time::Instant::now();
        let first = body.next().await.unwrap().unwrap();
        assert!(
            first.len() < 2000 && t0.elapsed() < std::time::Duration::from_millis(200),
            "first bytes arrive while the rest is still missing"
        );
        let mut all = first.to_vec();
        while let Some(c) = body.next().await {
            all.extend_from_slice(&c.unwrap());
        }
        assert_eq!(all, data);
    }

    #[tokio::test]
    async fn a_range_ahead_of_the_writer_waits_for_the_data() {
        let dir = tmp("ahead");
        let p = dir.join("m.mkv.part");
        let data = sample(1000);
        let phase = Arc::new(AtomicU8::new(GROWING));
        writer(p.clone(), data.clone(), 100, 40, None, phase.clone());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let t0 = std::time::Instant::now();
        let r = serve_growing(
            &p,
            1000,
            Some("bytes=900-"),
            "video/x-matroska",
            phase_of(&phase),
        )
        .await;
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 900-999/1000");
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        assert_eq!(&b[..], &data[900..]);
        assert!(
            t0.elapsed() >= std::time::Duration::from_millis(250),
            "had to wait for the writer: {:?}",
            t0.elapsed()
        );
        // suffix range (players ask for the last bytes to find the index) works the same way
        let r = serve_growing(
            &p,
            1000,
            Some("bytes=-50"),
            "video/x-matroska",
            phase_of(&phase),
        )
        .await;
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 950-999/1000");
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        assert_eq!(&b[..], &data[950..]);
        // beyond the announced size: 416 like for any file
        let r = serve_growing(&p, 1000, Some("bytes=1000-"), "video/mp4", phase_of(&phase)).await;
        assert_eq!(r.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    }

    #[tokio::test]
    async fn a_stopped_transfer_breaks_the_stream_instead_of_ending_it_quietly() {
        let dir = tmp("abort");
        let p = dir.join("x.mp4.part");
        let phase = Arc::new(AtomicU8::new(GROWING));
        writer(p.clone(), sample(1000), 100, 30, Some(300), phase.clone());
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let r = serve_growing(&p, 1000, None, "video/mp4", phase_of(&phase)).await;
        let mut body = r.into_body().into_data_stream();
        let mut got = 0;
        let mut failed = false;
        while let Some(c) = tokio::time::timeout(std::time::Duration::from_secs(5), body.next())
            .await
            .unwrap()
        {
            match c {
                Ok(b) => got += b.len(),
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        assert!(
            failed,
            "the player must see a broken connection, not a short but 'complete' file"
        );
        assert!((300..1000).contains(&got), "{got}");
    }

    #[tokio::test]
    async fn missing_part_file_is_404() {
        let r = serve_growing(
            std::path::Path::new("/nonexistent/x.part"),
            10,
            None,
            "video/mp4",
            || Phase::Growing,
        )
        .await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
    }
}
