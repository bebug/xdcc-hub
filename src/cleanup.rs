//! Removes old files from the download directory (the "cache" of finished downloads).
//!
//! The download directory is treated as app-owned cache: every regular file directly inside it
//! that has not been modified for `max_age` is deleted. Sub-directories, symlinks and dot files
//! are never touched.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Delete regular, non-hidden files directly in `dir` whose last modification is older than
/// `max_age`. With `keep_part` `*.part` files are left alone (a transfer is in progress).
/// Returns the removed paths; errors on single files are logged and skipped.
pub fn sweep(dir: &Path, max_age: Duration, now: SystemTime, keep_part: bool) -> Vec<PathBuf> {
    let mut removed = vec![];
    let Ok(rd) = std::fs::read_dir(dir) else {
        return removed; // directory does not exist yet: nothing to do
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || (keep_part && name.ends_with(".part")) {
            continue;
        }
        // symlink_metadata: never follow links out of the directory
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(age) = meta
            .modified()
            .map_err(|_| ())
            .and_then(|m| now.duration_since(m).map_err(|_| ()))
        else {
            continue; // mtime in the future or unavailable: keep
        };
        if age > max_age {
            match std::fs::remove_file(&path) {
                Ok(()) => removed.push(path),
                Err(e) => tracing::warn!(file = %path.display(), "cleanup: cannot remove: {e}"),
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("xh-clean-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn aged(path: &Path, age: Duration) {
        let f = File::options().write(true).open(path).unwrap();
        f.set_modified(SystemTime::now() - age).unwrap();
    }

    #[test]
    fn removes_only_old_regular_files() {
        let d = tmp("old");
        for n in ["old.bin", "fresh.bin", ".hidden", "old.part"] {
            fs::write(d.join(n), "x").unwrap();
        }
        fs::create_dir(d.join("sub")).unwrap();
        fs::write(d.join("sub/inner.bin"), "x").unwrap();
        aged(&d.join("old.bin"), Duration::from_secs(7200));
        aged(&d.join(".hidden"), Duration::from_secs(7200));
        aged(&d.join("old.part"), Duration::from_secs(7200));
        aged(&d.join("sub/inner.bin"), Duration::from_secs(7200));
        std::os::unix::fs::symlink(d.join("fresh.bin"), d.join("link")).unwrap();

        let gone = sweep(&d, Duration::from_secs(3600), SystemTime::now(), true);
        let mut names: Vec<_> = gone
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["old.bin"],
            "old.part kept while a transfer runs"
        );
        assert!(d.join("fresh.bin").exists());
        assert!(d.join(".hidden").exists(), "dot files are never touched");
        assert!(d.join("sub/inner.bin").exists(), "no recursion");
        assert!(d.join("link").exists());

        // nothing running anymore: the stale .part goes too
        let gone = sweep(&d, Duration::from_secs(3600), SystemTime::now(), false);
        assert_eq!(gone.len(), 1);
        assert!(!d.join("old.part").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn exactly_the_limit_and_missing_dir_are_fine() {
        let d = tmp("edge");
        fs::write(d.join("a.bin"), "x").unwrap();
        aged(&d.join("a.bin"), Duration::from_secs(3500));
        assert!(sweep(&d, Duration::from_secs(3600), SystemTime::now(), false).is_empty());
        assert!(
            sweep(
                &d.join("nope"),
                Duration::from_secs(1),
                SystemTime::now(),
                false
            )
            .is_empty()
        );
        // a file dated in the future is kept
        let f = File::options().write(true).open(d.join("a.bin")).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(600))
            .unwrap();
        assert!(sweep(&d, Duration::from_secs(1), SystemTime::now(), false).is_empty());
        let _ = fs::remove_dir_all(&d);
    }
}
