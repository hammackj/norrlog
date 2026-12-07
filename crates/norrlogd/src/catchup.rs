//! Read the logs the daemon is *not* following, from where they were left.
//!
//! # Why a sweep and not a tailer per log
//!
//! One tailer per log was asked for, and measuring says that is the
//! wrong shape for the same reason it was wrong for screenshots: which log is
//! followed is a choice about the *live view*, and it must not decide whether
//! a character's kills, loot and factions are ever read.
//!
//! A tailer per log would also buy nothing a sweep does not. You can only
//! play one character at a time, so an unfollowed log **does not grow while
//! you are elsewhere** — there is no stream to follow, only a gap to close
//! whenever you come back. `sources` already holds a byte watermark per log
//! and the one-shot bundle modes already read every log; what is missing is
//! that nothing closes the gap unless somebody runs a one-shot by hand.
//!
//! Measured on the workstation, 9 Sep 2026:
//!
//! ```text
//! eqlog_Tharn_freeport.txt   352,075,483 parsed of 352,087,061   <- followed
//! eqlog_Mirela_freeport.txt     6,522,524 parsed of   6,522,524   <- by hand
//! ```
//!
//! Mirela is complete only because a `--bundle-out` run happened to include it.
//! Nothing guarantees that, and the failure is silent: the alt's log simply
//! stops contributing, and looks identical to an alt nobody played.
//!
//! # What this is not
//!
//! It does not touch the live [`Engine`]. Each log is parsed into an engine of
//! its own and flushed under its own `(character, server)`, exactly as
//! `bundle_once` does — one log, one identity, one flush. Blending a second
//! character into the running engine would corrupt the one view this daemon
//! exists to give.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use norrlog_core::game::Game;
use norrlog_core::Parser;

use crate::engine::Engine;
use crate::locks::Guarded;
use crate::store;
use crate::tail::Mark;
use std::sync::Mutex;

/// How often the other logs are caught up.
///
/// Five minutes rather than the shot sweep's minute. There is no urgency: an
/// unfollowed log does not grow while you are elsewhere, so this is closing a
/// gap that opened the last time you played that character, not following a
/// stream. What it costs is one `stat` per log per tick when there is nothing
/// to do, which is the ordinary case.
pub const SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(300);

/// How long to wait before the first sweep.
///
/// The daemon's own initial parse of the followed log is the expensive thing
/// that happens at startup -- 352 MB on this machine -- and a catch-up racing
/// it would put two parses on one disk for no reason. By the time this fires
/// the follower is normally live and trickling.
pub const FIRST_SWEEP_AFTER: std::time::Duration = std::time::Duration::from_secs(90);

/// Every log's watermark, by path.
///
/// Read in one go through a store of the caller's own rather than borrowing
/// the daemon's: the follower holds that one for the length of every batch it
/// ingests, and a sweep is not worth making a live view wait for.
///
/// An unreadable database answers with an empty map, which makes every log
/// look unread. That is the safe direction: the worst case is re-reading a
/// log from the start, which is slow and correct, rather than skipping one,
/// which is fast and wrong.
pub fn watermarks(db: &Path) -> std::collections::HashMap<String, Mark> {
    let Ok(st) = store::Store::open_as(db, "", "") else {
        return Default::default();
    };
    st.source_marks().unwrap_or_default()
}

/// The same, with the time each was last read, for [`status`].
pub fn watermarks_seen(db: &Path) -> std::collections::HashMap<String, (u64, i64)> {
    let Ok(st) = store::Store::open_as(db, "", "") else {
        return Default::default();
    };
    st.sources()
        .unwrap_or_default()
        .into_iter()
        .map(|(path, seen, bytes)| (path, (bytes.max(0) as u64, seen)))
        .collect()
}

/// What one log's catch-up did.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Caught {
    pub path: String,
    pub player: String,
    pub server: String,
    /// Where the new bytes began: the watermark, or zero for a log never
    /// read or one that shrank (see [`resume_at`]). The whole log is read
    /// either way; see [`catch_up_one`].
    pub from: u64,
    /// Where it now stands, which is the file's length.
    pub to: u64,
    pub lines: u64,
    /// Seconds spent parsing, so a sweep that is quietly costing minutes is
    /// visible rather than inferred from the daemon feeling slow.
    pub seconds: f64,
}

/// Where to start reading `path`, given what was read last time.
///
/// Three cases, and the middle one is the whole reason this is a function.
///
/// * **Shorter than the watermark** — the log was rotated, or the client was
///   reinstalled, and byte 900 of the new file has nothing to do with byte 900
///   of the old one. Start over. This mirrors `Follower`'s own truncation
///   rule, which rewinds rather than seeking past the end.
/// * **Not on a line boundary** — a watermark is written after whole lines, so
///   this should not happen; if it ever does, resuming mid-line would feed the
///   parser half a timestamp and it would drop the line silently. Winding
///   forward to the next newline costs one read and removes the whole class.
/// * **Exactly where we left off** — the ordinary case.
fn resume_at(file: &mut std::fs::File, watermark: u64, len: u64) -> std::io::Result<u64> {
    if watermark == 0 || watermark > len {
        return Ok(0);
    }
    if watermark == len {
        return Ok(len);
    }
    // The byte before the mark. If it closed a line, the mark is a boundary.
    file.seek(SeekFrom::Start(watermark - 1))?;
    let mut one = [0u8; 1];
    if file.read_exact(&mut one).is_ok() && one[0] == b'\n' {
        return Ok(watermark);
    }
    file.seek(SeekFrom::Start(watermark))?;
    // Read past, not held: the rest of the line could be any length.
    let (skipped, _) =
        crate::tail::read_line_bounded(&mut BufReader::new(file.try_clone()?), &mut Vec::new(), 0)?;
    Ok(watermark + skipped as u64)
}

/// Catch one log up, or say why it was left alone.
///
/// `None` means there was nothing to do — no new bytes, or a name the client
/// did not write. A log that cannot be attributed to a character is skipped
/// rather than guessed at: history rows are keyed on `(character, server)`
/// and a wrong guess files an alt's kills under somebody else.
pub fn catch_up_one(
    path: &Path,
    db: &Path,
    game_dir: Option<&Path>,
    // Stated rather than detected per log. `Engine::new` is test-only for a
    // reason -- the daemon always knows which game a log came from, and what
    // an engine observes is recorded as being about that game. Re-detecting
    // it here from each filename could file an alt's kills under the other
    // game on a machine that has both installed, which this one does.
    game: Game,
    mark: Mark,
) -> Option<Caught> {
    let (player, server) = Parser::identity_from_filename(&path.to_string_lossy())?;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    // Read only when this is the file the mark is about, as long as it was
    // and with the same contents at its ends. A length alone let another
    // file of the same size at the same path pass for the one read.
    if mark.holds_for(&mut file, len) {
        return None;
    }
    let ident = crate::tail::ident(&file);
    let same_file = mark.print.is_some() && ident == mark.ident;
    let from = if same_file {
        resume_at(&mut file, mark.bytes, len).ok()?
    } else {
        0
    };
    // Read from the start, not from the watermark. The history writers for
    // drops, vendors, the bestiary and the record replace everything stored
    // for a source, so an engine that saw only the new tail would swap a
    // log's totals for the tail's: three sightings became one. An unfollowed
    // log grows only when that character is played elsewhere, so this is one
    // parse per session played, not one per sweep.
    file.seek(SeekFrom::Start(0)).ok()?;

    let started = std::time::Instant::now();
    let spells = Engine::load_spell_db(game_dir);
    let engine = Arc::new(Mutex::new(
        Engine::with_game(player.clone(), spells, game)
            .with_settings_dir(crate::paths::config_dir()),
    ));
    // A line that is not UTF-8 is read like any other. A read that fails
    // stops here, before anything is written: the history writers replace
    // what is stored for this log, and a half-read log stored as the whole
    // of it lost every total after the failure. The watermark stays put, so
    // the next sweep tries again.
    let mut counted = crate::tail::Counted::new(file);
    let read = {
        let mut e = engine.locked("catch-up");
        norrlog_core::lines::each_line(BufReader::with_capacity(1 << 20, &mut counted), |l| {
            e.push_line(l)
        })
    };
    let lines = match read {
        Ok(n) => n,
        Err(e) => {
            eprintln!(
                "[norrlogd] catch-up: could not read {}: {e}",
                path.display()
            );
            return None;
        }
    };
    let st = store::Store::open_as(db, &player, &server).ok()?;
    let store = Arc::new(Mutex::new(st));
    // The mark is what was actually read, which is to the end of the file as
    // it was when the read got there: claiming more would skip what the game
    // wrote after, and the next sweep sees any of that as growth. A failed
    // write leaves the old mark, so the next sweep tries again rather than
    // taking the log as read.
    let read = Mark::taken(path, counted.consumed(), ident);
    crate::flush_history(&engine, &store, path, Some(read)).ok()?;
    Some(Caught {
        path: path.to_string_lossy().to_string(),
        player,
        server,
        from,
        to: read.bytes,
        lines,
        seconds: started.elapsed().as_secs_f64(),
    })
}

/// Every log beside the followed one, caught up from its watermark.
///
/// `followed` is skipped because the tailer owns it and writes its own
/// watermark; reading it here would race that and re-parse the same lines
/// into a second engine.
pub fn sweep(
    dir: &Path,
    followed: &Path,
    db: &Path,
    game_dir: Option<&Path>,
    game: Game,
    marks: &dyn Fn(&str) -> Mark,
) -> Vec<Caught> {
    let followed = followed
        .canonicalize()
        .unwrap_or_else(|_| followed.to_path_buf());
    let mut out = Vec::new();
    for path in crate::tail::logs_in(dir) {
        let same = path.canonicalize().map(|p| p == followed).unwrap_or(false);
        if same {
            continue;
        }
        let mark = marks(&store::source_key(&path));
        if let Some(c) = catch_up_one(&path, db, game_dir, game, mark) {
            out.push(c);
        }
    }
    out
}

/// How far behind every log in the folder is, followed or not.
///
/// The reporting half of the sweep. Without it nothing says that a log is being
/// read by nothing — the symptom is a folder that looks exactly like a folder
/// whose files have all been handled, which is the same shape of silence
/// eqldb and the screenshot detector each turned up once before.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LogStatus {
    pub path: String,
    pub name: String,
    pub player: String,
    pub server: String,
    /// True for the one the daemon is tailing; the rest are swept.
    pub followed: bool,
    pub bytes: u64,
    pub parsed: u64,
    /// `bytes - parsed`, said rather than left to be subtracted, because the
    /// number a person wants is "how much of this has nobody read".
    pub behind: u64,
    pub last_seen: i64,
}

pub fn status(dir: &Path, followed: &Path, marks: &dyn Fn(&str) -> (u64, i64)) -> Vec<LogStatus> {
    let canon = followed
        .canonicalize()
        .unwrap_or_else(|_| followed.to_path_buf());
    let mut out = Vec::new();
    for path in crate::tail::logs_in(dir) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let (player, server) = Parser::identity_from_filename(&path.to_string_lossy())
            .unwrap_or_else(|| (String::new(), String::new()));
        let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let (parsed, last_seen) = marks(&store::source_key(&path));
        out.push(LogStatus {
            followed: path.canonicalize().map(|p| p == canon).unwrap_or(false),
            path: path.to_string_lossy().to_string(),
            name,
            player,
            server,
            bytes,
            parsed,
            behind: bytes.saturating_sub(parsed.min(bytes)),
            last_seen,
        });
    }
    // Furthest behind first: the answer to "is anything being missed" should
    // be the first row, not something to scan for.
    out.sort_by(|a, b| b.behind.cmp(&a.behind).then(a.name.cmp(&b.name)));
    out
}

/// The folder to sweep: whatever was configured, else the followed log's own.
pub fn folder(logs_dir: Option<&Path>, followed: &Path) -> Option<PathBuf> {
    logs_dir
        .map(Path::to_path_buf)
        .or_else(|| followed.parent().map(Path::to_path_buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("eqlp-catchup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(p: &Path, text: &str) {
        let mut f = std::fs::File::create(p).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    /// The mark of `bytes` read of the file at `p` now.
    fn read_to(p: &Path, bytes: u64) -> Mark {
        let ident = crate::tail::ident(&std::fs::File::open(p).unwrap());
        Mark::taken(p, bytes, ident)
    }

    fn append(p: &Path, text: &str) {
        std::fs::OpenOptions::new()
            .append(true)
            .open(p)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    const A: &str = "[Tue Jul 28 14:00:00 2026] You slash a giant for 300 points of damage.\n";
    const B: &str = "[Tue Jul 28 14:00:05 2026] You slash a giant for 100 points of damage.\n";

    /// The ordinary case: resume exactly where the watermark says.
    #[test]
    fn a_watermark_on_a_line_boundary_is_taken_as_it_is() {
        let d = scratch("boundary");
        let p = d.join("eqlog_Mirela_freeport.txt");
        write(&p, &format!("{A}{B}"));
        let mut f = std::fs::File::open(&p).unwrap();
        let len = f.metadata().unwrap().len();
        assert_eq!(
            resume_at(&mut f, A.len() as u64, len).unwrap(),
            A.len() as u64
        );
    }

    /// A watermark that landed mid-line winds forward rather than feeding the
    /// parser half a timestamp.
    ///
    /// `note_source` writes whole-line counts, so this should be unreachable
    /// — which is exactly why it is worth pinning. A resume that silently
    /// drops the line it lands in the middle of would lose one kill per
    /// interrupted run and never say so.
    #[test]
    fn a_watermark_inside_a_line_winds_to_the_next_one() {
        let d = scratch("midline");
        let p = d.join("eqlog_Mirela_freeport.txt");
        write(&p, &format!("{A}{B}"));
        let mut f = std::fs::File::open(&p).unwrap();
        let len = f.metadata().unwrap().len();
        // Ten bytes into the first line.
        assert_eq!(resume_at(&mut f, 10, len).unwrap(), A.len() as u64);
    }

    /// A log shorter than its watermark was rotated or reinstalled, and byte
    /// 900 of the new file has nothing to do with byte 900 of the old one.
    #[test]
    fn a_log_that_shrank_is_read_from_the_start() {
        let d = scratch("shrank");
        let p = d.join("eqlog_Mirela_freeport.txt");
        write(&p, A);
        let mut f = std::fs::File::open(&p).unwrap();
        let len = f.metadata().unwrap().len();
        assert_eq!(
            resume_at(&mut f, 9_000, len).unwrap(),
            0,
            "a rotated log was resumed mid-file"
        );
    }

    /// Nothing new is nothing done — no engine, no store, no write.
    #[test]
    fn a_log_with_nothing_new_is_left_alone() {
        let d = scratch("nothing");
        let p = d.join("eqlog_Mirela_freeport.txt");
        write(&p, A);
        let db = d.join("history.db");
        let len = std::fs::metadata(&p).unwrap().len();
        assert!(catch_up_one(&p, &db, None, Game::Unknown, read_to(&p, len)).is_none());
        assert!(
            !db.exists(),
            "a log with nothing new still opened a database"
        );
    }

    /// A name the client did not write is skipped rather than guessed at.
    ///
    /// History rows are keyed on `(character, server)`. A guess files an
    /// alt's kills under somebody else, which is worse than not reading the
    /// log at all because it is wrong rather than absent.
    #[test]
    fn a_log_that_names_no_character_is_skipped() {
        let d = scratch("noname");
        let p = d.join("notalog.txt");
        write(&p, A);
        assert!(catch_up_one(
            &p,
            &d.join("history.db"),
            None,
            Game::Unknown,
            Mark::default()
        )
        .is_none());
    }

    /// The followed log is the tailer's, and the sweep does not touch it.
    #[test]
    fn the_sweep_leaves_the_followed_log_to_its_tailer() {
        let d = scratch("followed");
        let followed = d.join("eqlog_Tharn_freeport.txt");
        let other = d.join("eqlog_Mirela_freeport.txt");
        write(&followed, &format!("{A}{B}"));
        write(&other, &format!("{A}{B}"));
        let caught = sweep(
            &d,
            &followed,
            &d.join("history.db"),
            None,
            Game::Unknown,
            &|_| Mark::default(),
        );
        let names: Vec<&str> = caught.iter().map(|c| c.player.as_str()).collect();
        assert_eq!(
            names,
            vec!["Mirela"],
            "the sweep re-read the log the follower owns"
        );
        assert_eq!(caught[0].from, 0);
        assert_eq!(caught[0].to, (A.len() + B.len()) as u64);
        assert_eq!(caught[0].lines, 2);
    }

    /// A log that grew is read again from the start, so what is stored for it
    /// is the whole log's, not the new tail's.
    #[test]
    fn a_grown_log_is_read_whole() {
        let d = scratch("tail");
        let p = d.join("eqlog_Mirela_freeport.txt");
        write(&p, &format!("{A}{B}"));
        let c = catch_up_one(
            &p,
            &d.join("history.db"),
            None,
            Game::Unknown,
            read_to(&p, A.len() as u64),
        )
        .expect("something to read");
        assert_eq!(c.lines, 2);
        assert_eq!(c.from, A.len() as u64, "where the new bytes began");
    }

    /// Two sightings, then one more appended and caught up, are three; and a
    /// sweep with nothing new leaves them at three.
    #[test]
    fn catching_up_keeps_what_was_stored_before() {
        let d = scratch("keeps");
        let p = d.join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        let loot = |s: u32| {
            format!("[Tue Jul 28 14:00:{s:02} 2026] --You have looted a Stale Bread from a rat's corpse.--\n")
        };
        let zone = "[Tue Jul 28 13:59:00 2026] You have entered West Commonlands.\n";
        write(&p, &format!("{zone}{}{}", loot(1), loot(2)));
        let first =
            catch_up_one(&p, &db, None, Game::Unknown, Mark::default()).expect("a first read");
        let looted = || {
            let st = store::Store::open_as(&db, "Mirela", "freeport").unwrap();
            st.all_drops()
                .unwrap()
                .iter()
                .filter(|r| r.item == "Stale Bread")
                .map(|r| r.looted)
                .sum::<u64>()
        };
        assert_eq!(looted(), 2);

        std::fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(loot(3).as_bytes())
            .unwrap();
        catch_up_one(&p, &db, None, Game::Unknown, read_to(&p, first.to))
            .expect("the appended line");
        assert_eq!(
            looted(),
            3,
            "the catch-up replaced the log's totals with the tail's"
        );

        let len = std::fs::metadata(&p).unwrap().len();
        assert!(catch_up_one(&p, &db, None, Game::Unknown, read_to(&p, len)).is_none());
        assert_eq!(looted(), 3);
    }

    /// The status readout says how far behind each log is, worst first.
    fn stale_bread(db: &Path) -> u64 {
        let st = store::Store::open_as(db, "Mirela", "freeport").unwrap();
        st.all_drops()
            .unwrap()
            .iter()
            .filter(|r| r.item == "Stale Bread")
            .map(|r| r.looted)
            .sum()
    }

    fn bread(s: u32) -> String {
        format!("[Tue Jul 28 14:00:{s:02} 2026] --You have looted a Stale Bread from a rat's corpse.--\n")
    }

    /// A line that is not UTF-8 was taken for the end of the log: what came
    /// after it was never read, the log's totals were replaced with the part
    /// before it, and the watermark claimed the whole file.
    #[test]
    fn a_line_that_is_not_utf8_does_not_end_the_log() {
        let d = scratch("not-utf8");
        let p = d.join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        let mut f = std::fs::File::create(&p).unwrap();
        f.write_all(bread(1).as_bytes()).unwrap();
        f.write_all(b"[Tue Jul 28 14:00:01 2026] Mirela says, 'bad: \xff'\n")
            .unwrap();
        f.write_all(bread(2).as_bytes()).unwrap();
        drop(f);
        let first =
            catch_up_one(&p, &db, None, Game::Unknown, Mark::default()).expect("a first read");
        assert_eq!(first.lines, 3);
        assert_eq!(stale_bread(&db), 2);

        std::fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(bread(3).as_bytes())
            .unwrap();
        catch_up_one(&p, &db, None, Game::Unknown, read_to(&p, first.to))
            .expect("the appended line");
        assert_eq!(stale_bread(&db), 3, "the totals stopped at the bad line");
    }

    /// A read that fails writes nothing: the totals stored before stay, and
    /// so does the watermark, so the next sweep tries again.
    #[test]
    fn a_failed_read_keeps_the_stored_history_and_the_watermark() {
        let d = scratch("read-fails");
        let p = d.join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        write(&p, &format!("{}{}", bread(1), bread(2)));
        let first =
            catch_up_one(&p, &db, None, Game::Unknown, Mark::default()).expect("a first read");
        assert_eq!(stale_bread(&db), 2);
        let key = p.to_string_lossy().to_string();
        assert_eq!(watermarks(&db).get(&key).map(|m| m.bytes), Some(first.to));

        // A directory where the log was: it opens, and every read fails.
        std::fs::remove_file(&p).unwrap();
        std::fs::create_dir(&p).unwrap();
        assert!(catch_up_one(&p, &db, None, Game::Unknown, Mark::default()).is_none());
        assert_eq!(stale_bread(&db), 2, "a failed read replaced the totals");
        assert_eq!(watermarks(&db).get(&key).map(|m| m.bytes), Some(first.to));
    }

    /// What the follower stores for a `--since` window over `lines`.
    fn windowed_flush(p: &Path, db: &Path, lines: &[String]) {
        let mut e = Engine::with_game("Mirela".into(), Engine::load_spell_db(None), Game::Unknown);
        for l in lines {
            e.push_line(l.trim_end());
        }
        let engine = Arc::new(Mutex::new(e));
        let store = Arc::new(Mutex::new(
            store::Store::open_as(db, "Mirela", "freeport").unwrap(),
        ));
        crate::flush_history(&engine, &store, p, None).unwrap();
    }

    fn mark(db: &Path, p: &Path) -> Mark {
        watermarks(db)
            .get(p.to_string_lossy().as_ref())
            .copied()
            .unwrap_or_default()
    }

    /// A `--since` window stores no drops, and marked the log read to its
    /// end anyway, so once another log was followed catch-up skipped it and
    /// the loot never reached the history.
    #[test]
    fn a_windowed_session_leaves_its_log_for_catch_up() {
        let d = scratch("windowed");
        let p = d.join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        write(&p, &bread(1));
        windowed_flush(&p, &db, &[bread(1)]);
        assert_eq!(stale_bread(&db), 0, "a window replaces no totals");

        // Another log is followed now, and this one is swept.
        catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p))
            .expect("the window's log is not taken as read");
        assert_eq!(stale_bread(&db), 1);
        assert!(
            watermarks(&db).contains_key(p.to_string_lossy().as_ref()),
            "the log stays listed"
        );
    }

    /// Two sightings stored, one more seen only in a window, then the sweep:
    /// three, not two and not four.
    #[test]
    fn a_window_over_a_stored_log_is_filled_in_without_doubling() {
        let d = scratch("window-after");
        let p = d.join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        write(&p, &format!("{}{}", bread(1), bread(2)));
        catch_up_one(&p, &db, None, Game::Unknown, Mark::default()).expect("a first read");
        assert_eq!(stale_bread(&db), 2);

        std::fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(bread(3).as_bytes())
            .unwrap();
        windowed_flush(&p, &db, &[bread(3)]);
        assert_eq!(stale_bread(&db), 2);

        catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p))
            .expect("the windowed part is still to read");
        assert_eq!(stale_bread(&db), 3);
        assert_eq!(mark(&db, &p).bytes, std::fs::metadata(&p).unwrap().len());
    }

    /// The followed log's mark was the file's size when the history was
    /// written, not what had been read. A line the game appended between the
    /// last read and the write was marked read, and once that log was left,
    /// catch-up skipped it for good.
    #[test]
    fn a_line_appended_after_the_last_read_is_not_marked_read() {
        let d = scratch("appended");
        let p = d.join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        let zone = "[Tue Jul 28 13:59:00 2026] You have entered West Commonlands.\n";
        write(&p, &format!("{zone}{}{}", bread(1), bread(2)));
        let mut follower = crate::tail::Follower::open(&p).unwrap();
        let mut e = Engine::with_game("Mirela".into(), Engine::load_spell_db(None), Game::Unknown);
        follower.read_available(|l| e.push_line(l)).unwrap();
        let engine = Arc::new(Mutex::new(e));
        let store = Arc::new(Mutex::new(
            store::Store::open_as(&db, "Mirela", "freeport").unwrap(),
        ));

        // The game writes a third loot and half of a fourth line before the
        // next poll, and the history is written then.
        append(&p, &bread(3));
        append(&p, "[Tue Jul 28 14:00:04 2026] --You have looted a St");
        let read = follower.mark();
        crate::flush_history(&engine, &store, &p, Some(read)).unwrap();
        assert_eq!(stale_bread(&db), 2);
        assert_eq!(
            mark(&db, &p).bytes,
            (zone.len() + 2 * bread(1).len()) as u64,
            "only what was read, not the third loot or the half line"
        );

        // That log is left, and swept.
        catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p)).expect("the rest");
        assert_eq!(stale_bread(&db), 3);
    }

    /// A different file of the same length at the same path looked read,
    /// because the mark was a length. It is read now, and so is a rewrite
    /// in place and a mark from before marks named the file; the same file,
    /// untouched, is still left alone.
    #[test]
    fn a_replacement_of_the_same_length_is_read() {
        let d = scratch("replaced");
        let p = d.join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        write(&p, &bread(1));
        catch_up_one(&p, &db, None, Game::Unknown, Mark::default()).expect("a first read");
        assert!(
            catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p)).is_none(),
            "nothing changed"
        );

        // Moved aside and a new file put in its place, as long as the old.
        std::fs::rename(&p, d.join("old.txt")).unwrap();
        write(&p, &bread(2));
        assert_eq!(std::fs::metadata(&p).unwrap().len(), bread(1).len() as u64);
        let c = catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p))
            .expect("the replacement is read");
        assert_eq!((c.from, c.lines), (0, 1));
        assert!(catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p)).is_none());

        // Rewritten in place: same file, same length, other contents.
        {
            use std::io::{Seek, SeekFrom};
            let mut f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
            f.seek(SeekFrom::Start(18)).unwrap();
            f.write_all(b"5").unwrap();
        }
        catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p)).expect("the rewrite is read");

        // A mark from before, a length and nothing else: read once more.
        store::Store::open_as(&db, "Mirela", "freeport")
            .unwrap()
            .note_source(&p.to_string_lossy(), bread(1).len() as u64, 1)
            .unwrap();
        catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p))
            .expect("an old mark is not trusted");
        assert!(catch_up_one(&p, &db, None, Game::Unknown, mark(&db, &p)).is_none());
        assert_eq!(stale_bread(&db), 1);
    }

    #[test]
    fn the_status_puts_the_worst_gap_first_and_names_the_followed_log() {
        let d = scratch("status");
        let followed = d.join("eqlog_Tharn_freeport.txt");
        let behind = d.join("eqlog_Mirela_freeport.txt");
        write(&followed, &format!("{A}{B}"));
        write(&behind, &format!("{A}{B}"));
        // The followed log is fully read; the other has never been touched.
        let rows = status(&d, &followed, &|p| {
            if p.contains("Tharn") {
                ((A.len() + B.len()) as u64, 99)
            } else {
                (0, 0)
            }
        });
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].player, "Mirela", "the worst gap is not first");
        assert_eq!(rows[0].behind, (A.len() + B.len()) as u64);
        assert!(!rows[0].followed);
        assert_eq!(rows[1].player, "Tharn");
        assert_eq!(rows[1].behind, 0, "the followed log reads as behind");
        assert!(
            rows[1].followed,
            "the followed log is not marked as followed"
        );
    }

    /// A watermark larger than the file does not report a negative gap.
    #[test]
    fn a_shrunken_log_is_not_reported_as_read_ahead() {
        let d = scratch("negative");
        let p = d.join("eqlog_Mirela_freeport.txt");
        write(&p, A);
        let rows = status(&d, &d.join("eqlog_Tharn_freeport.txt"), &|_| (9_000, 5));
        assert_eq!(
            rows[0].behind, 0,
            "a rotated log reported a gap it does not have"
        );
    }

    /// The rows stored for each log, by the path they are stored under.
    fn sources_of(db: &Path) -> Vec<String> {
        let mut v: Vec<String> = watermarks(db).into_keys().collect();
        v.sort();
        v
    }

    /// One log named two ways, relative and with `./`, was two logs to the
    /// history: two marks, and its loot counted twice.
    #[test]
    fn one_log_under_two_spellings_is_stored_once() {
        let d = scratch("spellings");
        let p = d.join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        write(&p, &bread(1));
        // The same file through `./`, and relative to where the tests run.
        // Only on Unix for the relative one: on Windows the temp folder and
        // the checkout can be on different drives, which no relative path
        // spans.
        let mut spellings = vec![p.clone(), d.join(".").join("eqlog_Mirela_freeport.txt")];
        #[cfg(unix)]
        {
            let cwd = std::env::current_dir().unwrap();
            let up: PathBuf = cwd.components().skip(1).map(|_| "..").collect();
            spellings.push(up.join(p.strip_prefix("/").unwrap()));
        }
        for spelling in &spellings {
            catch_up_one(spelling, &db, None, Game::Unknown, Mark::default())
                .expect("a whole read");
        }
        assert_eq!(stale_bread(&db), 1, "one loot counted once per spelling");
        assert_eq!(sources_of(&db), [p.to_string_lossy().to_string()]);
    }

    /// A log stored under another name for the same file -- a folder
    /// reached through a link, or a relative path from an older daemon --
    /// is taken over by the next whole read of it rather than kept beside.
    #[cfg(unix)]
    #[test]
    fn a_whole_read_takes_over_an_alias_of_its_file() {
        let d = scratch("alias");
        std::fs::create_dir_all(d.join("real")).unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join("link")).unwrap();
        let real = d.join("real").join("eqlog_Mirela_freeport.txt");
        let linked = d.join("link").join("eqlog_Mirela_freeport.txt");
        let db = d.join("history.db");
        write(&real, &bread(1));
        catch_up_one(&linked, &db, None, Game::Unknown, Mark::default()).expect("via the link");
        catch_up_one(&real, &db, None, Game::Unknown, Mark::default()).expect("directly");
        assert_eq!(stale_bread(&db), 1, "the alias's loot was kept beside");
        assert_eq!(sources_of(&db), [real.to_string_lossy().to_string()]);

        // Another file of the same name elsewhere is another log: an
        // archived copy keeps its own rows.
        std::fs::create_dir_all(d.join("archive")).unwrap();
        let copy = d.join("archive").join("eqlog_Mirela_freeport.txt");
        std::fs::copy(&real, &copy).unwrap();
        catch_up_one(&copy, &db, None, Game::Unknown, Mark::default()).expect("the copy");
        assert_eq!(stale_bread(&db), 2);
        assert_eq!(sources_of(&db).len(), 2);
    }
}
