//! The engine as it stood after reading a log, kept so the next start reads
//! only what the game wrote since.
//!
//! Reading a long log from the top is most of a start: 12 million lines, a
//! year and more of play, took a minute and a half, every time. A checkpoint
//! is the engine's whole state with the [`Mark`] of how far it had read, so a
//! start that finds one for its log loads it and reads on from the mark.
//!
//! A checkpoint is only as good as what made it, so it is used only when all
//! of that still holds; otherwise the log is read from the top, as before,
//! and a new checkpoint is written:
//!
//! - **The same engine.** A change to the parser or the engine can change
//!   what a line means, so the key carries a fingerprint, taken when the
//!   daemon is built, of the code that decides it: the engine's crates
//!   (`norrlog_engine::FINGERPRINT`), norrlogd's engine side and the
//!   locked dependencies (see build.rs). A build that changes only the app,
//!   the server or the collector keeps the checkpoint; one that touches
//!   the engine reads the log once.
//! - **The same log, only grown.** The file's identity, and a fingerprint of
//!   the part read, must match the mark; a log rotated, truncated or
//!   replaced is read again.
//! - **The same inputs.** The engine reads the spell files and the recipe
//!   books once, when it starts, and acts on them while reading. Their
//!   contents are digested then, before the engine reads them ([`Loaded`]),
//!   and every checkpoint the run writes carries that digest: a spell file
//!   the game replaces mid-session does not relabel what was read with the
//!   old one, and a replacement of the same size within the same second is
//!   still a different file. A handful of hand-made config files (marks,
//!   classes, modules, task and quest definitions) are read again as they
//!   change, so for them the size and time at the save is what counts.
//!
//! The file is one header line of JSON, checked before the rest is touched,
//! then the engine as gzipped JSON. Checkpoints are derived state, kept in
//! the data directory beside the history, and safe to delete.

use crate::engine::Engine;
use crate::tail::Mark;
use anyhow::Context as _;
use norrlog_core::game::Game;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// Bumped when the file's layout changes; a file of another format is
/// ignored.
const FORMAT: u32 = 2;

/// The config files whose contents the engine acts on as it reads.
const CONFIG_INPUTS: &[&str] = &[
    "buff-marks.json",
    "actor-marks.json",
    "actor-classes.json",
    "class-modules.json",
    "tasks.json",
    "sky-quests.json",
    "questline-ticks.json",
];

/// What a log is being read as: enough to say, at any moment, what a
/// checkpoint made now has to be keyed on.
#[derive(Debug, Clone)]
pub struct Reading {
    pub log: PathBuf,
    pub player: String,
    pub game: Game,
    /// What the engine was started with; see [`Loaded`].
    pub loaded: Loaded,
}

impl Reading {
    pub fn key(&self) -> Key {
        Key::now(&self.log, &self.player, self.game, &self.loaded)
    }
}

/// The inputs an engine read once, at its start: each file's name and a
/// digest of its contents, or none where it was not there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loaded(Vec<(String, Option<String>)>);

impl Loaded {
    /// The spell files in `game_dir`, the recipe books in `books` and the
    /// quest guides in `guides`. Take
    /// it before the engine reads them: a file replaced in between then
    /// fails to match at the next start, which reads the log again, where
    /// taking it after could label what was read with what was not.
    pub fn take(game_dir: Option<&Path>, books: &[PathBuf], guides: &[PathBuf]) -> Loaded {
        let mut v = Vec::new();
        for name in ["spells_us.txt", "spells_us_str.txt"] {
            v.push((name.into(), game_dir.and_then(|d| digest(&d.join(name)))));
        }
        for b in books {
            let name = b.file_name().map(|n| n.to_string_lossy().into_owned());
            v.push((
                format!("recipe-books/{}", name.unwrap_or_default()),
                digest(b),
            ));
        }
        // Only the names a guide uses are kept as the log is read, so a
        // guide added or changed reads the log again.
        for g in guides {
            let name = g.file_name().map(|n| n.to_string_lossy().into_owned());
            v.push((format!("guides/{}", name.unwrap_or_default()), digest(g)));
        }
        Loaded(v)
    }
}

/// A file's contents, as SHA-256 in hex; none when it cannot be read.
pub(crate) fn digest(path: &Path) -> Option<String> {
    use sha2::Digest as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The engine this program was built with (see the module's notes):
/// compiled in, so a daemon still running when a new build lands keeps
/// writing checkpoints keyed on its own engine.
fn this_build() -> String {
    format!(
        "engine {} {:016x}",
        env!("NORRLOG_ENGINE_HASH"),
        norrlog_engine::FINGERPRINT
    )
}

/// Everything a checkpoint has to have been made under to be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    /// The engine's fingerprint.
    build: String,
    game: String,
    player: String,
    log: String,
    /// What the engine read at its start, by content.
    loaded: Loaded,
    /// Each config file's name with its size and modification time, or none
    /// where it does not exist.
    inputs: Vec<(String, Option<(u64, i64)>)>,
}

impl Key {
    /// The key for reading `log` as `player` of `game`, by an engine
    /// started with `loaded`, with the config files as they stand now.
    pub fn now(log: &Path, player: &str, game: Game, loaded: &Loaded) -> Key {
        let mut inputs: Vec<(String, Option<(u64, i64)>)> = Vec::new();
        for name in CONFIG_INPUTS {
            let at = crate::paths::config_file(name);
            inputs.push(((*name).into(), at.as_deref().and_then(stamp)));
        }
        Key {
            build: this_build(),
            game: format!("{game:?}"),
            player: player.to_string(),
            log: log.display().to_string(),
            loaded: loaded.clone(),
            inputs,
        }
    }
}

/// A file's size and modification time, in seconds.
fn stamp(path: &Path) -> Option<(u64, i64)> {
    let m = std::fs::metadata(path).ok()?;
    let secs = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some((m.len(), secs))
}

#[derive(Debug, Serialize, Deserialize)]
struct Header {
    format: u32,
    key: Key,
    mark: Mark,
}

/// Where `log`'s checkpoint is kept: named for the log's path, so each log
/// followed keeps its own.
pub fn path_for(log: &Path) -> Option<PathBuf> {
    let name = log.file_stem()?.to_string_lossy().into_owned();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in log.as_os_str().as_encoded_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    crate::paths::data_file(&format!("checkpoints/{name}-{h:016x}.ckpt"))
}

/// The engine's state, as a checkpoint holds it. Taken under the engine's
/// lock; [`write()`] does the slow part without it.
pub fn encode(engine: &Engine) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(engine)?)
}

/// Write a checkpoint of `encoded` (from [`encode`]) read as far as `mark`.
/// Written beside the old one and renamed over it, so a start never finds
/// half a file.
pub fn write(path: &Path, key: &Key, mark: Mark, encoded: &[u8]) -> anyhow::Result<u64> {
    let dir = path.parent().context("checkpoint path has no directory")?;
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("ckpt.tmp");
    {
        let file = std::fs::File::create(&tmp)?;
        let mut out = std::io::BufWriter::new(file);
        let header = Header {
            format: FORMAT,
            key: key.clone(),
            mark,
        };
        serde_json::to_writer(&mut out, &header)?;
        out.write_all(b"\n")?;
        let mut gz = flate2::write::GzEncoder::new(out, flate2::Compression::fast());
        gz.write_all(encoded)?;
        gz.finish()?.flush()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(std::fs::metadata(path).map_or(0, |m| m.len()))
}

/// Why a checkpoint was not used, for the daemon log.
#[derive(Debug)]
pub enum Miss {
    /// There is none for this log.
    None,
    /// Made by another build, for other inputs, or in another format.
    Stale,
    /// The log is not the one it was made from, or is shorter now.
    LogChanged,
    /// It could not be read.
    Broken(String),
}

impl std::fmt::Display for Miss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Miss::None => write!(f, "none yet"),
            Miss::Stale => write!(f, "made by another build or with other settings"),
            Miss::LogChanged => write!(f, "the log was replaced or cut short since"),
            Miss::Broken(e) => write!(f, "unreadable: {e}"),
        }
    }
}

/// The longest header line read. A real one is a few hundred bytes.
const MAX_HEADER: u64 = 64 * 1024;

/// The most a checkpoint may unpack to: 2 GiB. A 1.4 GB log's is 16.5 MB
/// packed; this is only there so a damaged or hostile file cannot make the
/// daemon allocate without end. Past it the log is read from the start.
const MAX_JSON: u64 = 2 << 30;

/// The engine saved at `path` and how far it had read `log`, when it was
/// made under `key` and the log has only grown since.
pub fn load(path: &Path, key: &Key, log: &Path) -> Result<(Mark, Engine), Miss> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Miss::None),
        Err(e) => return Err(Miss::Broken(e.to_string())),
    };
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut line = String::new();
    (&mut reader)
        .take(MAX_HEADER)
        .read_line(&mut line)
        .map_err(|e| Miss::Broken(e.to_string()))?;
    if !line.ends_with('\n') {
        return Err(Miss::Broken("no header line".into()));
    }
    let header: Header = serde_json::from_str(&line).map_err(|e| Miss::Broken(e.to_string()))?;
    if header.format != FORMAT || header.key != *key {
        return Err(Miss::Stale);
    }
    if !header.mark.is_start_of(log) {
        return Err(Miss::LogChanged);
    }
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(reader)
        .take(MAX_JSON + 1)
        .read_to_end(&mut json)
        .map_err(|e| Miss::Broken(e.to_string()))?;
    if json.len() as u64 > MAX_JSON {
        return Err(Miss::Broken(format!(
            "it unpacks to more than {} MB",
            MAX_JSON >> 20
        )));
    }
    let engine: Engine = serde_json::from_slice(&json).map_err(|e| Miss::Broken(e.to_string()))?;
    Ok((header.mark, engine))
}

#[cfg(test)]
mod tests {
    use super::*;
    use norrlog_core::spell::SpellDb;

    const SAMPLE: &str = include_str!("testdata/checkpoint-sample.log");

    /// A file that is one endless line is refused without reading it all.
    #[test]
    fn a_header_with_no_end_is_broken_not_read_whole() {
        let dir = std::env::temp_dir().join(format!("norrlog-ckpt-header-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let at = dir.join("c.ckpt");
        std::fs::write(&at, vec![b'{'; (MAX_HEADER as usize) * 2]).unwrap();
        let log = dir.join("eqlog_Tharn_test.txt");
        std::fs::write(&log, "x\n").unwrap();
        let key = Key::now(&log, "Tharn", Game::EverQuest, &Loaded::default());
        assert!(matches!(load(&at, &key, &log), Err(Miss::Broken(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A spell file the game replaces during a session, with one of the same
    /// size and time, does not let the next start take a checkpoint made
    /// with the old one: the key carries what was read, not what is there
    /// at the save.
    #[test]
    fn a_spell_file_replaced_mid_session_is_not_mistaken_for_the_one_read() {
        let dir = std::env::temp_dir().join(format!("norrlog-ckpt-spells-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let spells = dir.join("spells_us.txt");
        std::fs::write(&spells, "1^Minor Healing^\n").unwrap();
        let when = std::fs::metadata(&spells).unwrap().modified().unwrap();
        let log = dir.join("eqlog_Tharn_test.txt");
        std::fs::write(&log, SAMPLE).unwrap();

        // Started with the first file; the game replaces it, same length,
        // same second; the run's checkpoint is written after.
        let started = Loaded::take(Some(&dir), &[], &[]);
        std::fs::write(&spells, "1^Major Healing^\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&spells)
            .unwrap()
            .set_modified(when)
            .unwrap();
        let mut e = fresh();
        let mut f = crate::tail::Follower::open(&log).unwrap();
        f.read_available(|l| e.push_line(l)).unwrap();
        let at = dir.join("s.ckpt");
        let run = Key::now(&log, "Tharn", Game::EverQuest, &started);
        write(&at, &run, f.mark(), &encode(&e).unwrap()).unwrap();

        // The next start reads the new file: not the checkpoint's.
        let next = Key::now(
            &log,
            "Tharn",
            Game::EverQuest,
            &Loaded::take(Some(&dir), &[], &[]),
        );
        assert!(matches!(load(&at, &next, &log), Err(Miss::Stale)));
        // Unchanged, it is.
        assert!(load(&at, &run, &log).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn fresh() -> Engine {
        Engine::with_game("Tharn".into(), SpellDb::empty(), Game::EverQuest)
    }

    /// What two engines are, compared as data: the whole state a checkpoint
    /// holds, and the snapshot the app is sent. Queued events are left out,
    /// since the daemon sends them as it goes and a restored engine has
    /// already sent its own.
    fn seen(e: &mut Engine) -> (serde_json::Value, serde_json::Value) {
        let _ = e.take_events();
        let mut state = serde_json::to_value(&*e).unwrap();
        sets_sorted(&mut state);
        (state, serde_json::to_value(e.snapshot(50)).unwrap())
    }

    /// A `HashSet` is written in whatever order it iterates, which differs
    /// between two sets holding the same things: lists of plain strings and
    /// numbers are compared sorted.
    fn sets_sorted(v: &mut serde_json::Value) {
        use serde_json::Value;
        match v {
            Value::Array(a) => {
                a.iter_mut().for_each(sets_sorted);
                if a.iter().all(|x| x.is_string() || x.is_number()) {
                    a.sort_by_key(|x| x.to_string());
                }
            }
            Value::Object(m) => m.values_mut().for_each(sets_sorted),
            _ => {}
        }
    }

    /// Where two values part, as paths, at most a few.
    fn differences(at: &str, a: &serde_json::Value, b: &serde_json::Value) -> Vec<String> {
        use serde_json::Value;
        let mut out = Vec::new();
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for k in x.keys().chain(y.keys()) {
                    let (p, q) = (
                        x.get(k).unwrap_or(&Value::Null),
                        y.get(k).unwrap_or(&Value::Null),
                    );
                    if p != q {
                        out.extend(differences(&format!("{at}.{k}"), p, q));
                    }
                }
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                for (i, (p, q)) in x.iter().zip(y).enumerate() {
                    if p != q {
                        out.extend(differences(&format!("{at}[{i}]"), p, q));
                    }
                }
            }
            _ if a != b => {
                let short = |v: &Value| v.to_string().chars().take(160).collect::<String>();
                out.push(format!("{at}: {} vs {}", short(a), short(b)));
            }
            _ => {}
        }
        out.dedup();
        out.truncate(6);
        out
    }

    fn read(e: &mut Engine, lines: &[&str]) {
        for l in lines {
            e.push_line(l);
        }
    }

    /// The claim a checkpoint makes: reading part of a log, saving, loading
    /// and reading the rest ends exactly where reading it all at once does,
    /// wherever the split falls.
    #[test]
    fn resuming_anywhere_ends_where_reading_whole_does() {
        let lines: Vec<&str> = SAMPLE.lines().collect();
        assert!(lines.len() > 200, "the sample is the point of this test");
        let mut whole = fresh();
        read(&mut whole, &lines);
        let want = seen(&mut whole);
        for split in 0..=lines.len() {
            let mut first = fresh();
            read(&mut first, &lines[..split]);
            let saved: Engine = serde_json::from_slice(&encode(&first).unwrap()).unwrap();
            let mut resumed = fresh();
            resumed.adopt(saved);
            // As the daemon does: tells are not in a checkpoint.
            resumed
                .read_tells(lines[..split].join("\n").as_bytes())
                .unwrap();
            read(&mut resumed, &lines[split..]);
            let got = seen(&mut resumed);
            let state = differences("", &got.0, &want.0);
            assert!(
                state.is_empty(),
                "state differs after splitting at line {split}: {state:?}"
            );
            let snap = differences("", &got.1, &want.1);
            assert!(
                snap.is_empty(),
                "snapshot differs after splitting at line {split}: {snap:?}"
            );
        }
    }

    /// The same claim on a real log, with the spell files, and what saving
    /// and loading cost. On demand only:
    ///
    /// NORRLOG_CKPT_LOG=<log> NORRLOG_CKPT_GAME_DIR=<install> cargo test
    /// --release -p norrlogd real_log -- --ignored --nocapture
    #[test]
    #[ignore]
    fn a_real_log_resumes_where_reading_whole_ends() {
        let Ok(log) = std::env::var("NORRLOG_CKPT_LOG") else {
            return;
        };
        let dir = std::env::var("NORRLOG_CKPT_GAME_DIR")
            .ok()
            .map(PathBuf::from);
        let make = || {
            Engine::with_game(
                "Tharn".into(),
                Engine::load_spell_db(dir.as_deref()),
                Game::EverQuest,
            )
        };
        let text = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let split = lines.len() * 3 / 5;
        let t = std::time::Instant::now();
        let mut whole = make();
        read(&mut whole, &lines);
        eprintln!(
            "whole: {} lines in {:.2}s",
            lines.len(),
            t.elapsed().as_secs_f64()
        );

        let mut first = make();
        read(&mut first, &lines[..split]);
        let t = std::time::Instant::now();
        let encoded = encode(&first).unwrap();
        eprintln!(
            "encode: {:.1} MB of JSON in {:.2}s",
            encoded.len() as f64 / 1e6,
            t.elapsed().as_secs_f64()
        );
        let at = std::env::temp_dir().join(format!("norrlogd-real-{}.ckpt", std::process::id()));
        let key = Key::now(
            Path::new(&log),
            "Tharn",
            Game::EverQuest,
            &Loaded::take(dir.as_deref(), &[], &[]),
        );
        let t = std::time::Instant::now();
        let bytes = write(&at, &key, Mark::default(), &encoded).unwrap();
        eprintln!(
            "write: {:.1} MB in {:.2}s",
            bytes as f64 / 1e6,
            t.elapsed().as_secs_f64()
        );
        drop(first);
        let t = std::time::Instant::now();
        let mut json = Vec::new();
        let mut r = BufReader::new(std::fs::File::open(&at).unwrap());
        let mut header = String::new();
        r.read_line(&mut header).unwrap();
        flate2::read::GzDecoder::new(r)
            .read_to_end(&mut json)
            .unwrap();
        let saved: Engine = serde_json::from_slice(&json).unwrap();
        eprintln!("load: {:.2}s", t.elapsed().as_secs_f64());
        let _ = std::fs::remove_file(&at);
        let mut resumed = make();
        resumed.adopt(saved);
        let t = std::time::Instant::now();
        read(&mut resumed, &lines[split..]);
        eprintln!(
            "tail: {} lines in {:.2}s",
            lines.len() - split,
            t.elapsed().as_secs_f64()
        );
        let (got, want) = (seen(&mut resumed), seen(&mut whole));
        let state = differences("", &got.0, &want.0);
        assert!(state.is_empty(), "state differs: {state:?}");
        let snap = differences("", &got.1, &want.1);
        assert!(snap.is_empty(), "snapshot differs: {snap:?}");
    }

    #[test]
    fn a_checkpoint_is_used_only_for_its_own_log_grown() {
        let dir = std::env::temp_dir().join(format!("norrlogd-ckpt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("eqlog_Tharn_test.txt");
        let half = SAMPLE.len() / 2;
        let cut = SAMPLE[..half].rfind('\n').unwrap() + 1;
        std::fs::write(&log, &SAMPLE[..cut]).unwrap();

        let mut e = fresh();
        let mut f = crate::tail::Follower::open(&log).unwrap();
        f.read_available(|l| e.push_line(l)).unwrap();
        let key = Key::now(&log, "Tharn", Game::EverQuest, &Loaded::default());
        let at = dir.join("t.ckpt");
        write(&at, &key, f.mark(), &encode(&e).unwrap()).unwrap();

        // Grown: used, and reading resumes at the mark.
        std::fs::write(&log, SAMPLE).unwrap();
        let (mark, _) = load(&at, &key, &log).expect("a grown log takes its checkpoint");
        assert_eq!(mark.bytes, cut as u64);
        let mut rest = 0;
        crate::tail::Follower::open_at(&log, &mark)
            .unwrap()
            .expect("opens at the mark")
            .read_available(|_| rest += 1)
            .unwrap();
        assert_eq!(rest, SAMPLE[cut..].lines().count());

        // Another player, game or log: another key.
        let other = Key::now(&log, "Orrin", Game::EverQuest, &Loaded::default());
        assert!(matches!(load(&at, &other, &log), Err(Miss::Stale)));

        // Rewritten: the part read is not what it was.
        std::fs::write(&log, SAMPLE.replacen("giant", "GIANT", 1)).unwrap();
        assert!(matches!(load(&at, &key, &log), Err(Miss::LogChanged)));

        // Cut short.
        std::fs::write(&log, &SAMPLE[..cut / 2]).unwrap();
        assert!(matches!(load(&at, &key, &log), Err(Miss::LogChanged)));

        assert!(matches!(
            load(&dir.join("none.ckpt"), &key, &log),
            Err(Miss::None)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
