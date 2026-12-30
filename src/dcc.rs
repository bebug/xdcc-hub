//! DCC SEND offer parsing (CTCP payload) and filename sanitising.

use anyhow::{Context, Result, bail};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DccSend {
    pub filename: String,
    pub ip: IpAddr,
    /// 0 means passive/reverse DCC (a `token` is then present).
    pub port: u16,
    pub size: u64,
    pub token: Option<String>,
}

impl DccSend {
    pub fn is_passive(&self) -> bool {
        self.port == 0
    }
}

/// Extract the CTCP payload from a PRIVMSG/NOTICE text (`\x01...\x01`).
pub fn ctcp_payload(text: &str) -> Option<&str> {
    let t = text.strip_prefix('\x01')?;
    Some(t.strip_suffix('\x01').unwrap_or(t))
}

/// Parse `DCC SEND <file> <ip> <port> [<size>] [<token>]`. The IP is a decimal u32 (network order
/// as integer); dotted or IPv6 text is accepted too. Quoted filenames may contain spaces.
pub fn parse_dcc_send(payload: &str) -> Option<DccSend> {
    let rest = payload.trim().strip_prefix("DCC")?.trim_start();
    let rest = strip_word_ci(rest, "SEND")?.trim_start();
    let (filename, rest) = if let Some(q) = rest.strip_prefix('"') {
        let (name, tail) = q.split_once('"')?;
        (name.to_string(), tail)
    } else {
        let (name, tail) = rest.split_once(' ')?;
        (name.to_string(), tail)
    };
    let mut it = rest.split_whitespace();
    let ip = parse_ip(it.next()?)?;
    let port: u16 = it.next()?.parse().ok()?;
    let size: u64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let token = it.next().map(str::to_string);
    let filename = sanitize_filename(&filename)?;
    Some(DccSend {
        filename,
        ip,
        port,
        size,
        token,
    })
}

fn strip_word_ci<'a>(s: &'a str, w: &str) -> Option<&'a str> {
    let head = s.get(..w.len())?;
    head.eq_ignore_ascii_case(w).then(|| &s[w.len()..])
}

fn parse_ip(s: &str) -> Option<IpAddr> {
    if let Ok(n) = s.parse::<u32>() {
        return Some(IpAddr::V4(Ipv4Addr::from(n)));
    }
    s.parse().ok()
}

/// Reduce an offered name to a safe single path component (no dirs, no `..`, no NUL).
pub fn sanitize_filename(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        // not allowed in Windows file names (':' would even write a hidden stream of another file)
        .map(|c| {
            if cfg!(windows) && ":*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean
        .trim()
        .trim_start_matches('.')
        .trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return None;
    }
    let mut clean = truncate_name(clean, MAX_NAME_BYTES);
    // Windows device names (CON, NUL, COM1 ...) are unusable there, even with an extension
    let stem = clean.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        clean.insert(0, '_');
    }
    Some(clean)
}

/// Longest name we create: 255 bytes (ext4 limit) minus ".part" and a " (999)" counter.
const MAX_NAME_BYTES: usize = 255 - 5 - 6;

/// Format characters that change how a name is displayed without being visible: bidi overrides
/// (U+202E "evil\u{202E}gpj.exe" shows as "evilexe.jpg"), zero-width characters, joiners,
/// invisible operators, BOM, soft hyphen and the tag block.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}'
        | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E007F}'
        | '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}')
}

/// Cut `name` to at most `max` bytes on a character boundary, keeping the extension.
fn truncate_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut cut = max.saturating_sub(ext.len());
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{ext}", &stem[..cut])
}

/// Download progress snapshot (`total` is 0 if the sender didn't announce a size).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub received: u64,
    pub total: u64,
    /// The partial file while the transfer runs (for playback of a growing file).
    pub part: Option<std::sync::Arc<PathBuf>>,
}

/// `DCC ACCEPT <file> <port> <position> [<token>]`: the bot agrees to resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DccAccept {
    pub filename: String,
    pub port: u16,
    pub position: u64,
    pub token: Option<String>,
}

pub fn parse_dcc_accept(payload: &str) -> Option<DccAccept> {
    let rest = payload.trim().strip_prefix("DCC")?.trim_start();
    let rest = strip_word_ci(rest, "ACCEPT")?.trim_start();
    let (filename, rest) = if let Some(q) = rest.strip_prefix('"') {
        let (name, tail) = q.split_once('"')?;
        (name.to_string(), tail)
    } else {
        let (name, tail) = rest.split_once(' ')?;
        (name.to_string(), tail)
    };
    let mut it = rest.split_whitespace();
    let port: u16 = it.next()?.parse().ok()?;
    let position: u64 = it.next()?.parse().ok()?;
    let token = it.next().map(str::to_string);
    Some(DccAccept {
        filename: sanitize_filename(&filename)?,
        port,
        position,
        token,
    })
}

/// The CTCP text asking the bot to continue at `pos` (passive offers: port 0 and the bot's token).
pub fn resume_request(offer: &DccSend, pos: u64) -> String {
    let name = if offer.filename.contains(' ') {
        format!("\"{}\"", offer.filename)
    } else {
        offer.filename.clone()
    };
    match &offer.token {
        Some(t) => format!("\x01DCC RESUME {name} {} {pos} {t}\x01", offer.port),
        None => format!("\x01DCC RESUME {name} {} {pos}\x01", offer.port),
    }
}

/// Does `a` answer a resume request for `offer` at `pos`?
pub fn accept_matches(a: &DccAccept, offer: &DccSend, pos: u64) -> bool {
    a.filename.eq_ignore_ascii_case(&offer.filename)
        && a.position == pos
        && a.port == offer.port
        && a.token == offer.token
}

/// Partial files that are being written right now (resuming one of those would corrupt it).
fn active_parts() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    static ACTIVE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    ACTIVE.get_or_init(Default::default)
}

/// Marks a part file as in use until dropped.
struct PartClaim(PathBuf);

impl PartClaim {
    fn new(path: &Path) -> Option<Self> {
        active_parts()
            .lock()
            .unwrap()
            .insert(path.to_path_buf())
            .then(|| Self(path.to_path_buf()))
    }
}

impl Drop for PartClaim {
    fn drop(&mut self) {
        active_parts().lock().unwrap().remove(&self.0);
    }
}

/// A left-over `<name>.part` (not in use, smaller than the announced size, and the final name
/// still free) that a transfer can continue; returns its length.
pub fn find_resumable(dir: &Path, offer: &DccSend) -> Option<u64> {
    if offer.size == 0 {
        return None;
    }
    let part = dir.join(format!("{}.part", offer.filename));
    if active_parts().lock().unwrap().contains(&part) || dir.join(&offer.filename).exists() {
        return None;
    }
    let meta = std::fs::symlink_metadata(&part).ok()?;
    (meta.is_file() && meta.len() > 0 && meta.len() < offer.size).then_some(meta.len())
}

/// Safety limits for one transfer (see the security notes: S1 SSRF, S2 limits, S3 overwrite).
#[derive(Debug, Clone)]
pub struct DccLimits {
    /// Allow DCC offers that point to loopback/private/link-local addresses (testbed only).
    pub allow_private: bool,
    /// Largest file accepted, announced or not (bytes).
    pub max_file_size: u64,
    /// TCP connect timeout for active DCC.
    pub connect_timeout: Duration,
    /// A transfer is aborted when no data arrives for this long.
    pub idle_timeout: Duration,
    /// Refuse offers whose file name looks like an executable (`download.risky_files = block`).
    pub block_risky: bool,
    /// Try `DCC RESUME` when a partial file of the same name is left over.
    pub resume: bool,
    /// How long to wait for the bot's `DCC ACCEPT` before downloading from the start instead.
    pub resume_wait: Duration,
    /// Set while the app shuts down: aborted transfers keep their `.part` file (resumable) instead of
    /// deleting it. Shared by all clones of the limits.
    pub keep_parts: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Default for DccLimits {
    fn default() -> Self {
        Self {
            allow_private: false,
            max_file_size: 20 * 1024 * 1024 * 1024,
            connect_timeout: Duration::from_secs(20),
            idle_timeout: Duration::from_secs(60),
            block_risky: false,
            resume: true,
            resume_wait: Duration::from_secs(10),
            keep_parts: Default::default(),
        }
    }
}

/// Everything `fetch_pack` needs besides the request itself.
#[derive(Debug, Clone)]
pub struct DccOpts {
    pub passive: PassiveCfg,
    pub limits: DccLimits,
}

/// Is `ip` a public unicast address we may connect to? Rejects loopback, private (RFC 1918, ULA),
/// link-local (incl. cloud metadata services), CGNAT, multicast, broadcast,
/// unspecified, documentation and IPv4-mapped IPv6 forms of those.
pub fn ip_is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_documentation()
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10 CGNAT
                || o[0] == 0
                || o[0] >= 240) // reserved
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return ip_is_public(IpAddr::V4(v4));
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local())
        }
    }
}

/// Refuse offers before any connection is made.
pub fn check_offer(offer: &DccSend, limits: &DccLimits) -> Result<()> {
    if offer.size > limits.max_file_size {
        bail!(
            "file is too large: {} bytes announced, limit is {} (download.max_file_size_mb)",
            offer.size,
            limits.max_file_size
        );
    }
    if limits.block_risky
        && let Some(why) = crate::risk::risk(&offer.filename)
    {
        bail!(
            "blocked: {} - {why} (download.risky_files = block)",
            offer.filename
        );
    }
    if !offer.is_passive() && !limits.allow_private && !ip_is_public(offer.ip) {
        bail!(
            "refusing DCC offer to non-public address {} (download.allow_private_dcc to override)",
            offer.ip
        );
    }
    Ok(())
}

/// Active DCC download: connect to the sender, stream to `<dir>/<name>.part`, send 32-bit
/// big-endian ACKs of the (wrapping) byte count, rename on completion. Returns the final path.
pub async fn download(
    offer: &DccSend,
    dir: &Path,
    progress: &watch::Sender<Progress>,
    limits: &DccLimits,
    resume: Option<u64>,
) -> Result<PathBuf> {
    if offer.is_passive() {
        bail!("passive offer: use download_passive");
    }
    check_offer(offer, limits)?;
    let stream = tokio::time::timeout(
        limits.connect_timeout,
        TcpStream::connect(SocketAddr::new(offer.ip, offer.port)),
    )
    .await
    .map_err(|_| {
        anyhow::anyhow!(
            "DCC connect to {}:{} timed out after {} s",
            offer.ip,
            offer.port,
            limits.connect_timeout.as_secs()
        )
    })?
    .context("DCC connect")?;
    receive(stream, offer, dir, progress, limits, resume).await
}

/// Passive (reverse) DCC: we listen, the bot connects to us. Accepts exactly ONE connection
/// within `accept_timeout`, then receives like an active transfer.
pub async fn download_passive(
    offer: &DccSend,
    listener: tokio::net::TcpListener,
    accept_timeout: Duration,
    dir: &Path,
    progress: &watch::Sender<Progress>,
    limits: &DccLimits,
    resume: Option<u64>,
) -> Result<PathBuf> {
    check_offer(offer, limits)?;
    let (stream, peer) = tokio::time::timeout(accept_timeout, listener.accept())
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "the bot did not connect to our port within {} s (port forwarding / passive_ip correct?)",
                accept_timeout.as_secs()
            )
        })?
        .context("accept passive DCC connection")?;
    drop(listener); // one connection only
    tracing::info!(%peer, "passive DCC connection");
    receive(stream, offer, dir, progress, limits, resume).await
}

/// `name`, then `name (1)`, `name (2)` ... (the counter goes before the extension).
fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}

/// Exclusively create `<name>.part`; never touches an existing file or part file (S3).
/// Returns the open part file with its part path and the final path it will get.
async fn create_unique(dir: &Path, name: &str) -> Result<(File, PathBuf, PathBuf)> {
    for n in 0..1000 {
        let cand = numbered(name, n);
        let fin = dir.join(&cand);
        if tokio::fs::try_exists(&fin).await.unwrap_or(true) {
            continue;
        }
        let part = dir.join(format!("{cand}.part"));
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o644); // never executable
        match opts.open(&part).await {
            Ok(f) => return Ok((f, part, fin)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("create {}", part.display())),
        }
    }
    bail!("too many files named like {name} in the download directory")
}

/// Move `part` to `fin` without ever replacing an existing file: hard link (fails if `fin`
/// exists) then remove the part file; filesystems without hard links fall back to rename.
async fn publish(part: &Path, fin: &Path) -> Result<()> {
    match tokio::fs::hard_link(part, fin).await {
        Ok(()) => {
            tokio::fs::remove_file(part).await?;
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!(
                "{} appeared during the transfer; not overwriting it",
                fin.display()
            )
        }
        Err(_) => {
            tokio::fs::rename(part, fin).await?;
            Ok(())
        }
    }
}

/// Deletes the partial file on drop unless disarmed (set to `None`).
struct PartGuard(
    Option<PathBuf>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
);

impl Drop for PartGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take()
            && !self.1.load(std::sync::atomic::Ordering::SeqCst)
        {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Open the existing partial file for appending; it must still have exactly `pos` bytes.
async fn open_resume(
    dir: &Path,
    name: &str,
    pos: u64,
) -> Result<(File, PathBuf, PathBuf, PartClaim)> {
    let part = dir.join(format!("{name}.part"));
    let claim = PartClaim::new(&part).context("the partial file is in use by another transfer")?;
    let len = tokio::fs::metadata(&part).await?.len();
    if len != pos {
        bail!("partial file changed: {len} bytes instead of {pos}");
    }
    let fin = dir.join(name);
    if tokio::fs::try_exists(&fin).await.unwrap_or(true) {
        bail!("{} exists already; not resuming into it", fin.display());
    }
    let f = tokio::fs::OpenOptions::new()
        .append(true)
        .open(&part)
        .await?;
    Ok((f, part, fin, claim))
}

/// Keep what was received so far (a later transfer can resume it) instead of deleting it.
async fn keep_part(file: &mut File, guard: &mut PartGuard, received: u64) {
    let _ = file.flush().await;
    if received > 0 {
        guard.0 = None;
    }
}

async fn receive(
    mut stream: TcpStream,
    offer: &DccSend,
    dir: &Path,
    progress: &watch::Sender<Progress>,
    limits: &DccLimits,
    resume: Option<u64>,
) -> Result<PathBuf> {
    tokio::fs::create_dir_all(dir).await?;
    let (mut file, part_path, final_path, _claim, mut received) = match resume {
        Some(pos) => {
            let (f, p, fin, c) = open_resume(dir, &offer.filename, pos).await?;
            tracing::info!(file = %offer.filename, pos, "resuming partial download");
            (f, p, fin, c, pos)
        }
        None => {
            let (f, p, fin) = create_unique(dir, &offer.filename).await?;
            let claim = PartClaim::new(&p).context("part file already in use")?;
            (f, p, fin, claim, 0)
        }
    };
    // A cancelled task (dropped future) or a hard error removes the part file; a broken
    // connection keeps it (see `keep_part`) so that the next attempt can resume.
    let mut guard = PartGuard(Some(part_path.clone()), limits.keep_parts.clone());
    let mut buf = vec![0u8; 64 * 1024];
    let part_arc = std::sync::Arc::new(part_path.clone());
    let _ = progress.send(Progress {
        received,
        total: offer.size,
        part: Some(part_arc.clone()),
    });
    while offer.size == 0 || received < offer.size {
        let n = match tokio::time::timeout(limits.idle_timeout, stream.read(&mut buf)).await {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => {
                keep_part(&mut file, &mut guard, received).await;
                return Err(e).context("DCC connection broken");
            }
            Err(_) => {
                keep_part(&mut file, &mut guard, received).await;
                bail!(
                    "transfer stalled: no data for {} s ({received} bytes received)",
                    limits.idle_timeout.as_secs()
                );
            }
        };
        if n == 0 {
            break;
        }
        received += n as u64;
        // S2: also when the sender announced no (or a false) size
        if received > limits.max_file_size {
            bail!(
                "file exceeds the limit of {} bytes (download.max_file_size_mb)",
                limits.max_file_size
            );
        }
        file.write_all(&buf[..n]).await?;
        // ACK failures after the sender is done are harmless; ignore them.
        let _ = stream.write_all(&(received as u32).to_be_bytes()).await;
        let _ = progress.send(Progress {
            received,
            total: offer.size,
            part: Some(part_arc.clone()),
        });
    }
    file.flush().await?;
    if offer.size != 0 && received != offer.size {
        keep_part(&mut file, &mut guard, received).await;
        bail!("incomplete transfer: {received} of {} bytes", offer.size);
    }
    drop(file);
    publish(&part_path, &final_path).await?;
    guard.0 = None;
    Ok(final_path)
}

/// Where to listen for passive DCC and which address to tell the bot.
#[derive(Debug, Clone)]
pub struct PassiveCfg {
    /// Our public IPv4 as the bot must reach it. `None` = passive DCC unavailable.
    pub ip: Option<Ipv4Addr>,
    pub ports: std::ops::RangeInclusive<u16>,
    pub accept_timeout: Duration,
}

/// Listen on the first free port of `ports` (all interfaces).
pub async fn bind_in_range(
    ports: &std::ops::RangeInclusive<u16>,
) -> Result<tokio::net::TcpListener> {
    for p in ports.clone() {
        if let Ok(l) = tokio::net::TcpListener::bind(("0.0.0.0", p)).await {
            return Ok(l);
        }
    }
    bail!(
        "no free port in download.passive_ports ({}-{})",
        ports.start(),
        ports.end()
    )
}

/// Our answer to a passive offer: the same DCC SEND with our address, port and the bot's token.
pub fn passive_reply(bot: &str, offer: &DccSend, ip: Ipv4Addr, port: u16) -> crate::irc::Message {
    let name = if offer.filename.contains(' ') {
        format!("\"{}\"", offer.filename)
    } else {
        offer.filename.clone()
    };
    let token = offer.token.as_deref().unwrap_or("0");
    let text = format!(
        "\x01DCC SEND {name} {} {port} {} {token}\x01",
        u32::from(ip),
        offer.size
    );
    crate::irc::Message::new("PRIVMSG", &[bot, &text])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("xdcc-hub-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// Test bots run on 127.0.0.1, so private addresses must be allowed.
    fn lax() -> DccLimits {
        DccLimits {
            allow_private: true,
            ..Default::default()
        }
    }

    fn offer(port: u16, name: &str, size: u64) -> DccSend {
        DccSend {
            filename: name.into(),
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
            size,
            token: None,
        }
    }

    #[tokio::test]
    async fn downloads_and_acks() {
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let sent = data.clone();
        let srv = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(&sent).await.unwrap();
            // Read ACKs until the last one equals the total length (u32 BE).
            let mut acc = Vec::new();
            let mut b = [0u8; 4096];
            loop {
                let n = s.read(&mut b).await.unwrap();
                if n == 0 {
                    break;
                }
                acc.extend_from_slice(&b[..n]);
                let k = acc.len() - acc.len() % 4;
                if k >= 4 {
                    let last = u32::from_be_bytes(acc[k - 4..k].try_into().unwrap());
                    if last as usize == sent.len() {
                        return last;
                    }
                }
            }
            0
        });
        let dir = tmpdir("dl");
        let (tx, rx) = watch::channel(Progress::default());
        let p = download(
            &offer(port, "f.bin", data.len() as u64),
            &dir,
            &tx,
            &lax(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), data);
        assert_eq!(
            *rx.borrow(),
            Progress {
                received: 200_000,
                total: 200_000,
                part: rx.borrow().part.clone(),
            }
        );
        assert_eq!(srv.await.unwrap(), 200_000);
        assert!(!dir.join("f.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn incomplete_transfer_fails() {
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(&[1u8; 10]).await.unwrap();
        });
        let dir = tmpdir("inc");
        let (tx, _rx) = watch::channel(Progress::default());
        assert!(
            download(&offer(port, "x.bin", 100), &dir, &tx, &lax(), None)
                .await
                .is_err()
        );
        assert!(!dir.join("x.bin").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn aborted_download_removes_part_file() {
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(&[1u8; 1000]).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });
        let dir = tmpdir("abort");
        let (tx, mut rx) = watch::channel(Progress::default());
        let d2 = dir.clone();
        let h = tokio::spawn(async move {
            download(&offer(port, "a.bin", 5000), &d2, &tx, &lax(), None).await
        });
        while rx.borrow_and_update().received < 1000 {
            rx.changed().await.unwrap();
        }
        assert!(dir.join("a.bin.part").exists());
        h.abort();
        let _ = h.await;
        assert!(!dir.join("a.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_u32_ip() {
        let d = parse_dcc_send("DCC SEND Big.Buck.mkv 2130706433 40000 24000000").unwrap();
        assert_eq!(d.ip, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(d.port, 40000);
        assert_eq!(d.size, 24_000_000);
        assert_eq!(d.filename, "Big.Buck.mkv");
        assert!(!d.is_passive());
    }

    #[test]
    fn parses_quoted_and_passive() {
        let d = parse_dcc_send("DCC SEND \"My File.mkv\" 3232235777 0 100 tok42").unwrap();
        assert_eq!(d.filename, "My File.mkv");
        assert_eq!(d.ip.to_string(), "192.168.1.1");
        assert!(d.is_passive());
        assert_eq!(d.token.as_deref(), Some("tok42"));
    }

    #[test]
    fn invisible_and_overlong_names_are_cleaned() {
        assert_eq!(
            sanitize_filename("evil\u{202E}gpj.exe").as_deref(),
            Some("evilgpj.exe")
        );
        assert_eq!(
            sanitize_filename("a\u{200B}b\u{200D}c\u{FEFF}.mkv").as_deref(),
            Some("abc.mkv")
        );
        assert_eq!(
            sanitize_filename("x\u{2066}y\u{2069}.txt").as_deref(),
            Some("xy.txt")
        );
        assert_eq!(
            sanitize_filename("tag\u{E0041}.bin").as_deref(),
            Some("tag.bin")
        );
        // trailing dots/spaces are dropped, reserved device names get a prefix
        assert_eq!(sanitize_filename("name. . ").as_deref(), Some("name"));
        assert_eq!(sanitize_filename("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(sanitize_filename("com3").as_deref(), Some("_com3"));
        assert_eq!(sanitize_filename("COM0.txt").as_deref(), Some("COM0.txt"));
        assert_eq!(
            sanitize_filename("console.txt").as_deref(),
            Some("console.txt")
        );
        assert_eq!(sanitize_filename("\u{202E}\u{200B}"), None);
        // length: a 400 byte name keeps its extension and stays within the limit incl. ".part" + counter
        let long = format!("{}.mkv", "x".repeat(400));
        let n = sanitize_filename(&long).unwrap();
        assert!(
            n.ends_with(".mkv") && n.len() + ".part".len() + " (999)".len() <= 255,
            "{}",
            n.len()
        );
        // multi-byte characters are never split
        let uni = format!("{}.mp4", "ä".repeat(200));
        let n = sanitize_filename(&uni).unwrap();
        assert!(n.is_char_boundary(n.len()) && n.len() <= 244 && n.ends_with(".mp4"));
        assert_eq!(n.chars().filter(|c| *c != 'ä').collect::<String>(), ".mp4");
    }

    #[test]
    fn rejects_garbage_and_traversal() {
        assert!(parse_dcc_send("DCC CHAT chat 1 2").is_none());
        assert!(parse_dcc_send("DCC SEND f notanip 1 2").is_none());
        let d = parse_dcc_send("DCC SEND ../../etc/passwd 2130706433 1 2").unwrap();
        assert_eq!(d.filename, "passwd");
        assert!(sanitize_filename("..").is_none());
    }

    #[test]
    fn extracts_ctcp() {
        assert_eq!(
            ctcp_payload("\x01DCC SEND a 1 2 3\x01"),
            Some("DCC SEND a 1 2 3")
        );
        assert_eq!(ctcp_payload("plain"), None);
    }

    #[test]
    fn public_and_non_public_addresses() {
        let ip = |s: &str| ip_is_public(s.parse().unwrap());
        // link-local block, built from octets (x.y.z.w) instead of a literal
        let link_local = Ipv4Addr::new(169, 254, 1, 1).to_string();
        for bad in [
            "127.0.0.1",
            "127.5.5.5",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.8",
            &link_local,
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "100.64.0.1",
            "192.0.2.1",
            "240.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!ip(bad), "{bad} must be refused");
        }
        for good in [
            "8.8.8.8",
            "93.184.216.34",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
        ] {
            assert!(ip(good), "{good} must be allowed");
        }
    }

    #[tokio::test]
    async fn offers_to_private_addresses_are_refused_without_connecting() {
        // a listener that would notice any connection attempt
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, _rx) = watch::channel(Progress::default());
        for ip in ["127.0.0.1", "10.0.0.5", "169.254.7.7", "192.168.1.1"] {
            let mut o = offer(port, "f.bin", 10);
            o.ip = ip.parse().unwrap();
            let e = download(&o, &tmpdir("ssrf"), &tx, &DccLimits::default(), None)
                .await
                .unwrap_err();
            assert!(e.to_string().contains("non-public"), "{ip}: {e:#}");
        }
        let accepted = tokio::time::timeout(Duration::from_millis(200), l.accept()).await;
        assert!(accepted.is_err(), "no connection may be attempted");
    }

    #[test]
    fn risky_files_are_blocked_only_in_block_mode() {
        let o = offer(1, "film.mp4.exe", 10);
        assert!(check_offer(&o, &lax()).is_ok(), "warn mode lets it through");
        let strict = DccLimits {
            block_risky: true,
            allow_private: true,
            ..Default::default()
        };
        let e = check_offer(&o, &strict).unwrap_err().to_string();
        assert!(
            e.contains("blocked") && e.contains("double extension"),
            "{e}"
        );
        assert!(check_offer(&offer(1, "film.mkv", 10), &strict).is_ok());
    }

    #[tokio::test]
    async fn downloaded_files_are_never_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmpdir("mode");
        let (tx, _rx) = watch::channel(Progress::default());
        let port = sender(100, false).await;
        let p = download(&offer(port, "tool.sh", 100), &dir, &tx, &lax(), None)
            .await
            .unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o111,
            0,
            "no execute bit"
        );
    }

    #[tokio::test]
    async fn too_large_announced_size_is_refused_before_connecting() {
        let (tx, _rx) = watch::channel(Progress::default());
        let limits = DccLimits {
            allow_private: true,
            max_file_size: 1000,
            ..Default::default()
        };
        let e = download(
            &offer(1, "big.bin", 1001),
            &tmpdir("big"),
            &tx,
            &limits,
            None,
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("too large"), "{e:#}");
    }

    /// Sender that sends `actual` bytes and then keeps the connection open (`hold`) or closes it.
    async fn sender(actual: usize, hold: bool) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let chunk = vec![1u8; 4096];
            let mut left = actual;
            while left > 0 {
                let n = left.min(chunk.len());
                if s.write_all(&chunk[..n]).await.is_err() {
                    return;
                }
                left -= n;
            }
            if hold {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        port
    }

    #[tokio::test]
    async fn unannounced_size_is_capped_while_receiving() {
        let port = sender(50_000, false).await;
        let (tx, _rx) = watch::channel(Progress::default());
        let dir = tmpdir("cap");
        let limits = DccLimits {
            allow_private: true,
            max_file_size: 10_000,
            ..Default::default()
        };
        let e = download(&offer(port, "u.bin", 0), &dir, &tx, &limits, None)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("exceeds the limit"), "{e:#}");
        assert!(!dir.join("u.bin.part").exists(), "partial file removed");
        assert!(!dir.join("u.bin").exists());
    }

    #[tokio::test]
    async fn stalled_transfer_times_out_and_keeps_the_part_for_resume() {
        let port = sender(1000, true).await; // 1000 of 5000 bytes, then silence
        let (tx, _rx) = watch::channel(Progress::default());
        let dir = tmpdir("idle");
        let limits = DccLimits {
            allow_private: true,
            idle_timeout: Duration::from_millis(400),
            ..Default::default()
        };
        let o = offer(port, "s.bin", 5000);
        let e = download(&o, &dir, &tx, &limits, None).await.unwrap_err();
        assert!(e.to_string().contains("stalled"), "{e:#}");
        assert!(!dir.join("s.bin").exists());
        assert_eq!(
            std::fs::metadata(dir.join("s.bin.part")).unwrap().len(),
            1000
        );
        assert_eq!(find_resumable(&dir, &o), Some(1000));
    }

    #[tokio::test]
    async fn connect_timeout_applies() {
        // 192.0.2.1 (TEST-NET-1) never answers; allowed here via allow_private
        let (tx, _rx) = watch::channel(Progress::default());
        let mut o = offer(9, "c.bin", 10);
        o.ip = "192.0.2.1".parse().unwrap();
        let limits = DccLimits {
            allow_private: true,
            connect_timeout: Duration::from_millis(300),
            ..Default::default()
        };
        let t = std::time::Instant::now();
        let e = download(&o, &tmpdir("conn"), &tx, &limits, None)
            .await
            .unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        let m = format!("{e:#}");
        assert!(m.contains("timed out") || m.contains("connect"), "{m}");
    }

    #[test]
    fn numbered_names_keep_the_extension() {
        assert_eq!(numbered("a.mkv", 0), "a.mkv");
        assert_eq!(numbered("a.mkv", 2), "a (2).mkv");
        assert_eq!(numbered("a.tar.gz", 1), "a.tar (1).gz");
        assert_eq!(numbered("noext", 1), "noext (1)");
        assert_eq!(numbered(".hidden", 1), ".hidden (1)");
    }

    #[tokio::test]
    async fn same_name_never_overwrites_an_existing_file() {
        let dir = tmpdir("same");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f.bin"), b"ORIGINAL").unwrap();
        std::fs::write(dir.join("f (1).bin.part"), b"someone elses partial").unwrap();
        let (tx, _rx) = watch::channel(Progress::default());
        let port = sender(300, false).await;
        let p = download(&offer(port, "f.bin", 300), &dir, &tx, &lax(), None)
            .await
            .unwrap();
        assert_eq!(
            p.file_name().unwrap(),
            "f (2).bin",
            "skips the existing file and the foreign .part"
        );
        assert_eq!(std::fs::read(dir.join("f.bin")).unwrap(), b"ORIGINAL");
        assert_eq!(
            std::fs::read(dir.join("f (1).bin.part")).unwrap(),
            b"someone elses partial"
        );
        assert_eq!(std::fs::read(&p).unwrap().len(), 300);
        // two transfers of the same name at the same time get different files
        let (p1, p2) = (sender(100, false).await, sender(100, false).await);
        let (o1, o2, l) = (offer(p1, "g.bin", 100), offer(p2, "g.bin", 100), lax());
        let (a, b) = tokio::join!(
            download(&o1, &dir, &tx, &l, None),
            download(&o2, &dir, &tx, &l, None)
        );
        assert_ne!(a.unwrap(), b.unwrap());
    }

    #[test]
    fn accept_and_resume_messages() {
        let o = DccSend {
            filename: "my file.bin".into(),
            ip: Ipv4Addr::UNSPECIFIED.into(),
            port: 4000,
            size: 9000,
            token: None,
        };
        assert_eq!(
            resume_request(&o, 1234),
            "\x01DCC RESUME \"my file.bin\" 4000 1234\x01"
        );
        let p = DccSend {
            filename: "a.bin".into(),
            port: 0,
            token: Some("77".into()),
            ..o.clone()
        };
        assert_eq!(resume_request(&p, 5), "\x01DCC RESUME a.bin 0 5 77\x01");

        let a = parse_dcc_accept("DCC ACCEPT \"my file.bin\" 4000 1234").unwrap();
        assert_eq!(
            (a.filename.as_str(), a.port, a.position, a.token.clone()),
            ("my file.bin", 4000, 1234, None)
        );
        assert!(accept_matches(&a, &o, 1234));
        assert!(!accept_matches(&a, &o, 1235), "other position");
        let a = parse_dcc_accept("DCC accept a.bin 0 5 77").unwrap();
        assert!(accept_matches(&a, &p, 5));
        assert!(
            !accept_matches(
                &a,
                &DccSend {
                    token: Some("78".into()),
                    ..p.clone()
                },
                5
            ),
            "other token"
        );
        assert!(parse_dcc_accept("DCC SEND a.bin 1 2 3").is_none());
        assert!(parse_dcc_accept("DCC ACCEPT a.bin x 5").is_none());
    }

    #[tokio::test]
    async fn resume_appends_to_the_partial_file() {
        let dir = tmpdir("resume");
        std::fs::create_dir_all(&dir).unwrap();
        let data: Vec<u8> = (0..9000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.join("r.bin.part"), &data[..4000]).unwrap();
        let o = offer(0, "r.bin", 9000);
        assert_eq!(find_resumable(&dir, &o), Some(4000));
        // the sender continues at byte 4000
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let rest = data[4000..].to_vec();
        let srv = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(&rest).await.unwrap();
            let mut acc = vec![];
            let mut b = [0u8; 256];
            while let Ok(n) = s.read(&mut b).await {
                if n == 0 {
                    break;
                }
                acc.extend_from_slice(&b[..n]);
            }
            // the last ACK counts the whole file, not only the resumed part
            u32::from_be_bytes(acc[acc.len() - 4..].try_into().unwrap())
        });
        let o = offer(port, "r.bin", 9000);
        let (tx, rx) = watch::channel(Progress::default());
        let p = download(&o, &dir, &tx, &lax(), Some(4000)).await.unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), data);
        assert_eq!(rx.borrow().received, 9000);
        assert_eq!(srv.await.unwrap(), 9000);
        assert!(!dir.join("r.bin.part").exists());
    }

    #[tokio::test]
    async fn broken_connection_keeps_the_part_but_cancel_and_hard_errors_remove_it() {
        let (tx, _rx) = watch::channel(Progress::default());
        // 1) sender closes early: incomplete -> part is kept
        let dir = tmpdir("keep");
        let port = sender(2000, false).await;
        let e = download(&offer(port, "k.bin", 5000), &dir, &tx, &lax(), None)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("incomplete"), "{e:#}");
        assert_eq!(
            std::fs::metadata(dir.join("k.bin.part")).unwrap().len(),
            2000
        );
        // 2) nothing received at all: nothing to resume -> removed
        let dir2 = tmpdir("keep0");
        let port = sender(0, false).await;
        assert!(
            download(&offer(port, "z.bin", 5000), &dir2, &tx, &lax(), None)
                .await
                .is_err()
        );
        assert!(!dir2.join("z.bin.part").exists());
        // 3) cancel (task aborted) while data flows slowly: part removed
        let dir3 = tmpdir("cancel");
        let port = sender(1000, true).await;
        let (d3, t3) = (dir3.clone(), tx.clone());
        let task = tokio::spawn(async move {
            let (o, l) = (offer(port, "c.bin", 5000), lax());
            download(&o, &d3, &t3, &l, None).await
        });
        for _ in 0..50 {
            if dir3.join("c.bin.part").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        task.abort();
        let _ = task.await;
        assert!(
            !dir3.join("c.bin.part").exists(),
            "cancelled download leaves no part file"
        );
    }

    /// Shutdown (not a user cancel): the aborted transfer leaves its `.part`, the next start resumes it.
    #[tokio::test]
    async fn shutdown_abort_keeps_the_part_file_for_resume() {
        let (tx, _rx) = watch::channel(Progress::default());
        let dir = tmpdir("shutdown-keep");
        let port = sender(1000, true).await;
        let limits = lax();
        let keep = limits.keep_parts.clone();
        let (d, t) = (dir.clone(), tx.clone());
        let task = tokio::spawn(async move {
            download(&offer(port, "s.bin", 5000), &d, &t, &limits, None).await
        });
        let part = dir.join("s.bin.part");
        for _ in 0..100 {
            if std::fs::metadata(&part).is_ok_and(|m| m.len() >= 1000) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        keep.store(true, std::sync::atomic::Ordering::SeqCst); // what AppState::begin_shutdown does
        task.abort();
        let _ = task.await;
        assert!(part.exists(), "partial file survives a shutdown");
        assert_eq!(find_resumable(&dir, &offer(1, "s.bin", 5000)), Some(1000));
    }

    #[tokio::test]
    async fn a_part_file_in_use_is_not_resumable() {
        let dir = tmpdir("inuse");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("u.bin.part"), vec![1u8; 100]).unwrap();
        let o = offer(1, "u.bin", 1000);
        assert_eq!(find_resumable(&dir, &o), Some(100));
        let claim = PartClaim::new(&dir.join("u.bin.part")).unwrap();
        assert_eq!(
            find_resumable(&dir, &o),
            None,
            "being written by another transfer"
        );
        assert!(open_resume(&dir, "u.bin", 100).await.is_err());
        drop(claim);
        assert_eq!(find_resumable(&dir, &o), Some(100));
        // not resumable: unknown size, part not smaller than the file, final name taken, empty part
        assert_eq!(find_resumable(&dir, &offer(1, "u.bin", 0)), None);
        assert_eq!(find_resumable(&dir, &offer(1, "u.bin", 100)), None);
        std::fs::write(dir.join("u.bin"), b"x").unwrap();
        assert_eq!(find_resumable(&dir, &o), None);
        std::fs::write(dir.join("e.bin.part"), b"").unwrap();
        assert_eq!(find_resumable(&dir, &offer(1, "e.bin", 1000)), None);
        // the partial file changed behind our back
        std::fs::remove_file(dir.join("u.bin")).unwrap();
        assert!(open_resume(&dir, "u.bin", 99).await.is_err());
    }
}
