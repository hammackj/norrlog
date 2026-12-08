//! Folding the client's id-bearing files into an accumulator this machine owns.
//!
//! `norrlog_core::itemids` knows the two file formats. This knows where they
//! are, which of them have something new to say, and where the answer is kept.
//!
//! # Why an accumulator and not a scan
//!
//! Both files are snapshots. `/outputfile inventory` writes what a character
//! is carrying at that moment, and the client overwrites the same filename
//! next time; the loot filter loses a row when the player edits their
//! preferences. So the set of ids on disk is not the set of ids this machine
//! has learned — it is the set that happened to be in front of somebody the
//! last time they typed the command.
//!
//! Measured rather than assumed: re-folding only the seven files on disk in
//! September 2026 yields 1,472 ids against the 1,986 already on file, because
//! two of the five previously-read sources had since been overwritten. 523 ids
//! exist only in the accumulated record.
//!
//! Which is why this file is not in the history database. `crate::paths` draws
//! the line at rebuildability — history can be thrown away and re-derived from
//! the logs, at the cost of time and no information — and an id read out of a
//! dump that has since been overwritten cannot be re-derived from anything.
//! It belongs with the transcriptions, and it is written atomically, because
//! the accumulator it replaces was once torn in half by two writers and the
//! only symptom was a JSON error naming a file nobody was looking at.
//!
//! # More than one process writes it
//!
//! The daemon sweeps on a timer, and `--bundle-out` and `--adopt-item-ids`
//! sweep or adopt from processes of their own. Each holds the record in
//! memory, and a save used to write that copy over the file — so a daemon
//! that had read the record before an adoption erased the adopted ids on its
//! next save. Every write now happens under an interprocess lock, on top of
//! what is on disk at that moment: read, fold, save, then let go.
//!
//! # One record per game
//!
//! An item id is the game's number for an item, and EverQuest and Legends
//! number theirs separately. A single record opened for either game mixed
//! them: ids read from a live EverQuest install were sent in a later Legends
//! contribution, and nothing in the record could tell them apart afterwards.
//! So each game keeps its own file ([`file_for`]), a record is only ever
//! opened for the game it declares, and the bundle takes only a Legends
//! record. `item-ids.json` stays Legends', which is the record that has
//! always lived there; one that says it is another game's is moved to that
//! game's file the first time it is opened.
//!
//! # What it does not do
//!
//! It does not delete. A fold adds ids, adds grades, adds names and adds
//! icons; it has no path that removes any of them. An item sold between two
//! dumps keeps its id here, which is the entire point.

use norrlog_core::game::Game;
use norrlog_core::itemids::{Change, Registry, Source};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How often the game folder is re-examined while the daemon runs.
///
/// The files change when a player types `/outputfile inventory` or edits their
/// loot filter, which is a handful of times a session at most. A minute is far
/// more often than that and still nothing beside the log poll, which runs four
/// times a second.
pub const SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// The accumulator's filename, beside the other things that cannot be rebuilt:
/// Legends' record, and the file every game's writes are locked on.
const FILE: &str = "item-ids.json";

/// Each game's record. Legends keeps the name the record has always had.
pub fn file_for(game: Game) -> &'static str {
    match game {
        Game::EverQuestLegends => FILE,
        Game::EverQuest => "item-ids.everquest.json",
        Game::Unknown => "item-ids.unknown.json",
    }
}

/// The game a record says it holds, if it says so in words this knows.
fn declared(reg: &Registry) -> Option<Game> {
    Game::parse(&reg.game)
}

/// One file, as this sweep found it.
pub struct Candidate {
    pub path: PathBuf,
    pub name: String,
    pub kind: Source,
    pub change: Change,
}

/// What a sweep did, for the line it prints.
#[derive(Debug, Default, Clone)]
pub struct Sweep {
    pub looked_at: usize,
    pub folded: Vec<String>,
    pub added: usize,
    pub updated: usize,
    /// Disagreements the fold recorded rather than resolved.
    pub notes: Vec<String>,
    /// Files that are the wrong shape for their name.
    pub failures: Vec<String>,
}

impl Sweep {
    pub fn changed_anything(&self) -> bool {
        !self.folded.is_empty()
    }
}

/// The registry, and where it came from.
pub struct Ids {
    path: PathBuf,
    game_dir: Option<PathBuf>,
    reg: Registry,
    game: Game,
    /// The registry in memory has changes the file does not: a save failed.
    /// The sources' digests are already updated, so the next sweep finds
    /// nothing new and would not save again; this is what makes it.
    unsaved: bool,
    /// The file as this process last read or wrote it. Different on disk
    /// means another process has saved since, and the next sweep reads it
    /// again rather than working from what it remembers.
    seen: Option<(SystemTime, u64)>,
    /// Make the next save fail, to test what happens after one does.
    #[cfg(test)]
    fail_save: bool,
}

impl Ids {
    /// Open the accumulator, creating nothing until there is something to say.
    ///
    /// `None` when there is no config directory to anchor it to — the same
    /// answer `crate::paths` gives, for the same reason: a registry at a
    /// relative path would follow the working directory and quietly become a
    /// different registry per run.
    pub fn open(game_dir: Option<&Path>, game: Game) -> Option<Ids> {
        let path = crate::paths::config_file(file_for(game))?;
        Self::open_at(path, game_dir, game)
    }

    /// [`Ids::open_at`] for other modules' tests, which keep the record in a
    /// temp dir rather than the config directory.
    #[cfg(test)]
    pub(crate) fn open_for_tests(
        path: PathBuf,
        game_dir: Option<&Path>,
        game: Game,
    ) -> Option<Ids> {
        Self::open_at(path, game_dir, game)
    }

    fn open_at(path: PathBuf, game_dir: Option<&Path>, game: Game) -> Option<Ids> {
        // A record from before the split may be another game's under the
        // shared name; it goes to its own file before anything is read.
        match crate::files::lock_beside(&path.with_file_name(FILE)) {
            Ok(_turn) => settle(&path.with_file_name(FILE)),
            Err(e) => eprintln!("[norrlogd] {}: {e}", path.display()),
        }
        let reg = match read_registry(&path) {
            Ok(Some(r)) if declared(&r) == Some(game) => r,
            // Never folded into, and never sent as, the game being played.
            Ok(Some(r)) => {
                eprintln!(
                    "[norrlogd] {} says its ids are {:?}'s, not {}'s; item ids are not \
                     being folded, so the two games' ids are not mixed. Move it aside, or \
                     set its \"game\" if it is right",
                    path.display(),
                    r.game,
                    game.slug()
                );
                return None;
            }
            // Only a registry that is not there starts empty.
            Ok(None) => {
                let mut r = Registry::default();
                r.declare_game(game);
                r
            }
            // One that is there but cannot be read (permissions, a disk
            // error, bytes that are not UTF-8) or will not parse is loudly
            // left alone. The file is the only copy of ids whose dumps are
            // gone; starting fresh here would delete them on the next fold.
            Err(e) => {
                eprintln!(
                    "[norrlogd] {e}; item ids are not being folded until it is fixed or \
                     moved aside"
                );
                return None;
            }
        };
        let seen = stamp(&path);
        Some(Ids {
            path,
            game_dir: game_dir.map(Path::to_path_buf),
            reg,
            game,
            unsaved: false,
            seen,
            #[cfg(test)]
            fail_save: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn registry(&self) -> &Registry {
        &self.reg
    }

    /// Every id-bearing file the client writes, in the two places it writes
    /// them.
    ///
    /// The dumps land in the game folder itself and the loot filters under
    /// `userdata/`. Found by walking the directories rather than by being
    /// told: `eqldb.json` names two inventory dumps while three have been
    /// folded and a fourth character's pair has been sitting on disk unread,
    /// which is what a list of paths maintained by hand does over time.
    pub fn sources(&self) -> Vec<(PathBuf, Source)> {
        self.game_dir.as_deref().map(sources_in).unwrap_or_default()
    }

    /// Read every source and say which have something new in them.
    ///
    /// The digest and the row count are both taken, because the reason a file
    /// is being re-folded is worth printing: a changed row count is a new
    /// capture, an identical count with a different digest is an edit in
    /// place, and the second used to be invisible.
    pub fn survey(&self) -> (Vec<Candidate>, Vec<String>) {
        let mut found = Vec::new();
        let mut failures = Vec::new();
        for (path, kind) in self.sources() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let Ok(bytes) = std::fs::read(&path) else {
                failures.push(format!("{name}: could not be read"));
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let rows = match norrlog_core::itemids::read(kind, &text) {
                Ok(rows) => rows,
                Err(e) => {
                    failures.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let sha = digest(&bytes);
            let change = self.reg.change(&name, rows.len(), &sha);
            found.push(Candidate {
                path,
                name,
                kind,
                change,
            });
        }
        (found, failures)
    }

    /// Fold in whatever has changed, and write the result.
    ///
    /// Writes only when something was folded. An unchanged sweep must not
    /// rewrite the file: readers watch its mtime, and a registry that appears
    /// to change every minute is a registry nobody can tell has changed.
    pub fn sweep(&mut self, today: &str) -> Sweep {
        let (found, failures) = self.survey();
        let mut sweep = Sweep {
            looked_at: found.len(),
            failures,
            ..Default::default()
        };
        let moved = stamp(&self.path) != self.seen;
        if !moved && !self.unsaved && !found.iter().any(|c| c.change.worth_folding()) {
            return sweep;
        }
        // Something to do: take the lock, and do it on top of the record as
        // it is now, which another process may have written since this one
        // last read it. Surveyed again for the same reason.
        let _turn = match crate::files::lock_beside(&self.path.with_file_name(FILE)) {
            Ok(l) => l,
            Err(e) => {
                sweep.failures.push(format!("{}: {e}", self.path.display()));
                return sweep;
            }
        };
        if let Err(e) = self.reload() {
            sweep.failures.push(e.to_string());
            return sweep;
        }
        let (found, failures) = self.survey();
        sweep.looked_at = found.len();
        sweep.failures = failures;
        for c in found.into_iter().filter(|c| c.change.worth_folding()) {
            let Ok(bytes) = std::fs::read(&c.path) else {
                sweep
                    .failures
                    .push(format!("{}: vanished mid-sweep", c.name));
                continue;
            };
            // Re-read rather than carried from the survey: the file may have
            // been rewritten between the two, and folding rows under a digest
            // they did not come from would mark the new version as read.
            let sha = digest(&bytes);
            let rows = match norrlog_core::itemids::read(c.kind, &String::from_utf8_lossy(&bytes)) {
                Ok(rows) => rows,
                Err(e) => {
                    sweep.failures.push(format!("{}: {e}", c.name));
                    continue;
                }
            };
            let stats = self.reg.fold(&c.name, c.kind, &rows, &sha, today);
            // The reason travels with the file. A changed row count is a new
            // capture and an identical count with a different digest is an
            // edit in place, and the second was invisible until it was said.
            let why = match &c.change {
                Change::New => "first time".to_string(),
                Change::Changed(reason) => reason.clone(),
                Change::Unchanged => unreachable!("filtered above"),
            };
            sweep.folded.push(format!(
                "{} ({}, {} rows, {why}, {} new)",
                c.name,
                c.kind.label(),
                stats.rows,
                stats.added
            ));
            sweep.added += stats.added;
            sweep.updated += stats.updated;
            sweep.notes.extend(stats.notes);
        }
        if sweep.changed_anything() || self.unsaved {
            if let Err(e) = self.commit() {
                sweep.failures.push(format!("{}: {e}", self.path.display()));
            }
        }
        sweep
    }

    /// Take on an accumulator written before this one, once.
    ///
    /// The record it replaces held every grade in one `grades_held` list,
    /// whichever file stated it — so it claimed 336 items were *held* at
    /// grades that only a loot filter had ever seen, on a corpse. Where a row
    /// has only ever been read out of a loot filter that is provably what
    /// happened, and those grades move to `grades_seen`.
    ///
    /// Rows that also have an inventory behind them are left as they are. The
    /// provenance was not recorded and cannot be recovered from the result,
    /// and dropping the grades instead would throw away 1,371 of them across
    /// 983 items that no dump on disk still restates. Re-folding the live
    /// files over the top corrects every row still in evidence.
    pub fn adopt(&mut self, legacy: &Path) -> anyhow::Result<(usize, usize)> {
        let text = std::fs::read_to_string(legacy)?;
        let old: Registry = serde_json::from_str(&text)?;
        // A record that names its game is only taken by that game's. One
        // that names none is taken on the word of whoever ran this, which is
        // what `--game` is for.
        if let Some(g) = declared(&old).filter(|g| *g != Game::Unknown && *g != self.game) {
            anyhow::bail!(
                "{} holds {} ids and this record is {}'s",
                legacy.display(),
                g.slug(),
                self.game.slug()
            );
        }
        let _turn = crate::files::lock_beside(&self.path.with_file_name(FILE))?;
        self.reload()?;
        let mut corrected = 0;
        let mut taken = 0;
        for mut e in old.items {
            if self.reg.items.iter().any(|h| h.item_id == e.item_id) {
                continue;
            }
            let only_filters = !e.sources.is_empty()
                && e.sources
                    .iter()
                    .all(|s| Source::of_filename(s) == Some(Source::LootFilter));
            if only_filters && !e.grades_held.is_empty() {
                e.grades_seen.append(&mut e.grades_held);
                e.grades_seen.sort_unstable();
                e.grades_seen.dedup();
                corrected += 1;
            }
            self.reg.items.push(e);
            taken += 1;
        }
        self.reg.items.sort_by_key(|e| e.item_id);
        self.reg.reindex();
        for s in old.sources {
            if !self.reg.sources.iter().any(|h| h.file == s.file) {
                self.reg.sources.push(s);
            }
        }
        self.reg.sources.sort_by(|a, b| a.file.cmp(&b.file));
        self.commit()?;
        Ok((taken, corrected))
    }

    /// Take on whatever another process has saved since this one last read
    /// the file. Called with the lock held.
    ///
    /// Anything this process folded but failed to save is carried over on
    /// top, so a failed save is not undone by the read that follows it.
    fn reload(&mut self) -> anyhow::Result<()> {
        let Some(mut disk) = read_registry(&self.path)? else {
            // Gone, or never written: what this process holds is all there
            // is, and the next save puts it back.
            self.seen = None;
            return Ok(());
        };
        if declared(&disk) != Some(self.game) {
            anyhow::bail!(
                "{} now says its ids are {:?}'s, not {}'s; not folding into it",
                self.path.display(),
                disk.game,
                self.game.slug()
            );
        }
        if self.unsaved {
            merge(&mut disk, &self.reg);
        }
        self.reg = disk;
        self.seen = stamp(&self.path);
        Ok(())
    }

    /// Save, and remember a failure, so the next sweep tries again. Called
    /// with the lock held.
    fn commit(&mut self) -> anyhow::Result<()> {
        self.unsaved = true;
        self.save()?;
        self.unsaved = false;
        self.seen = stamp(&self.path);
        Ok(())
    }

    /// Replace the registry in one step, or not at all.
    ///
    /// `fs::write` truncates and then writes, which leaves the file wrong for
    /// as long as the write takes and wrong for good if the process dies
    /// part-way. The accumulator this replaces was torn exactly that way when
    /// two folders ran at once, and what landed did not parse — so every
    /// window the item reader looked at afterwards failed with a JSON error
    /// naming a line in a file nobody was looking at.
    ///
    /// Staged beside the target rather than in the temp directory, because a
    /// rename is only atomic within a filesystem and across one it is a copy
    /// — which is the thing being avoided. Under a name of this write's own;
    /// see [`crate::files`].
    fn save(&mut self) -> anyhow::Result<()> {
        #[cfg(test)]
        if std::mem::take(&mut self.fail_save) {
            anyhow::bail!("a save made to fail");
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut bytes = serde_json::to_vec_pretty(&self.reg)?;
        bytes.push(b'\n');
        crate::files::replace_file(&self.path, &bytes)?;
        Ok(())
    }
}

/// The id-bearing files in a game folder; see [`Ids::sources`].
fn sources_in(game: &Path) -> Vec<(PathBuf, Source)> {
    let mut out = Vec::new();
    for dir in [game.to_path_buf(), game.join("userdata")] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            if let Some(kind) = Source::of_filename(&name) {
                out.push((path, kind));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Every file a sweep of `game_dir` reads or writes: each game's record,
/// the lock they share, and the dumps and loot filters themselves.
///
/// For an export to refuse as its destination. Each game's record and not
/// only the current one's: any of them is the only copy of ids whose dumps
/// are gone. Listed fresh each time, because a dump can appear between two
/// checks.
pub fn files_read(game_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = [Game::EverQuestLegends, Game::EverQuest, Game::Unknown]
        .into_iter()
        .filter_map(|g| crate::paths::config_file(file_for(g)))
        .collect();
    if let Some(shared) = crate::paths::config_file(FILE) {
        let mut lock = shared.into_os_string();
        lock.push(".lock");
        out.push(lock.into());
    }
    out.extend(
        game_dir
            .map(sources_in)
            .unwrap_or_default()
            .into_iter()
            .map(|(p, _)| p),
    );
    out
}

/// Move a shared record that declares another game to that game's file.
///
/// Before each game had a file of its own, every game's sweep used
/// `item-ids.json`, and the last one to open it wrote its game into it. A
/// record that says it is EverQuest's (or unknown's) is that game's, so it
/// goes where that game now looks; Legends then starts from nothing rather
/// than from ids it cannot vouch for. When that game already has a file,
/// nothing moves and Legends refuses the shared one, said in words.
///
/// Called with the lock held.
fn settle(shared: &Path) {
    let Ok(Some(reg)) = read_registry(shared) else {
        return;
    };
    let Some(game) = declared(&reg).filter(|g| *g != Game::EverQuestLegends) else {
        return;
    };
    let target = shared.with_file_name(file_for(game));
    if target.exists() {
        return;
    }
    match std::fs::rename(shared, &target) {
        Ok(()) => eprintln!(
            "[norrlogd] item ids: {} held {} ids, and is now {}; Legends keeps its own",
            shared.display(),
            game.slug(),
            target.display()
        ),
        Err(e) => eprintln!(
            "[norrlogd] item ids: {} holds {} ids and could not be moved to {}: {e}",
            shared.display(),
            game.slug(),
            target.display()
        ),
    }
}

/// The record at `path`; `None` only when there is no file there.
fn read_registry(path: &Path) -> anyhow::Result<Option<Registry>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => anyhow::bail!("{} cannot be read ({e})", path.display()),
    };
    match serde_json::from_str::<Registry>(&text) {
        Ok(r) => Ok(Some(r)),
        Err(e) => anyhow::bail!("{} will not parse ({e})", path.display()),
    }
}

/// When the file was last written, and how long it is: enough to notice
/// another process saving it.
fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Add everything `ours` knows to `into`, removing nothing.
///
/// Used only for what a failed save left in memory. Where the two disagree
/// on something only one can be — an item's canonical name, its icon, a
/// file's latest digest — what is on disk stands, and a name of ours that
/// differs is kept as another name for the id.
fn merge(into: &mut Registry, ours: &Registry) {
    for e in &ours.items {
        let Some(have) = into.items.iter_mut().find(|h| h.item_id == e.item_id) else {
            into.items.push(e.clone());
            continue;
        };
        have.grades_held.extend(&e.grades_held);
        have.grades_seen.extend(&e.grades_seen);
        have.sources.extend(e.sources.iter().cloned());
        for name in e.names() {
            if name != have.item && !have.also_known_as.iter().any(|a| a == name) {
                have.also_known_as.push(name.to_string());
            }
        }
        have.icon_id = have.icon_id.or(e.icon_id);
        for list in [&mut have.grades_held, &mut have.grades_seen] {
            list.sort_unstable();
            list.dedup();
        }
        have.sources.sort();
        have.sources.dedup();
    }
    into.items.sort_by_key(|e| e.item_id);
    into.reindex();
    for s in &ours.sources {
        let Some(have) = into.sources.iter_mut().find(|h| h.file == s.file) else {
            into.sources.push(s.clone());
            continue;
        };
        for f in &s.folds {
            if !have.folds.iter().any(|h| h.sha == f.sha) {
                have.folds.push(f.clone());
            }
        }
        have.new_ids = have.folds.iter().map(|f| f.new_ids).sum();
    }
    into.sources.sort_by(|a, b| a.file.cmp(&b.file));
}

/// The same digest the record has always used: sha256, truncated. Short enough
/// to read in a listing, and only ever compared against itself.
pub fn digest(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())[..16].to_string()
}

/// Today, as the record writes dates.
///
/// UTC, because `time` is built here without the local-offset feature and a
/// fold's date is a note in a history block rather than anything a
/// calculation rests on. It is off by at most a day, and says so by being the
/// same everywhere.
pub fn today() -> String {
    let t = time::OffsetDateTime::now_utc();
    format!("{:04}-{:02}-{:02}", t.year(), t.month() as u8, t.day())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "norrlogd-ids-{}-{tag}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn ids_at(dir: &Path, game: &Path) -> Ids {
        let mut reg = Registry::default();
        reg.declare_game(Game::EverQuestLegends);
        Ids {
            path: dir.join(FILE),
            game_dir: Some(game.to_path_buf()),
            reg,
            game: Game::EverQuestLegends,
            unsaved: false,
            seen: None,
            fail_save: false,
        }
    }

    /// A registry that is there but cannot be read is not taken for an
    /// empty one, and is left exactly as it was.
    #[test]
    fn an_unreadable_registry_is_not_opened_or_touched() {
        let game = a_game_folder("unreadable");
        let dir = tmpdir("unreadable-cfg");
        let path = dir.join(FILE);
        let bytes = b"{\"items\": [\xff\xfe not utf-8".to_vec();
        std::fs::write(&path, &bytes).unwrap();
        assert!(Ids::open_at(path.clone(), Some(&game), Game::EverQuestLegends).is_none());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        // Absent is different: that one starts empty.
        let fresh = dir.join("absent.json");
        assert!(Ids::open_at(fresh, Some(&game), Game::EverQuestLegends).is_some());
    }

    /// A save that fails is tried again by the next sweep, though that sweep
    /// finds nothing new to fold.
    #[test]
    fn a_failed_save_is_retried_by_the_next_sweep() {
        let game = a_game_folder("retry");
        let dir = tmpdir("retry-cfg");
        let mut ids = ids_at(&dir, &game);
        ids.fail_save = true;
        let first = ids.sweep("2026-09-06");
        assert_eq!(first.added, 2);
        assert!(!first.failures.is_empty(), "the save should have failed");
        assert!(!ids.path().exists());

        let second = ids.sweep("2026-09-06");
        assert!(!second.changed_anything(), "nothing new to fold");
        assert!(second.failures.is_empty(), "{:?}", second.failures);
        let saved: Registry =
            serde_json::from_str(&std::fs::read_to_string(ids.path()).unwrap()).unwrap();
        assert_eq!(saved.items.len(), 2);

        // And once saved, a quiet sweep writes nothing.
        let before = std::fs::metadata(ids.path()).unwrap().modified().unwrap();
        ids.sweep("2026-09-06");
        assert_eq!(
            std::fs::metadata(ids.path()).unwrap().modified().unwrap(),
            before
        );
    }

    fn a_game_folder(tag: &str) -> PathBuf {
        let game = tmpdir(tag);
        std::fs::create_dir_all(game.join("userdata")).unwrap();
        std::fs::write(
            game.join("Tharn_halas-Inventory.txt"),
            "Location\tName\tID\tCount\tSlots\r\n\
             Any Slot\tBoots of the Long Road +1\t177708\t1\t10\r\n\
             Any Slot-Slot1\tEmpty\t0\t0\t0\r\n",
        )
        .unwrap();
        std::fs::write(
            game.join("userdata").join("LF_Tharn_halas.ini"),
            "#ITEM_ID^FILTER_ID^ICON_ID^ITEM_NAME\r\n13408^2^817^Rat Meat\r\n",
        )
        .unwrap();
        // Neither of these carries item ids, and both sit in the same folders.
        std::fs::write(game.join("eqlog_Tharn_halas.txt"), "[Sun] Hello\n").unwrap();
        std::fs::write(game.join("userdata").join("UI_Tharn_halas.ini"), "x=1\n").unwrap();
        game
    }

    #[test]
    fn both_folders_are_searched_and_nothing_else_is_taken() {
        let game = a_game_folder("sources");
        let dir = tmpdir("sources-cfg");
        let ids = ids_at(&dir, &game);
        let found = ids.sources();
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().any(|(_, k)| *k == Source::Inventory));
        assert!(found.iter().any(|(_, k)| *k == Source::LootFilter));
    }

    #[test]
    fn a_sweep_folds_once_and_then_says_nothing() {
        let game = a_game_folder("sweep");
        let dir = tmpdir("sweep-cfg");
        let mut ids = ids_at(&dir, &game);

        let first = ids.sweep("2026-09-06");
        assert_eq!(first.looked_at, 2);
        assert_eq!(first.folded.len(), 2);
        assert_eq!(first.added, 2);
        assert!(ids.path().exists());

        let again = ids.sweep("2026-09-06");
        assert!(!again.changed_anything());
        assert_eq!(again.added, 0);
    }

    #[test]
    fn a_new_dump_that_lost_an_item_still_adds_to_the_record() {
        let game = a_game_folder("shrink");
        let dir = tmpdir("shrink-cfg");
        let mut ids = ids_at(&dir, &game);
        ids.sweep("2026-09-06");

        // The character sold the boots and looted a hammer.
        std::fs::write(
            game.join("Tharn_halas-Inventory.txt"),
            "Location\tName\tID\tCount\tSlots\r\nAny Slot\tRusty Hammer\t9001\t1\t10\r\n",
        )
        .unwrap();
        let second = ids.sweep("2026-09-07");
        assert_eq!(second.added, 1);
        let held: Vec<u32> = ids.registry().items.iter().map(|e| e.item_id).collect();
        assert!(
            held.contains(&177708),
            "the sold item kept its id: {held:?}"
        );
        assert!(held.contains(&9001));
    }

    #[test]
    fn a_file_of_the_wrong_shape_is_reported_and_the_rest_still_fold() {
        let game = a_game_folder("bad");
        let dir = tmpdir("bad-cfg");
        std::fs::write(
            game.join("Broken_halas-Inventory.txt"),
            "not a dump at all\r\n",
        )
        .unwrap();
        let mut ids = ids_at(&dir, &game);
        let s = ids.sweep("2026-09-06");
        assert_eq!(s.failures.len(), 1, "{:?}", s.failures);
        assert!(s.failures[0].starts_with("Broken_halas-Inventory.txt"));
        assert_eq!(s.folded.len(), 2);
    }

    #[test]
    fn the_registry_is_replaced_whole() {
        let game = a_game_folder("atomic");
        let dir = tmpdir("atomic-cfg");
        let mut ids = ids_at(&dir, &game);
        ids.sweep("2026-09-06");
        let text = std::fs::read_to_string(ids.path()).unwrap();
        serde_json::from_str::<Registry>(&text).expect("a saved registry parses");
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "no leftover staging file");
    }

    /// Two processes on one record: what one saves, the other's next save
    /// keeps, though it read the record before that save happened.
    #[test]
    fn a_save_keeps_what_another_process_saved_since() {
        let game = a_game_folder("two-writers");
        let dir = tmpdir("two-writers-cfg");
        // The daemon, holding the record as it was when it started.
        let mut daemon = ids_at(&dir, &game);
        daemon.sweep("2026-09-06");
        // A one-shot adoption, in another process, adds an id.
        let legacy = dir.join("legacy.json");
        std::fs::write(
            &legacy,
            r#"{"note":"","game":"everquest-legends","key":"item_id","sources":[],"items":[
                {"item_id":1002,"item":"Cloth Veil","grades_held":[],
                 "sources":["LF_Tharn_freeport.ini"]}]}"#,
        )
        .unwrap();
        let mut oneshot = ids_at(&dir, &game);
        oneshot.adopt(&legacy).unwrap();
        // Then a new dump turns up and the daemon folds it.
        std::fs::write(
            game.join("Tharn_halas-Inventory.txt"),
            "Location\tName\tID\tCount\tSlots\r\nAny Slot\tRusty Hammer\t9001\t1\t10\r\n",
        )
        .unwrap();
        daemon.sweep("2026-09-07");
        let saved: Registry =
            serde_json::from_str(&std::fs::read_to_string(daemon.path()).unwrap()).unwrap();
        let held: Vec<u32> = saved.items.iter().map(|e| e.item_id).collect();
        assert!(held.contains(&1002), "the adopted id survived: {held:?}");
        assert!(held.contains(&9001), "and the new one was added: {held:?}");
        assert!(held.contains(&177708), "{held:?}");
    }

    /// Writers that run at once, each from its own view of the record,
    /// lose nothing between them.
    #[test]
    fn interleaved_writers_lose_nothing() {
        let game = a_game_folder("interleaved");
        let dir = tmpdir("interleaved-cfg");
        let writers: Vec<_> = (0..8u32)
            .map(|n| {
                let (dir, game) = (dir.clone(), game.clone());
                std::thread::spawn(move || {
                    let legacy = dir.join(format!("legacy-{n}.json"));
                    std::fs::write(
                        &legacy,
                        format!(
                            r#"{{"note":"","game":"everquest-legends","key":"item_id",
                                "sources":[],"items":[{{"item_id":{},"item":"Thing {n}",
                                "sources":[]}}]}}"#,
                            50_000 + n
                        ),
                    )
                    .unwrap();
                    let mut ids = ids_at(&dir, &game);
                    ids.adopt(&legacy).unwrap();
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let saved: Registry =
            serde_json::from_str(&std::fs::read_to_string(dir.join(FILE)).unwrap()).unwrap();
        for n in 0..8u32 {
            assert!(
                saved.items.iter().any(|e| e.item_id == 50_000 + n),
                "writer {n}'s id is missing"
            );
        }
    }

    /// A record of one item, declaring `game`.
    fn a_record(game: &str, id: u32) -> String {
        format!(
            r#"{{"note":"","game":"{game}","key":"item_id","sources":[],
                "items":[{{"item_id":{id},"item":"Thing","sources":[]}}]}}"#
        )
    }

    /// Each game folds into its own file, and the shared one that says it is
    /// EverQuest's is moved to EverQuest's file rather than taken by Legends.
    #[test]
    fn each_game_keeps_its_own_record() {
        let game = a_game_folder("per-game");
        let dir = tmpdir("per-game-cfg");
        std::fs::write(dir.join(FILE), a_record("everquest", 7)).unwrap();

        let eql = Ids::open_at(dir.join(FILE), None, Game::EverQuestLegends).unwrap();
        assert!(eql.registry().items.is_empty(), "EverQuest's id stayed out");
        let moved = dir.join(file_for(Game::EverQuest));
        let held: Registry =
            serde_json::from_str(&std::fs::read_to_string(&moved).unwrap()).unwrap();
        assert_eq!(held.items[0].item_id, 7, "and went to EverQuest's file");

        let mut eq = Ids::open_at(moved.clone(), Some(&game), Game::EverQuest).unwrap();
        eq.sweep("2026-09-06");
        assert_eq!(eq.registry().items.len(), 3);
        assert!(!dir.join(FILE).exists(), "Legends' record was not written");
    }

    /// A record that says another game, with nowhere to move it, is refused
    /// and left as it was.
    #[test]
    fn a_record_of_another_game_is_refused() {
        let dir = tmpdir("refused-cfg");
        let theirs = a_record("everquest", 7);
        std::fs::write(dir.join(FILE), &theirs).unwrap();
        std::fs::write(
            dir.join(file_for(Game::EverQuest)),
            a_record("everquest", 8),
        )
        .unwrap();
        assert!(Ids::open_at(dir.join(FILE), None, Game::EverQuestLegends).is_none());
        assert_eq!(std::fs::read_to_string(dir.join(FILE)).unwrap(), theirs);
        // And a Legends file that says it is Legends' is opened as ever.
        std::fs::write(dir.join(FILE), a_record("everquest-legends", 9)).unwrap();
        let eql = Ids::open_at(dir.join(FILE), None, Game::EverQuestLegends).unwrap();
        assert_eq!(eql.registry().items[0].item_id, 9);
    }

    /// Adoption takes a record only into the game it names.
    #[test]
    fn adoption_refuses_another_game_s_record() {
        let game = a_game_folder("adopt-game");
        let dir = tmpdir("adopt-game-cfg");
        let legacy = dir.join("legacy.json");
        std::fs::write(&legacy, a_record("everquest", 7)).unwrap();
        let mut ids = ids_at(&dir, &game);
        assert!(ids.adopt(&legacy).is_err());
        assert!(ids.registry().items.is_empty());
    }

    /// Adoption is the one place a grade moves between the two lists.
    #[test]
    fn adopting_the_old_record_files_filter_only_grades_as_seen() {
        let game = a_game_folder("adopt");
        let dir = tmpdir("adopt-cfg");
        let legacy = dir.join("legacy.json");
        std::fs::write(
            &legacy,
            r#"{"note":"","game":"eqlegends","key":"item_id","sources":[],"items":[
                {"item_id":1002,"item":"Cloth Veil","grades_held":[0,1,2],
                 "sources":["LF_Tharn_freeport.ini"]},
                {"item_id":5214,"item":"Morning Star","grades_held":[0,4],
                 "sources":["LF_Tharn_freeport.ini","Tharn_freeport-Inventory.txt"]}]}"#,
        )
        .unwrap();
        let mut ids = ids_at(&dir, &game);
        let (taken, corrected) = ids.adopt(&legacy).unwrap();
        assert_eq!((taken, corrected), (2, 1));

        let veil = ids
            .registry()
            .items
            .iter()
            .find(|e| e.item_id == 1002)
            .unwrap();
        assert!(
            veil.grades_held.is_empty(),
            "never held, only seen on a corpse"
        );
        assert_eq!(veil.grades_seen, vec![0, 1, 2]);

        let star = ids
            .registry()
            .items
            .iter()
            .find(|e| e.item_id == 5214)
            .unwrap();
        assert_eq!(
            star.grades_held,
            vec![0, 4],
            "an inventory row is behind these"
        );
    }

    #[test]
    fn adoption_never_overwrites_an_id_already_known() {
        let game = a_game_folder("adopt-twice");
        let dir = tmpdir("adopt-twice-cfg");
        let mut ids = ids_at(&dir, &game);
        ids.sweep("2026-09-06");
        let legacy = dir.join("legacy.json");
        std::fs::write(
            &legacy,
            r#"{"note":"","game":"eqlegends","key":"item_id","sources":[],"items":[
                {"item_id":177708,"item":"Something Else","grades_held":[9],
                 "sources":["LF_Old_server.ini"]}]}"#,
        )
        .unwrap();
        let (taken, _) = ids.adopt(&legacy).unwrap();
        assert_eq!(taken, 0);
        let boots = ids
            .registry()
            .items
            .iter()
            .find(|e| e.item_id == 177708)
            .unwrap();
        assert_eq!(boots.item, "Boots of the Long Road");
    }
}
