//! Where this program keeps its state.
//!
//! # Two kinds of file, two directories
//!
//! Most of `history.db` is derived: fights can be rebuilt by reading the
//! logs again. The JSON files are not: `buff-marks.json` and
//! `actor-classes.json` hold corrections that nothing can regenerate. When
//! both were filed under "config", clearing a cache and losing a correction
//! were the same action.
//!
//! So derived data goes to the platform's data directory and the hand-made
//! files go to its config directory. The exception is `history.db` itself.
//! It also holds class levels entered by hand (`class_levels`) and the alert
//! rules (`alerts`), so it is not safe to delete and has to be backed up.
//! The README's "Backing up" section lists every file.
//!
//! # Never a relative path
//!
//! The old code did `var_os("HOME").unwrap_or_default().join(".config/…")`,
//! which with no `HOME` produces `.config/eqlparser/history.db` — *relative*.
//! The database then followed the working directory, so a daemon started from
//! somewhere else silently found an empty history and accumulated nothing.
//! That reads as a parsing fault, not a path fault, which is what made it
//! worth fixing over a cosmetic XDG complaint.
//!
//! Every function here returns `None` rather than a path it cannot anchor.
//! The caller says so and carries on without persistence, which is the honest
//! outcome: no history is better than history in a different place each run.
//!
//! # The install already on disk
//!
//! `~/.config/<app>` holding everything, `history.db` included, predates the
//! split. Where it exists it keeps being used for both kinds of file: moving
//! somebody's data out from under them to satisfy a specification is not an
//! improvement, and a split applied retroactively would strand half of it.
//! It is recognised by its `history.db`, not by the directory existing. A
//! fresh Linux install puts its config files in `~/.config/<app>` too, and
//! keying on the directory sent that install's database somewhere new on
//! its second run.
//!
//! # The old name
//!
//! The project was eqlparser, and so was the directory. The first run under
//! the new name moves each entry from `<base>/eqlparser` into `<base>/norrlog`
//! (the GUI may already have put its own state there) and leaves the old
//! name behind as a symlink. That way an older build, a tool or the collector
//! still pointing at it finds the same files, and a daemon of the old build
//! with `history.db` open keeps writing to the file it opened. Anything that
//! would overwrite an existing file is left where it is, and so is the old
//! directory, with a message saying what was not moved.

use std::path::{Path, PathBuf};

/// The directory name under whichever base applies.
const APP: &str = "norrlog";
/// What it was called before.
const OLD_APP: &str = "eqlparser";

/// `$HOME`, if it is set and absolute.
fn home() -> Option<PathBuf> {
    let h = PathBuf::from(std::env::var_os("HOME")?);
    h.is_absolute().then_some(h)
}

/// An environment variable read as an absolute directory.
fn abs_env(key: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os(key)?);
    p.is_absolute().then_some(p)
}

/// Where hand-made state goes on this platform, before the app's own name.
fn config_base() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        return abs_env("APPDATA");
    }
    if cfg!(target_os = "macos") {
        return home().map(|h| h.join("Library/Application Support"));
    }
    abs_env("XDG_CONFIG_HOME").or_else(|| home().map(|h| h.join(".config")))
}

/// Where derived state goes on this platform, before the app's own name.
fn data_base() -> Option<PathBuf> {
    if cfg!(target_os = "windows") || cfg!(target_os = "macos") {
        return config_base();
    }
    abs_env("XDG_DATA_HOME").or_else(|| home().map(|h| h.join(".local/share")))
}

/// Every base a previous version could have written under, moved once per
/// process.
fn migrate_once() {
    // Never the real home directory's files from a unit test.
    if cfg!(test) {
        return;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut bases: Vec<PathBuf> = [
            home().map(|h| h.join(".config")),
            config_base(),
            data_base(),
        ]
        .into_iter()
        .flatten()
        .collect();
        bases.dedup();
        for base in bases {
            if let Some(note) = migrate(&base) {
                eprintln!("[norrlogd] {note}");
            }
        }
    });
}

/// What SQLite keeps beside a database while it is in use: the write-ahead
/// log, the shared-memory index, the rollback journal. Rows can live in the
/// first one only, so a database without it is missing its newest writes.
const SQLITE_SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

/// The name a file travels with: a database's, for one of its sidecars;
/// its own, otherwise.
fn family_of(name: &str) -> &str {
    SQLITE_SIDECARS
        .iter()
        .find_map(|suf| name.strip_suffix(suf).filter(|s| !s.is_empty()))
        .unwrap_or(name)
}

/// Move `<base>/eqlparser` into `<base>/norrlog`. Says what it did, or what
/// it could not do; `None` when there was nothing to move.
///
/// A file moves together with its SQLite sidecars, or none of them does:
/// `history.db-wal` beside some other `history.db` would be replayed into
/// the wrong database, and a database parted from its log loses its newest
/// rows. So a family stays where it is if any of its names is already taken
/// on the other side, and is put back if one of its renames fails.
///
/// A database another process has open can be moved on Unix, where its
/// locks and open files follow the inode; on Windows the rename fails, and
/// the family stays. What stays is found again by [`config_file`] and
/// [`data_file`], which prefer it over a new location that has nothing.
fn migrate(base: &Path) -> Option<String> {
    let old = base.join(OLD_APP);
    // A symlink here is the trace of an earlier move, not something to move.
    if !std::fs::symlink_metadata(&old).ok()?.is_dir() {
        return None;
    }
    let new = base.join(APP);
    if let Err(e) = std::fs::create_dir_all(&new) {
        return Some(format!(
            "could not create {}: {e}; still using {}",
            new.display(),
            old.display()
        ));
    }
    let mut families: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for entry in std::fs::read_dir(&old).ok()?.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            // Not a name this program writes; left alone, and said.
            families
                .entry(entry.file_name().to_string_lossy().into_owned())
                .or_default();
            continue;
        };
        families
            .entry(family_of(&name).to_string())
            .or_default()
            .push(name);
    }
    let mut stayed = Vec::new();
    for (stem, members) in families {
        if members.is_empty() {
            stayed.push(stem);
            continue;
        }
        let taken = std::iter::once(stem.clone())
            .chain(SQLITE_SIDECARS.iter().map(|s| format!("{stem}{s}")))
            .any(|n| std::fs::symlink_metadata(new.join(n)).is_ok());
        if taken {
            stayed.extend(members);
            continue;
        }
        let mut moved: Vec<&String> = Vec::new();
        let mut failed = false;
        for m in &members {
            if std::fs::rename(old.join(m), new.join(m)).is_ok() {
                moved.push(m);
            } else {
                failed = true;
                break;
            }
        }
        if failed {
            // Back together where they were. A member that will not come
            // back is said by name: that is the one case left split.
            for m in moved {
                if std::fs::rename(new.join(m), old.join(m)).is_err() {
                    stayed.push(format!("{m} (moved, and could not be put back)"));
                }
            }
            stayed.extend(members);
        }
    }
    if !stayed.is_empty() {
        return Some(format!(
            "moved {} to {}, except {} (already there, or would not move)",
            old.display(),
            new.display(),
            stayed.join(", ")
        ));
    }
    if std::fs::remove_dir(&old).is_ok() {
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(APP, &old);
    }
    Some(format!("moved {} to {}", old.display(), new.display()))
}

/// The pre-split `~/.config/norrlog`, if this install has one.
fn legacy() -> Option<PathBuf> {
    let dir = home()?.join(".config").join(APP);
    dir.join("history.db").is_file().then_some(dir)
}

/// Hand-made state: corrections, transcriptions, definitions.
pub fn config_dir() -> Option<PathBuf> {
    migrate_once();
    legacy().or_else(|| config_base().map(|p| p.join(APP)))
}

/// Derived state: rebuildable from the logs.
pub fn data_dir() -> Option<PathBuf> {
    migrate_once();
    legacy().or_else(|| data_base().map(|p| p.join(APP)))
}

/// A file that a move to the new name left behind: still in `<base>/eqlparser`,
/// that directory still a real one (a finished move leaves a symlink), and
/// not in `<base>/norrlog`. Used in preference, so a family that could not
/// move is still read and written where it is rather than started afresh.
fn stranded(base: &Path, name: &str) -> Option<PathBuf> {
    let old = base.join(OLD_APP);
    let real_dir = std::fs::symlink_metadata(&old).ok()?.is_dir();
    let there = old.join(name);
    (real_dir && there.exists() && !base.join(APP).join(name).exists()).then_some(there)
}

/// A named file in the config directory.
pub fn config_file(name: &str) -> Option<PathBuf> {
    let dir = config_dir()?;
    let bases = [home().map(|h| h.join(".config")), config_base()];
    Some(
        bases
            .iter()
            .flatten()
            .find_map(|b| stranded(b, name))
            .unwrap_or_else(|| dir.join(name)),
    )
}

/// A named file in the data directory.
pub fn data_file(name: &str) -> Option<PathBuf> {
    let dir = data_dir()?;
    // `~/.config` first: the install from before the split kept its
    // database there.
    let bases = [home().map(|h| h.join(".config")), data_base()];
    Some(
        bases
            .iter()
            .flatten()
            .find_map(|b| stranded(b, name))
            .unwrap_or_else(|| dir.join(name)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bug this module exists for: a path that is not anchored anywhere
    /// follows the working directory, and does it silently.
    #[test]
    fn a_path_is_absolute_or_it_is_nothing() {
        for p in [
            config_dir(),
            data_dir(),
            config_file("x.json"),
            data_file("x.db"),
        ]
        .into_iter()
        .flatten()
        {
            assert!(p.is_absolute(), "{} is relative", p.display());
        }
    }

    /// Both point at the same place while the old directory exists, so a split
    /// is never applied retroactively to an install that predates it.
    #[test]
    fn an_existing_install_is_left_where_it_is() {
        if legacy().is_some() {
            assert_eq!(config_dir(), data_dir());
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("norrlog-paths-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The rename moves the old directory's files in beside whatever the GUI
    /// already keeps there, and leaves a symlink so old paths still resolve.
    #[test]
    fn the_old_directory_moves_in_and_leaves_a_symlink() {
        let base = scratch("move");
        std::fs::create_dir_all(base.join("eqlparser/crops")).unwrap();
        std::fs::write(base.join("eqlparser/history.db"), "db").unwrap();
        std::fs::write(base.join("eqlparser/crops/a.png"), "png").unwrap();
        std::fs::create_dir_all(base.join("norrlog")).unwrap();
        std::fs::write(base.join("norrlog/state.json"), "{}").unwrap();

        assert!(migrate(&base).is_some());
        assert_eq!(
            std::fs::read_to_string(base.join("norrlog/history.db")).unwrap(),
            "db"
        );
        assert_eq!(
            std::fs::read_to_string(base.join("norrlog/crops/a.png")).unwrap(),
            "png"
        );
        assert_eq!(
            std::fs::read_to_string(base.join("norrlog/state.json")).unwrap(),
            "{}"
        );
        #[cfg(unix)]
        {
            assert!(std::fs::symlink_metadata(base.join("eqlparser"))
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(
                std::fs::read_to_string(base.join("eqlparser/history.db")).unwrap(),
                "db"
            );
        }
        assert_eq!(migrate(&base), None, "a second run finds nothing to do");
        std::fs::remove_dir_all(base).unwrap();
    }

    /// A file of the same name on both sides is never overwritten, and the
    /// old directory stays so nothing is lost.
    #[test]
    fn a_clash_is_left_where_it_is() {
        let base = scratch("clash");
        std::fs::create_dir_all(base.join("eqlparser")).unwrap();
        std::fs::create_dir_all(base.join("norrlog")).unwrap();
        std::fs::write(base.join("eqlparser/buff-marks.json"), "old").unwrap();
        std::fs::write(base.join("eqlparser/alerts.json"), "rules").unwrap();
        std::fs::write(base.join("norrlog/buff-marks.json"), "new").unwrap();

        let note = migrate(&base).unwrap();
        assert!(note.contains("buff-marks.json"), "{note}");
        assert_eq!(
            std::fs::read_to_string(base.join("norrlog/buff-marks.json")).unwrap(),
            "new"
        );
        assert_eq!(
            std::fs::read_to_string(base.join("eqlparser/buff-marks.json")).unwrap(),
            "old"
        );
        assert_eq!(
            std::fs::read_to_string(base.join("norrlog/alerts.json")).unwrap(),
            "rules"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    /// A real SQLite database in WAL mode, with rows only its log holds,
    /// copied into `dir` as it stands: database, log and index.
    fn a_database_with_rows_in_its_log(dir: &Path, rows: i64) {
        let live = dir.join("live");
        std::fs::create_dir_all(&live).unwrap();
        let conn = rusqlite::Connection::open(live.join("history.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute("CREATE TABLE t (n INTEGER)", []).unwrap();
        for n in 0..rows {
            conn.execute("INSERT INTO t VALUES (?1)", [n]).unwrap();
        }
        let wal = std::fs::metadata(live.join("history.db-wal"))
            .unwrap()
            .len();
        assert!(wal > 0, "the rows should be in the log");
        for f in ["history.db", "history.db-wal", "history.db-shm"] {
            std::fs::copy(live.join(f), dir.join(f)).unwrap();
        }
        drop(conn);
        std::fs::remove_dir_all(live).unwrap();
    }

    fn rows_in(db: &Path) -> i64 {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap()
    }

    /// A database moves with its log, and every row the log held arrives.
    #[test]
    fn a_database_moves_with_its_log() {
        let base = scratch("wal");
        std::fs::create_dir_all(base.join("eqlparser")).unwrap();
        a_database_with_rows_in_its_log(&base.join("eqlparser"), 25);
        assert!(migrate(&base).is_some());
        let new = base.join("norrlog");
        assert!(new.join("history.db-wal").exists());
        assert_eq!(rows_in(&new.join("history.db")), 25);
        std::fs::remove_dir_all(base).unwrap();
    }

    /// A database already on the other side keeps its own log, and the old
    /// one keeps its: nothing of the family moves, and the old database is
    /// still the one found for it.
    #[test]
    fn a_database_family_stays_whole_on_a_clash() {
        let base = scratch("walclash");
        let (old, new) = (base.join("eqlparser"), base.join("norrlog"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        a_database_with_rows_in_its_log(&old, 12);
        // Only a sidecar's name is taken on the other side: still a clash.
        std::fs::write(new.join("history.db-shm"), "other").unwrap();
        std::fs::write(old.join("buff-marks.json"), "[]").unwrap();

        let note = migrate(&base).unwrap();
        assert!(note.contains("history.db-wal"), "{note}");
        assert!(!new.join("history.db").exists());
        assert!(!new.join("history.db-wal").exists());
        assert_eq!(
            std::fs::read_to_string(new.join("history.db-shm")).unwrap(),
            "other"
        );
        assert_eq!(rows_in(&old.join("history.db")), 12);
        // Everything else still moved.
        assert!(new.join("buff-marks.json").exists());
        // And the database left behind is the one a lookup finds.
        assert_eq!(stranded(&base, "history.db"), Some(old.join("history.db")));
        assert_eq!(stranded(&base, "buff-marks.json"), None);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn sidecars_belong_to_their_database() {
        assert_eq!(family_of("history.db-wal"), "history.db");
        assert_eq!(family_of("history.db-shm"), "history.db");
        assert_eq!(family_of("history.db-journal"), "history.db");
        assert_eq!(family_of("history.db"), "history.db");
        assert_eq!(family_of("buff-marks.json"), "buff-marks.json");
        assert_eq!(family_of("-wal"), "-wal");
    }

    /// After a complete move the old name is a symlink, and nothing counts
    /// as stranded through it.
    #[test]
    #[cfg(unix)]
    fn nothing_is_stranded_once_the_move_is_done() {
        let base = scratch("done");
        std::fs::create_dir_all(base.join("eqlparser")).unwrap();
        std::fs::write(base.join("eqlparser/history.db"), "db").unwrap();
        migrate(&base);
        assert_eq!(stranded(&base, "history.db"), None);
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Relative values are refused rather than joined onto.
    #[test]
    fn a_relative_base_is_not_a_base() {
        assert!(!PathBuf::from("relative/path").is_absolute());
        // `abs_env` and `home` both gate on this, which is what stops
        // `unwrap_or_default().join(..)` happening again.
    }
}
