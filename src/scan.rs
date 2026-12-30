//! Optional virus scan of finished downloads with a running ClamAV daemon (`clamd`).
//!
//! The file is streamed to clamd with the `INSTREAM` command, so clamd needs no access to the
//! download directory and may run as another user. Off by default (`download.scan.enabled`).
//! A signature scanner finds known malware only; it is not a guarantee.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// `download.scan` in the config.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ScanSettings {
    /// Scan finished downloads (default false).
    pub enabled: bool,
    /// Where clamd listens: a unix socket path (`/var/run/clamav/clamd.ctl`) or `host:port`.
    pub clamd: String,
    /// Files above this size are not scanned (clamd's own `StreamMaxLength` is 25 MB by default;
    /// raise it in clamd.conf to scan more).
    pub max_size_mb: u64,
    /// Give up after this many seconds (per file).
    pub timeout_secs: u64,
    /// `delete` the infected file (default) or `quarantine` it into `<download_dir>/.quarantine/`.
    pub on_infected: String,
    /// What to do when the scan could not be done (clamd down, file too large, timeout): `allow`
    /// keeps the file and marks it "not scanned" (default), `block` deletes it and fails the download.
    pub on_error: String,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            clamd: "/var/run/clamav/clamd.ctl".into(),
            max_size_mb: 25,
            timeout_secs: 300,
            on_infected: "delete".into(),
            on_error: "allow".into(),
        }
    }
}

impl ScanSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.clamd.trim().is_empty() {
            return Err("download.scan.clamd must be a socket path or host:port".into());
        }
        if !self.clamd.starts_with('/') && !self.clamd.contains(':') {
            return Err(format!(
                "download.scan.clamd '{}' must be an absolute socket path or host:port",
                self.clamd
            ));
        }
        if self.max_size_mb == 0 || self.timeout_secs == 0 {
            return Err("download.scan.max_size_mb and timeout_secs must be > 0".into());
        }
        if !["delete", "quarantine"].contains(&self.on_infected.as_str()) {
            return Err("download.scan.on_infected must be \"delete\" or \"quarantine\"".into());
        }
        if !["allow", "block"].contains(&self.on_error.as_str()) {
            return Err("download.scan.on_error must be \"allow\" or \"block\"".into());
        }
        Ok(())
    }
}

/// What clamd said about one file.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    /// Signature name, e.g. `Eicar-Signature`.
    Infected(String),
    /// clamd refused the stream because it exceeds its own limit.
    TooLarge,
}

/// Parse clamd's reply to INSTREAM (`stream: OK`, `stream: <name> FOUND`, `... ERROR`).
pub fn parse_reply(reply: &str) -> Result<Verdict> {
    let r = reply.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if r.ends_with(" OK") || r == "OK" {
        Ok(Verdict::Clean)
    } else if let Some(sig) = r
        .strip_suffix(" FOUND")
        .map(|x| x.strip_prefix("stream:").unwrap_or(x).trim())
    {
        Ok(Verdict::Infected(sig.to_string()))
    } else if r.contains("size limit exceeded") {
        Ok(Verdict::TooLarge)
    } else if r.is_empty() {
        bail!("clamd closed the connection without an answer")
    } else {
        bail!("clamd: {r}")
    }
}

/// Stream `file` to an open clamd connection and read the verdict.
async fn instream<S: AsyncRead + AsyncWrite + Unpin>(conn: &mut S, file: &Path) -> Result<Verdict> {
    conn.write_all(b"zINSTREAM\0").await?;
    let mut f = tokio::fs::File::open(file)
        .await
        .context("open file for scanning")?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut stopped = None;
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        // clamd may answer (and hang up) early, e.g. when its size limit is hit: stop sending
        if let Err(e) = async {
            conn.write_all(&(n as u32).to_be_bytes()).await?;
            conn.write_all(&buf[..n]).await
        }
        .await
        {
            stopped = Some(e);
            break;
        }
    }
    if stopped.is_none() {
        conn.write_all(&0u32.to_be_bytes()).await?; // end of stream
        conn.flush().await?;
    }
    let mut reply = Vec::new();
    // `z` commands end the answer with NUL
    let mut b = [0u8; 256];
    loop {
        let n = match conn.read(&mut b).await {
            Ok(n) => n,
            Err(_) if !reply.is_empty() => 0,
            Err(e) => return Err(e).context("read clamd reply"),
        };
        if n == 0 {
            break;
        }
        reply.extend_from_slice(&b[..n]);
        if reply.contains(&0) {
            break;
        }
    }
    if reply.is_empty()
        && let Some(e) = stopped
    {
        return Err(e).context("clamd closed the connection while sending");
    }
    parse_reply(&String::from_utf8_lossy(&reply))
}

/// Scan one file with clamd (connection, timeout and size limit handled here).
pub async fn scan_file(s: &ScanSettings, file: &Path) -> Result<Verdict> {
    let size = tokio::fs::metadata(file).await?.len();
    if size > s.max_size_mb.saturating_mul(1024 * 1024) {
        return Ok(Verdict::TooLarge);
    }
    let work = async {
        if s.clamd.starts_with('/') {
            #[cfg(unix)]
            {
                let mut c = tokio::net::UnixStream::connect(&s.clamd)
                    .await
                    .with_context(|| format!("connect to clamd socket {}", s.clamd))?;
                instream(&mut c, file).await
            }
            #[cfg(not(unix))]
            {
                bail!("clamd unix sockets do not exist on this system: use host:port")
            }
        } else {
            let mut c = tokio::net::TcpStream::connect(&s.clamd)
                .await
                .with_context(|| format!("connect to clamd at {}", s.clamd))?;
            instream(&mut c, file).await
        }
    };
    tokio::time::timeout(Duration::from_secs(s.timeout_secs), work)
        .await
        .map_err(|_| anyhow::anyhow!("scan timed out after {} s", s.timeout_secs))?
}

/// The decision for a finished download after scanning.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Keep the file; text for the UI (`clean` or `not scanned: <why>`).
    Keep(String),
    /// The file was removed (deleted or quarantined); text for the error line.
    Rejected(String),
}

/// Scan `file` and apply the configured policy (delete/quarantine infected files, allow/block on errors).
pub async fn process(s: &ScanSettings, download_dir: &Path, file: &Path) -> Outcome {
    let not_scanned = |why: String| async move {
        if s.on_error == "block" {
            let _ = tokio::fs::remove_file(file).await;
            Outcome::Rejected(format!(
                "virus scan failed ({why}); file removed (scan.on_error = block)"
            ))
        } else {
            tracing::warn!(file = %file.display(), "not scanned: {why}");
            Outcome::Keep(format!("not scanned: {why}"))
        }
    };
    match scan_file(s, file).await {
        Ok(Verdict::Clean) => Outcome::Keep("clean".into()),
        Ok(Verdict::Infected(sig)) => {
            tracing::warn!(file = %file.display(), %sig, "virus found");
            let fate = if s.on_infected == "quarantine" {
                match quarantine(download_dir, file).await {
                    Ok(p) => format!("moved to {}", p.display()),
                    Err(e) => {
                        let _ = tokio::fs::remove_file(file).await;
                        format!("deleted (quarantine failed: {e})")
                    }
                }
            } else {
                let _ = tokio::fs::remove_file(file).await;
                "deleted".to_string()
            };
            Outcome::Rejected(format!("infected: {sig} - file {fate}"))
        }
        Ok(Verdict::TooLarge) => {
            not_scanned(format!(
                "file larger than the scan limit ({} MB)",
                s.max_size_mb
            ))
            .await
        }
        Err(e) => not_scanned(format!("{e:#}")).await,
    }
}

/// Move an infected file to `<download_dir>/.quarantine/<name>.infected` (mode 0600).
async fn quarantine(dir: &Path, file: &Path) -> Result<PathBuf> {
    let qdir = dir.join(".quarantine");
    tokio::fs::create_dir_all(&qdir).await?;
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    for n in 0..1000 {
        let target = qdir.join(if n == 0 {
            format!("{name}.infected")
        } else {
            format!("{name}.{n}.infected")
        });
        if !tokio::fs::try_exists(&target).await.unwrap_or(true) {
            tokio::fs::rename(file, &target).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).await?;
            }
            return Ok(target);
        }
    }
    bail!("quarantine directory is full of files with this name")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("xh-scan-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// (command, payload) pairs the fake clamd received.
    type Captured = tokio::sync::mpsc::UnboundedReceiver<(Vec<u8>, Vec<u8>)>;

    /// Fake clamd on a unix socket: records the bytes it was sent and answers with `reply`.
    /// Returns (socket path, receiver of (command, payload)).
    fn fake_clamd(dir: &Path, reply: &'static [u8]) -> (String, Captured) {
        let path = dir.join("clamd.sock");
        let l = UnixListener::bind(&path).unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else {
                    return;
                };
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut cmd = vec![0u8; 10];
                    if s.read_exact(&mut cmd).await.is_err() {
                        return;
                    }
                    let mut payload = vec![];
                    loop {
                        let mut len = [0u8; 4];
                        if s.read_exact(&mut len).await.is_err() {
                            break;
                        }
                        let n = u32::from_be_bytes(len) as usize;
                        if n == 0 {
                            break;
                        }
                        let mut chunk = vec![0u8; n];
                        if s.read_exact(&mut chunk).await.is_err() {
                            break;
                        }
                        payload.extend_from_slice(&chunk);
                    }
                    let _ = tx.send((cmd, payload));
                    let _ = s.write_all(reply).await;
                });
            }
        });
        (path.display().to_string(), rx)
    }

    fn settings(sock: &str) -> ScanSettings {
        ScanSettings {
            enabled: true,
            clamd: sock.into(),
            ..Default::default()
        }
    }

    #[test]
    fn replies_are_parsed() {
        assert_eq!(parse_reply("stream: OK\0").unwrap(), Verdict::Clean);
        assert_eq!(
            parse_reply("stream: Win.Test.EICAR_HDB-1 FOUND\0").unwrap(),
            Verdict::Infected("Win.Test.EICAR_HDB-1".into())
        );
        assert_eq!(
            parse_reply("INSTREAM size limit exceeded. ERROR\0").unwrap(),
            Verdict::TooLarge
        );
        assert!(parse_reply("").is_err());
        assert!(parse_reply("UNKNOWN COMMAND\0").is_err());
        assert!(parse_reply("stream: lstat() failed. ERROR\0").is_err());
    }

    #[test]
    fn settings_are_validated_only_when_enabled() {
        assert!(ScanSettings::default().validate().is_ok());
        let on = |f: &dyn Fn(&mut ScanSettings)| {
            let mut s = ScanSettings {
                enabled: true,
                ..Default::default()
            };
            f(&mut s);
            s.validate()
        };
        assert!(on(&|_| {}).is_ok());
        assert!(on(&|s| s.clamd = "127.0.0.1:3310".into()).is_ok());
        assert!(on(&|s| s.clamd = "relative.sock".into()).is_err());
        assert!(on(&|s| s.clamd = "".into()).is_err());
        assert!(on(&|s| s.max_size_mb = 0).is_err());
        assert!(on(&|s| s.on_infected = "ignore".into()).is_err());
        assert!(on(&|s| s.on_error = "maybe".into()).is_err());
        let mut off = ScanSettings {
            clamd: "garbage".into(),
            ..Default::default()
        };
        off.enabled = false;
        assert!(off.validate().is_ok(), "nothing is checked while disabled");
    }

    #[tokio::test]
    async fn streams_the_file_with_instream_framing() {
        let dir = tmp("proto");
        let (sock, mut rx) = fake_clamd(&dir, b"stream: OK\0");
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 253) as u8).collect(); // several 64 KiB chunks
        let f = dir.join("a.bin");
        std::fs::write(&f, &data).unwrap();
        assert_eq!(
            scan_file(&settings(&sock), &f).await.unwrap(),
            Verdict::Clean
        );
        let (cmd, payload) = rx.recv().await.unwrap();
        assert_eq!(cmd, b"zINSTREAM\0");
        assert_eq!(payload, data, "the whole file arrives, in order");
    }

    #[tokio::test]
    async fn empty_files_are_scanned_too() {
        let dir = tmp("empty");
        let (sock, mut rx) = fake_clamd(&dir, b"stream: OK\0");
        let f = dir.join("e.bin");
        std::fs::write(&f, b"").unwrap();
        assert_eq!(
            scan_file(&settings(&sock), &f).await.unwrap(),
            Verdict::Clean
        );
        assert!(rx.recv().await.unwrap().1.is_empty());
    }

    #[tokio::test]
    async fn infected_files_are_deleted_or_quarantined() {
        for (policy, tag) in [("delete", "del"), ("quarantine", "quar")] {
            let dir = tmp(tag);
            let (sock, _rx) = fake_clamd(&dir, b"stream: Eicar-Test-Signature FOUND\0");
            let f = dir.join("bad.exe");
            std::fs::write(&f, b"x").unwrap();
            let mut s = settings(&sock);
            s.on_infected = policy.into();
            let out = process(&s, &dir, &f).await;
            let Outcome::Rejected(msg) = out else {
                panic!("{out:?}")
            };
            assert!(msg.contains("infected: Eicar-Test-Signature"), "{msg}");
            assert!(
                !f.exists(),
                "the infected file must not stay in the download directory"
            );
            if policy == "quarantine" {
                let q = dir.join(".quarantine/bad.exe.infected");
                assert!(q.exists(), "{msg}");
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    std::fs::metadata(&q).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                assert!(msg.contains("moved to"));
            } else {
                assert!(msg.contains("deleted"));
            }
        }
    }

    #[tokio::test]
    async fn clean_files_are_kept_and_marked() {
        let dir = tmp("clean");
        let (sock, _rx) = fake_clamd(&dir, b"stream: OK\0");
        let f = dir.join("ok.mkv");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(
            process(&settings(&sock), &dir, &f).await,
            Outcome::Keep("clean".into())
        );
        assert!(f.exists());
    }

    #[tokio::test]
    async fn scan_problems_follow_on_error() {
        let dir = tmp("err");
        let f = dir.join("x.bin");
        std::fs::write(&f, b"x").unwrap();
        // clamd not running (no socket): allow keeps the file and says so
        let mut s = settings(&dir.join("nope.sock").display().to_string());
        let Outcome::Keep(msg) = process(&s, &dir, &f).await else {
            panic!()
        };
        assert!(
            msg.starts_with("not scanned: ") && msg.contains("connect to clamd"),
            "{msg}"
        );
        assert!(f.exists());
        // block removes it
        s.on_error = "block".into();
        let Outcome::Rejected(msg) = process(&s, &dir, &f).await else {
            panic!()
        };
        assert!(msg.contains("scan.on_error = block"), "{msg}");
        assert!(!f.exists());
    }

    #[tokio::test]
    async fn too_large_files_are_not_sent_and_clamd_limit_errors_are_handled() {
        let dir = tmp("big");
        let (sock, mut rx) = fake_clamd(&dir, b"INSTREAM size limit exceeded. ERROR\0");
        let f = dir.join("big.bin");
        std::fs::write(&f, vec![0u8; 3 * 1024 * 1024]).unwrap();
        // our own limit: nothing is sent at all
        let mut s = settings(&sock);
        s.max_size_mb = 2;
        assert_eq!(scan_file(&s, &f).await.unwrap(), Verdict::TooLarge);
        assert!(
            rx.try_recv().is_err(),
            "no connection for a file above max_size_mb"
        );
        // clamd's limit answers with the error text
        s.max_size_mb = 10;
        assert_eq!(scan_file(&s, &f).await.unwrap(), Verdict::TooLarge);
        let Outcome::Keep(msg) = process(&s, &dir, &f).await else {
            panic!()
        };
        assert!(msg.contains("larger than the scan limit"), "{msg}");
    }

    #[tokio::test]
    async fn a_silent_clamd_times_out() {
        let dir = tmp("slow");
        let path = dir.join("slow.sock");
        let l = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            let (_s, _) = l.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let f = dir.join("a.bin");
        std::fs::write(&f, b"x").unwrap();
        let mut s = settings(&path.display().to_string());
        s.timeout_secs = 1;
        let t = std::time::Instant::now();
        let e = scan_file(&s, &f).await.unwrap_err();
        assert!(e.to_string().contains("timed out"), "{e:#}");
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn tcp_mode_works_like_the_socket() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut cmd = [0u8; 10];
            s.read_exact(&mut cmd).await.unwrap();
            loop {
                let mut len = [0u8; 4];
                s.read_exact(&mut len).await.unwrap();
                let n = u32::from_be_bytes(len) as usize;
                if n == 0 {
                    break;
                }
                let mut c = vec![0u8; n];
                s.read_exact(&mut c).await.unwrap();
            }
            s.write_all(b"stream: Some.Virus FOUND\0").await.unwrap();
        });
        let dir = tmp("tcp");
        let f = dir.join("a.bin");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(
            scan_file(&settings(&addr), &f).await.unwrap(),
            Verdict::Infected("Some.Virus".into())
        );
    }

    /// Needs `testenv/clamd.sh start`: real clamd, real EICAR test string (assembled at runtime).
    #[tokio::test]
    #[ignore]
    async fn live_clamd_detects_the_eicar_test_file() {
        let sock = concat!(env!("CARGO_MANIFEST_DIR"), "/testenv/.clamd/clamd.sock");
        let dir = tmp("live");
        let eicar = [
            "X5O!P%@AP[4\\PZX54(P^)7CC)7}$",
            "EICAR-STANDARD-ANTIVIRUS-TEST-FILE!",
            "$H+H*",
        ]
        .concat();
        let (bad, good) = (dir.join("eicar.txt"), dir.join("hello.txt"));
        std::fs::write(&bad, eicar).unwrap();
        std::fs::write(&good, b"hello world").unwrap();
        let s = settings(sock);
        let Verdict::Infected(sig) = scan_file(&s, &bad).await.unwrap() else {
            panic!("EICAR not detected")
        };
        assert!(sig.to_lowercase().contains("eicar"), "{sig}");
        assert_eq!(scan_file(&s, &good).await.unwrap(), Verdict::Clean);
        assert_eq!(
            process(&s, &dir, &good).await,
            Outcome::Keep("clean".into())
        );
        assert!(matches!(
            process(&s, &dir, &bad).await,
            Outcome::Rejected(_)
        ));
        assert!(!bad.exists());
    }
}
