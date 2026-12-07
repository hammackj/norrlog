//! Replacing a file in one step, and taking turns at it across processes.
//!
//! The exports and the item-id record are written by more than one process:
//! the daemon on its timer, and the one-shot commands (`--bundle-out`,
//! `--record-out`, `--adopt-item-ids`) whenever somebody runs one. Two rules
//! keep them from damaging each other's work.
//!
//! **A staging file is this write's own.** Named for the process and for the
//! write, created with `create_new`, so a second writer can neither truncate
//! it nor rename it into place half-written. A name that is already taken —
//! left by an earlier process that had the same id — is stepped past and
//! never removed: this write did not make it, so it is not this write's to
//! clean up.
//!
//! **A read-modify-write holds a lock.** [`lock_beside`] takes an exclusive
//! lock on a sibling file, so the read, the merge and the rename happen with
//! nobody else in the middle of them. Released when the handle drops, and by
//! the operating system if the process dies holding it.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes this process has staged, so two in one process never share a name.
static WRITES: AtomicU64 = AtomicU64::new(0);

/// How many taken staging names [`replace_file`] steps past before giving up.
const STAGING_TRIES: u32 = 64;

/// Replace `path` with `bytes`: written to a staging sibling this call
/// creates, then renamed over it. A failed write leaves what was there as it
/// was, and removes only the staging file this call created.
pub fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let (mut f, staging) = stage(path)?;
    // From here the staging file is this call's own, and only it is removed
    // if anything below fails.
    let written = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&staging, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    written
}

/// A new, empty staging file beside `path`, and its name.
fn stage(path: &Path) -> std::io::Result<(File, PathBuf)> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut tries = 0;
    loop {
        let staging = dir.join(format!(
            ".{name}.{}.{}.tmp",
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        ));
        match File::options().write(true).create_new(true).open(&staging) {
            Ok(f) => return Ok((f, staging)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < STAGING_TRIES => {
                tries += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Hold an exclusive lock on `<path>.lock`, waiting for any other holder.
///
/// The lock file is never removed: removing it would let a waiter that
/// opened the old one and a newcomer that created a new one both believe
/// they hold the lock.
pub fn lock_beside(path: &Path) -> std::io::Result<File> {
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    let lock = PathBuf::from(name);
    if let Some(dir) = lock.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let f = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)?;
    f.lock()?;
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("norrlogd-files-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A staging name somebody else left is stepped past and left alone,
    /// whatever its shape.
    #[test]
    fn a_taken_staging_name_is_left_alone() {
        let dir = tmpdir("taken");
        let out = dir.join("out.json");
        let pid = std::process::id();
        let next = WRITES.load(Ordering::Relaxed);
        let mut theirs = vec![dir.join(format!(".out.json.{pid}.tmp"))];
        theirs.extend((next..next + 8).map(|n| dir.join(format!(".out.json.{pid}.{n}.tmp"))));
        for p in &theirs {
            std::fs::write(p, b"not mine").unwrap();
        }
        replace_file(&out, b"{}").unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"{}");
        for p in &theirs {
            assert_eq!(std::fs::read(p).unwrap(), b"not mine", "{}", p.display());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A failure removes the staging file this call made, and nothing else.
    #[test]
    fn a_failed_replace_cleans_up_only_its_own() {
        let dir = tmpdir("failed");
        let out = dir.join("blocked");
        std::fs::create_dir_all(out.join("x")).unwrap();
        assert!(replace_file(&out, b"{}").is_err());
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The lock is exclusive between handles, as between processes.
    #[test]
    fn the_lock_is_exclusive() {
        let dir = tmpdir("lock");
        let target = dir.join("skills.json");
        let held = lock_beside(&target).unwrap();
        let other = File::options()
            .read(true)
            .write(true)
            .open(dir.join("skills.json.lock"))
            .unwrap();
        assert!(other.try_lock().is_err(), "taken while held");
        drop(held);
        assert!(other.try_lock().is_ok(), "free once dropped");
        let _ = std::fs::remove_dir_all(dir);
    }
}
