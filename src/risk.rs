//! Executable / risky file types (S8): recognised by extension, including double extensions like
//! `film.mp4.exe`. Only a hint for the UI and an optional block; it is no virus scanner.

/// Extensions that run code (or install it) when opened on a typical desktop or phone.
const RISKY: &[&str] = &[
    "exe", "scr", "bat", "cmd", "com", "pif", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf",
    "wsh", "hta", "jar", "msi", "msp", "lnk", "reg", "dll", "cpl", "apk", "xapk", "sh", "bash",
    "run", "appimage", "dmg", "pkg", "app", "iso", "img", "deb", "rpm", "py", "pyw", "pl",
];

/// Extensions that are normally harmless and make a `name.<media>.<risky>` pair suspicious.
const DECOY: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "mp3", "flac", "wav", "ogg", "m4a", "jpg",
    "jpeg", "png", "gif", "bmp", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "rtf",
    "zip", "rar", "7z", "epub", "srt", "nfo",
];

/// Why a file name looks risky, or `None`. The text is shown to the user.
pub fn risk(name: &str) -> Option<String> {
    let lower = name.trim().trim_end_matches(['.', ' ']).to_lowercase();
    let mut parts = lower.rsplit('.');
    let last = parts.next()?;
    if !lower.contains('.') || !RISKY.contains(&last) {
        return None;
    }
    let double = parts.next().is_some_and(|p| DECOY.contains(&p));
    Some(if double {
        format!("double extension: looks like a media file but is an executable (.{last})")
    } else {
        format!("executable file type (.{last})")
    })
}

/// What to do with risky files (`download.risky_files`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskyMode {
    /// Mark them red in the UI and ask before downloading (default).
    Warn,
    /// Refuse the transfer as soon as the bot offers such a file.
    Block,
}

impl RiskyMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "warn" => Some(Self::Warn),
            "block" => Some(Self::Block),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_executables_and_double_extensions() {
        for bad in [
            "setup.exe",
            "SETUP.EXE",
            "run.bat",
            "x.ps1",
            "a.apk",
            "tool.AppImage",
            "p.msi",
            "s.sh",
            "film.mp4.exe",
            "Movie.2020.1080p.mkv.scr",
            "doc.pdf.js",
            "x.lnk",
            "evil.exe.",
            "evil.exe  ",
        ] {
            assert!(risk(bad).is_some(), "{bad} must be flagged");
        }
        for ok in [
            "film.mkv",
            "song.mp3",
            "archive.rar",
            "a.tar.gz",
            "exe",
            "exe.txt",
            "notes",
            "readme.md",
            "Big.Buck.Bunny.2008.1080p.mkv",
            "book.epub",
        ] {
            assert!(
                risk(ok).is_none(),
                "{ok} must not be flagged: {:?}",
                risk(ok)
            );
        }
        assert!(risk("film.mp4.exe").unwrap().contains("double extension"));
        assert!(risk("setup.exe").unwrap().contains("executable"));
        assert!(!risk("setup.exe").unwrap().contains("double"));
    }

    #[test]
    fn modes_parse() {
        assert_eq!(RiskyMode::parse("warn"), Some(RiskyMode::Warn));
        assert_eq!(RiskyMode::parse("block"), Some(RiskyMode::Block));
        assert_eq!(RiskyMode::parse("off"), None);
    }
}
