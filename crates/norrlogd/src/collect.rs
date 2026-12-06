//! Reading the game's packets live (the `collect` feature): what the capture
//! helper `norrlog-sniff` sees, decoded as it arrives, and kept in the local
//! store that eqdb and eqldb import from.
//!
//! The helper holds the privilege to see traffic, not the daemon (see
//! `norrlog_wire::live`). It is looked for at `$NORRLOG_SNIFF`, then where
//! `packaging/install-sniffer.sh` puts it
//! (`~/.local/libexec/norrlog-collector/norrlog-sniff`), then beside this
//! program. Until one runs, the state says why and this tries again every 15
//! seconds, so installing it takes effect without a restart. Live capture is
//! Linux only.
//!
//! Only items, recipes, tasks and zones are picked out (tasks and zones in
//! EverQuest only). The guild roster, the character profile and other
//! players' names travel in the same traffic and are never looked at, and
//! where NPCs stand is not kept. This session's are
//! held in memory for `/api/collect`; with saving on, every sighting also
//! goes to `norrlog_store`: new and changed records, a raw copy of each, how
//! often and when seen. A record is filed under the game the followed log
//! belongs to, so nothing is kept until that is known.
//!
//! Separately, with recording on, the game's own connections are written as
//! they arrive to a pcap file in `captures/` beside the store, to read again
//! with `norrlog-wire` after a patch. That file is the raw traffic, so unlike
//! the store it holds guild chat and other players' names: it stays on this
//! machine.
//!
//! The store, the captures and the two switches stay where the standalone
//! collector app, which this replaced, kept them, so nothing moved. A panic while
//! decoding one packet (a layout the game changed under us) is caught, logged
//! once, and the packet skipped: collection must never take the parser down.

use norrlog_api::{CollectRecording, CollectSaving, CollectSeen, CollectState, CollectTotal};
use norrlog_core::game::Game;
use norrlog_store::{Record, Store};
use norrlog_wire::fields::Layout;
use norrlog_wire::stream::{AppPacket, Decoder, Flow};
use norrlog_wire::{item, recipe, spawn, task};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Rows kept per list for the UI, newest first.
const SHOWN: usize = 300;
/// How often, while packets arrive, the store is written and the state
/// snapshotted: a zone-in is thousands of items in a second.
const EVERY: Duration = Duration::from_millis(500);
/// How soon a missing or stopped helper is tried again.
const RETRY: Duration = Duration::from_secs(15);
/// How often what sites have taken is read again from the store.
const PUSHED_EVERY: Duration = Duration::from_secs(10);
/// How often the store's totals are counted again when nothing was written
/// (`norrlog-wire pushed` changes what is pending from outside). Counting
/// reads the whole store: on every half-second flush it read ~100 MB/s.
const RECOUNT_EVERY: Duration = Duration::from_secs(10);
/// The most often the daemon hears that the state changed.
const CHANGED_EVERY: Duration = Duration::from_secs(1);
/// How long after the game's last packet the daemon is kept up.
const BUSY_FOR: Duration = Duration::from_secs(60);
/// The thread's name; the panic filter knows it by this.
const THREAD: &str = "collect";

/// The packet reader. Made once by [`Collector::start`] and shared.
pub struct Collector {
    /// The last snapshot, what [`Collector::state`] hands out.
    state: Mutex<CollectState>,
    save: AtomicBool,
    record: AtomicBool,
    /// The state changed since the daemon was last told.
    dirty: AtomicBool,
    /// When a game connection last carried anything.
    game_seen: Mutex<Option<Instant>>,
    /// `settings.json`, where the two switches are remembered.
    settings: Option<PathBuf>,
    /// The store, and the `captures/` folder beside it.
    store: Option<PathBuf>,
}

impl Collector {
    /// Starts the reader on a thread of its own. `game` is asked which game
    /// the followed log is of; `None` (or an unknown game) saves nothing.
    /// `changed` is called after the state changes, at most once a second.
    pub fn start(
        game: impl Fn() -> Option<Game> + Send + 'static,
        changed: impl Fn() + Send + 'static,
    ) -> Arc<Collector> {
        let c = Arc::new(Collector::new(settings_path(), Store::default_path()));
        quiet_panics();
        let notifier = Arc::clone(&c);
        let _ = std::thread::Builder::new()
            .name("collect-notify".into())
            .spawn(move || loop {
                std::thread::sleep(CHANGED_EVERY);
                if notifier.dirty.swap(false, Ordering::Relaxed) {
                    changed();
                }
            });
        #[cfg(target_os = "linux")]
        {
            let reader = Arc::clone(&c);
            let spawned = std::thread::Builder::new()
                .name(THREAD.into())
                .spawn(move || {
                    // Sightings persist across helper restarts: it is one session.
                    let mut s = Session::new(reader.store.clone());
                    loop {
                        // Packets are guarded one by one inside; this is for
                        // anything else, which would otherwise end the thread
                        // silently (the panic hook mutes this thread) and
                        // leave the state saying it is listening.
                        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            run(&reader, &game, &mut s)
                        }));
                        match ran {
                            Ok(state) => reader.publish(state),
                            Err(p) => {
                                let msg = p
                                    .downcast_ref::<&str>()
                                    .map(|s| s.to_string())
                                    .or_else(|| p.downcast_ref::<String>().cloned())
                                    .unwrap_or_else(|| "a panic".into());
                                eprintln!("[norrlogd] collect: the reader panicked: {msg}");
                                reader.why(format!(
                                    "The packet reader failed ({msg}). Trying again shortly."
                                ));
                            }
                        }
                        std::thread::sleep(RETRY);
                    }
                });
            if let Err(e) = spawned {
                c.why(format!("could not start the packet reader: {e}"));
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = game;
            c.why("Live capture is Linux only.".into());
        }
        c
    }

    fn new(settings: Option<PathBuf>, store: Option<PathBuf>) -> Collector {
        let (save, record) = settings.as_deref().map(load_switches).unwrap_or_default();
        Collector {
            state: Mutex::new(CollectState {
                save,
                record,
                why: "Starting the packet reader.".into(),
                ..CollectState::default()
            }),
            save: AtomicBool::new(save),
            record: AtomicBool::new(record),
            dirty: AtomicBool::new(false),
            game_seen: Mutex::new(None),
            settings,
            store,
        }
    }

    /// The last snapshot.
    pub fn state(&self) -> CollectState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Switch keeping or recording on or off (`None` leaves it), and
    /// remember it. Takes effect with the next packet.
    pub fn set(&self, save: Option<bool>, record: Option<bool>) -> anyhow::Result<CollectState> {
        if let Some(on) = save {
            self.save.store(on, Ordering::Relaxed);
        }
        if let Some(on) = record {
            self.record.store(on, Ordering::Relaxed);
        }
        let (save, record) = (
            self.save.load(Ordering::Relaxed),
            self.record.load(Ordering::Relaxed),
        );
        if let Some(p) = &self.settings {
            store_switches(p, save, record)?;
        }
        let state = {
            let mut s = self
                .state
                .lock()
                .map_err(|_| anyhow::anyhow!("the collect state is poisoned"))?;
            s.save = save;
            s.record = record;
            s.clone()
        };
        self.dirty.store(true, Ordering::Relaxed);
        Ok(state)
    }

    /// A game connection carried something in the last minute: the daemon
    /// should stay up even with no client attached.
    pub fn busy(&self) -> bool {
        self.game_seen
            .lock()
            .ok()
            .and_then(|t| *t)
            .is_some_and(|t| t.elapsed() < BUSY_FOR)
    }

    fn saving(&self) -> bool {
        self.save.load(Ordering::Relaxed)
    }

    fn recording(&self) -> bool {
        self.record.load(Ordering::Relaxed)
    }

    fn game_traffic(&self) {
        if let Ok(mut t) = self.game_seen.lock() {
            *t = Some(Instant::now());
        }
    }

    /// Replace the snapshot, and note a change for the daemon.
    fn publish(&self, mut state: CollectState) {
        state.save = self.saving();
        state.record = self.recording();
        if let Ok(mut s) = self.state.lock() {
            if *s != state {
                *s = state;
                self.dirty.store(true, Ordering::Relaxed);
            }
        }
    }

    fn why(&self, why: String) {
        let mut s = self.state();
        s.running = false;
        s.why = why;
        self.publish(s);
    }
}

// ---- the switches -------------------------------------------------------

/// The switches' `settings.json`, where the standalone collector kept them.
fn settings_path() -> Option<PathBuf> {
    let abs = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let parent = if cfg!(windows) {
        abs("APPDATA")
    } else if cfg!(target_os = "macos") {
        abs("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        abs("XDG_CONFIG_HOME").or_else(|| abs("HOME").map(|h| h.join(".config")))
    };
    Some(parent?.join("norrlog-collector").join("settings.json"))
}

/// `(save, record)` from the file; off when it is missing or unreadable.
fn load_switches(p: &Path) -> (bool, bool) {
    let v: serde_json::Value = std::fs::read(p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let on = |k: &str| {
        v.get(k)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    (on("save_packets"), on("record_packets"))
}

/// Write the two switches, keeping whatever else the file holds.
fn store_switches(p: &Path, save: bool, record: bool) -> anyhow::Result<()> {
    let mut v: serde_json::Value = std::fs::read(p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    v["save_packets"] = save.into();
    v["record_packets"] = record.into();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&v)?)?;
    std::fs::rename(&tmp, p)?;
    Ok(())
}

// ---- panics -------------------------------------------------------------

/// The default hook prints every panic; one bad packet type after a patch
/// would be thousands of them. On the reader's thread they are logged here
/// instead, once each.
fn quiet_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().name() != Some(THREAD) {
                previous(info);
            }
        }));
    });
}

/// Run `f`, and if it panics, say so once per message and carry on.
fn guarded(logged: &mut HashSet<String>, what: &str, f: impl FnOnce()) {
    if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        let msg = p
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic".into());
        if logged.len() < 100 && logged.insert(format!("{what}: {msg}")) {
            eprintln!("[norrlogd] collect: {what} panicked, skipped: {msg}");
        }
    }
}

// ---- the session --------------------------------------------------------

/// What has been read since the daemon started.
struct Session {
    datagrams: u64,
    /// Conversations that carried something read: the game's.
    game: HashSet<Flow>,
    items: HashMap<u32, CollectSeen>,
    item_sightings: u64,
    recipes: HashMap<u32, CollectSeen>,
    /// Each recipe as last read, and the components of those selected in
    /// the window, which arrive in a message of their own; merged when both
    /// are here.
    recipe_data: HashMap<u32, (recipe::Recipe, Vec<u8>)>,
    parts: HashMap<u32, Vec<recipe::Part>>,
    tasks: HashMap<u32, CollectSeen>,
    /// Each task's messages so far, and the tasks they changed since the
    /// last tick: a task is listed and saved once per tick, with all the
    /// steps that came with it.
    task_build: BTreeMap<u32, task::Building>,
    task_changed: BTreeMap<u32, f64>,
    /// Places spawns in their zone; the locations read, by store key.
    saver: Saver,
    /// What sites already have of the game, as of when it was read: the
    /// (kind, key) of the records whose current version has been pushed.
    pushed: Option<(&'static str, Keys, Instant)>,
    recorder: Option<norrlog_wire::record::Recorder<std::io::BufWriter<std::fs::File>>>,
    recording: CollectRecording,
    recording_on: bool,
    /// The game the lists are of.
    game_now: Option<&'static str>,
    /// Panics already logged.
    logged: HashSet<String>,
}

/// Records by (kind, key).
type Keys = HashSet<(String, String)>;

impl Session {
    fn new(store: Option<PathBuf>) -> Session {
        Session {
            datagrams: 0,
            game: HashSet::new(),
            items: HashMap::new(),
            item_sightings: 0,
            recipes: HashMap::new(),
            recipe_data: HashMap::new(),
            parts: HashMap::new(),
            tasks: HashMap::new(),
            task_build: BTreeMap::new(),
            task_changed: BTreeMap::new(),
            saver: Saver {
                path: store,
                ..Saver::default()
            },
            pushed: None,
            recorder: None,
            recording: CollectRecording::default(),
            recording_on: false,
            game_now: None,
            logged: HashSet::new(),
        }
    }

    /// A different game from the last: what is listed was the other game's,
    /// so the lists start again rather than mix the two.
    fn set_game(&mut self, game: Option<&'static str>) {
        if game == self.game_now {
            return;
        }
        if self.game_now.is_some() {
            self.items.clear();
            self.recipes.clear();
            self.recipe_data.clear();
            self.parts.clear();
            self.tasks.clear();
            self.task_build.clear();
            self.task_changed.clear();
            self.pushed = None;
            self.item_sightings = 0;
            self.game.clear();
        }
        self.game_now = game;
        self.saver.game = game;
    }
}

/// The store's name for a game; `None` for one it does not keep.
fn store_game(g: Option<Game>) -> Option<&'static str> {
    match g? {
        Game::EverQuest => Some("eq"),
        Game::EverQuestLegends => Some("eql"),
        Game::Unknown => None,
    }
}

/// Sightings on their way to the store, written in a batch per tick.
#[derive(Default)]
struct Saver {
    /// The store file; `None` when there is nowhere to keep one.
    path: Option<PathBuf>,
    on: bool,
    game: Option<&'static str>,
    store: Option<Store>,
    batch: Vec<Record>,
    state: CollectSaving,
    /// When the totals were last counted; `None` until they have been.
    counted: Option<Instant>,
}

impl Saver {
    fn add(&mut self, r: Record) {
        if self.on {
            self.batch.push(r);
        }
    }

    fn flush(&mut self) {
        if !self.on {
            self.batch.clear();
            self.state.error = None;
            return;
        }
        // A record is filed under its game's site; one with no game would be
        // filed wrong later, so none is kept until the log says.
        if self.game.is_none() {
            self.batch.clear();
            self.state.error =
                Some("Not saving until the log being followed says which game this is.".into());
            return;
        }
        if self.store.is_none() {
            let Some(path) = self.path.clone() else {
                self.state.error = Some("There is no home directory to keep the store in.".into());
                self.batch.clear();
                return;
            };
            match Store::open(&path) {
                Ok(st) => {
                    self.store = Some(st);
                    self.state.path = Some(path.display().to_string());
                    self.state.error = None;
                }
                Err(e) => {
                    self.state.error = Some(format!("{e:#}"));
                    self.batch.clear();
                    return;
                }
            }
        }
        let store = self.store.as_mut().expect("opened above");
        let mut wrote = false;
        if !self.batch.is_empty() {
            match store.put_all(&self.batch) {
                Ok(t) => {
                    self.state.new += t.new;
                    self.state.changed += t.changed;
                    self.state.error = None;
                    wrote = t.new + t.changed > 0;
                }
                Err(e) => self.state.error = Some(format!("{e:#}")),
            }
            self.batch.clear();
        }
        if !recount_due(self.counted, wrote, Instant::now()) {
            return;
        }
        self.counted = Some(Instant::now());
        if let Ok(c) = store.counts() {
            self.state.totals = c
                .into_iter()
                .map(|c| CollectTotal {
                    game: c.game,
                    kind: c.kind,
                    records: c.records,
                    pending: c.pending,
                })
                .collect();
        }
    }
}

/// Whether the store's totals should be counted again: never yet, after a
/// write that changed something, or [`RECOUNT_EVERY`] since the last time.
fn recount_due(counted: Option<Instant>, wrote: bool, now: Instant) -> bool {
    wrote || counted.is_none_or(|t| now.duration_since(t) >= RECOUNT_EVERY)
}

// ---- reading ------------------------------------------------------------

/// Where the helper is, if anywhere.
#[cfg(target_os = "linux")]
fn find_helper() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NORRLOG_SNIFF").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let installed = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".local/libexec/norrlog-collector/norrlog-sniff"));
    let beside = std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.join("norrlog-sniff")));
    [installed, beside]
        .into_iter()
        .flatten()
        .find(|p| p.is_file())
}

/// Run the helper until it stops; the state afterwards says why.
#[cfg(target_os = "linux")]
fn run(c: &Collector, game: &impl Fn() -> Option<Game>, s: &mut Session) -> CollectState {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut base = CollectState::default();
    let Some(helper) = find_helper() else {
        base.why = "The capture helper, norrlog-sniff, is not installed. Run Norrlog's \
                    packaging/install-sniffer.sh once (it asks for sudo to let the helper see \
                    traffic); it is picked up by itself."
            .into();
        return snapshot(&base, s, &Decoder::new());
    };
    base.helper = Some(helper.display().to_string());
    let mut child = match Command::new(&helper)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(ch) => ch,
        Err(e) => {
            base.why = format!("Could not start {}: {e}.", helper.display());
            return snapshot(&base, s, &Decoder::new());
        }
    };
    let mut stderr = child.stderr.take().expect("piped");
    let mut frames = norrlog_wire::live::Frames::new(child.stdout.take().expect("piped"));
    let mut dec = Decoder::new();
    let mut packets = Vec::new();
    let mut last_tick = Instant::now() - EVERY;
    base.running = true;
    base.why = LISTENING.into();
    tick(c, game, s);
    c.publish(snapshot(&base, s, &dec));
    let ended = loop {
        let d = match frames.next_datagram() {
            Ok(Some(d)) => d,
            Ok(None) => break None,
            Err(e) => break Some(e.to_string()),
        };
        s.datagrams += 1;
        let mut logged = std::mem::take(&mut s.logged);
        guarded(&mut logged, "decoding a datagram", || {
            dec.feed(&d, &mut packets)
        });
        if !packets.is_empty() {
            c.game_traffic();
        }
        for p in packets.drain(..) {
            guarded(&mut logged, "reading a packet", || read(s, &p));
        }
        s.logged = logged;
        record(s, &d, frames.last_ip(), &dec);
        if last_tick.elapsed() >= EVERY {
            last_tick = Instant::now();
            tick(c, game, s);
            c.publish(snapshot(&base, s, &dec));
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    tick(c, game, s);
    let mut err = String::new();
    let _ = stderr.read_to_string(&mut err);
    let mut out = snapshot(&base, s, &dec);
    out.running = false;
    out.why = match (err.trim(), ended) {
        ("", None) => "norrlog-sniff stopped. Trying again shortly.".into(),
        ("", Some(e)) => format!("Reading norrlog-sniff failed: {e}. Trying again shortly."),
        (msg, _) => format!(
            "{}. Trying again every {} seconds.",
            msg.trim_start_matches("norrlog-sniff: "),
            RETRY.as_secs()
        ),
    };
    out
}

/// Once per [`EVERY`]: pick up the game and the switches, list and save
/// the tasks that changed, write the store, flush the recording, and
/// recheck what sites have taken.
fn tick(c: &Collector, game: &impl Fn() -> Option<Game>, s: &mut Session) {
    s.set_game(store_game(game()));
    s.saver.on = c.saving();
    s.recording_on = c.recording();
    let g = s.game_now;
    note_tasks(s, g);
    s.saver.flush();
    record_tick(s);
    if let Some(g) = g {
        refresh_new(s, g);
    }
}

/// One application message: whatever in it is read.
fn read(s: &mut Session, p: &AppPacket) {
    let game = s.game_now;
    // EverQuest's zones (Legends' are not read).
    if game == Some("eq") {
        if let Some(z) = spawn::parse_zone(&p.body) {
            s.saver.add(Record {
                kind: "zone".into(),
                game: "eq".into(),
                key: z.id.to_string(),
                name: z.short.clone(),
                data: serde_json::to_value(&z).unwrap_or_default(),
                raw: Some(p.body.clone()),
                layout: spawn::ZONE_LAYOUT.into(),
                complete: true,
                seen_at: p.ts as i64,
            });
        }
    }
    if let Some(mut r) = recipe::parse(&p.body) {
        s.game.insert(p.flow);
        if let Some(parts) = s.parts.get(&r.id) {
            r.parts = parts.clone();
        }
        s.recipe_data.insert(r.id, (r.clone(), p.body.clone()));
        note_recipe(s, &r, &p.body, game, p.ts, true);
        return;
    }
    // EverQuest's tasks; Legends' have not been seen yet.
    if game != Some("eql") {
        if let Some(fed) = task::feed(&mut s.task_build, &p.body) {
            s.game.insert(p.flow);
            s.task_changed.insert(fed.task, p.ts);
            if fed.description {
                let e = seen(s, Kind::Task, fed.task, game);
                e.times += 1;
                e.last = p.ts;
            }
            return;
        }
    }
    if let Some(found) = recipe::parse_parts(&p.body) {
        s.game.insert(p.flow);
        s.parts.insert(found.recipe, found.parts.clone());
        if let Some((mut r, raw)) = s.recipe_data.get(&found.recipe).cloned() {
            r.parts = found.parts;
            s.recipe_data.insert(r.id, (r.clone(), raw.clone()));
            note_recipe(s, &r, &raw, game, p.ts, false);
        }
        return;
    }
    // Read by the layout of the game being filed under; guessed per item
    // only while the game is unknown, when nothing is saved.
    let found = match game {
        Some("eql") => item::find_as(&p.body, Layout::Legends),
        Some(_) => item::find_as(&p.body, Layout::Eq),
        None => item::find(&p.body),
    };
    if !found.is_empty() {
        s.game.insert(p.flow);
    }
    for i in found {
        s.item_sightings += 1;
        let e = seen(s, Kind::Item, i.id(), game);
        if e.times == 0 {
            e.name = i.name().to_string();
            e.icon = i.int("icon").unwrap_or(0) as u32;
            e.lines = stats(&i);
        }
        e.times += 1;
        e.last = p.ts;
        if let Some(game) = game {
            s.saver.add(Record {
                kind: "item".into(),
                game: game.into(),
                key: i.id().to_string(),
                name: i.name().to_string(),
                data: serde_json::to_value(i.named()).unwrap_or_default(),
                raw: Some(p.body[i.start..i.end].to_vec()),
                layout: i.layout.name().into(),
                complete: i.complete,
                seen_at: p.ts as i64,
            });
        }
    }
}

/// The state for the UI: `base` (running, why, helper) and the session.
fn snapshot(base: &CollectState, s: &Session, dec: &Decoder) -> CollectState {
    let flows = dec.flows();
    fn newest(m: &HashMap<u32, CollectSeen>, only_new: bool) -> Vec<CollectSeen> {
        let mut v: Vec<CollectSeen> = m.values().filter(|e| e.new || !only_new).cloned().collect();
        v.sort_by(|a, b| b.last.total_cmp(&a.last).then(a.name.cmp(&b.name)));
        v.truncate(SHOWN);
        v
    }
    let count = |m: &HashMap<u32, CollectSeen>| m.values().filter(|e| e.new).count();
    CollectState {
        game: s.game_now.map(str::to_string),
        datagrams: s.datagrams,
        // The game's connections: those that carried something read, and any
        // whose session handshake was seen.
        game_connections: conversations(
            flows
                .iter()
                .filter(|(k, f)| f.keyed || s.game.contains(*k))
                .map(|(k, _)| *k),
        ),
        keyed_connections: conversations(flows.iter().filter(|(_, f)| f.keyed).map(|(k, _)| *k)),
        crc_failures: dec.stats.crc_failures,
        items: s.items.len(),
        item_sightings: s.item_sightings,
        recipes: s.recipes.len(),
        tasks: s.tasks.len(),
        recent_items: newest(&s.items, false),
        recent_recipes: newest(&s.recipes, false),
        recent_tasks: newest(&s.tasks, false),
        new_items: newest(&s.items, true),
        new_recipes: newest(&s.recipes, true),
        new_tasks: newest(&s.tasks, true),
        new_item_count: count(&s.items),
        new_recipe_count: count(&s.recipes),
        new_task_count: count(&s.tasks),
        saving: s.saver.state.clone(),
        recording: s.recording.clone(),
        why: why_now(base, s),
        ..base.clone()
    }
}

const LISTENING: &str = "Listening. Log in or zone, and what the server sends appears here.";

/// "Listening" until the server has sent something worth reading; after
/// that, saying to log in reads as though nothing is arriving.
fn why_now(base: &CollectState, s: &Session) -> String {
    let read = !(s.items.is_empty() && s.recipes.is_empty() && s.tasks.is_empty());
    if base.running && base.why == LISTENING && read {
        "Reading the game's traffic. New items, recipes and tasks \
         appear as the server sends them."
            .into()
    } else {
        base.why.clone()
    }
}

/// A recipe read, or its components arrived: list it and, when saving, keep
/// it. `sighting` is false for the components, which are not another
/// sighting of the recipe.
fn note_recipe(
    s: &mut Session,
    r: &recipe::Recipe,
    raw: &[u8],
    game: Option<&'static str>,
    ts: f64,
    sighting: bool,
) {
    let skill = r
        .skill
        .map(str::to_string)
        .unwrap_or_else(|| format!("container {}", r.container_type));
    let e = seen(s, Kind::Recipe, r.id, game);
    e.name = r.name.clone();
    e.detail = format!(
        "{skill} · trivial {} · {} components",
        r.trivial, r.components
    );
    e.lines = r
        .parts
        .iter()
        .map(|p| {
            if p.count > 1 {
                format!("{} × {}", p.count, p.name)
            } else {
                p.name.clone()
            }
        })
        .collect();
    if sighting {
        e.times += 1;
        e.last = ts;
    }
    if let Some(game) = game {
        s.saver.add(Record {
            kind: "recipe".into(),
            game: game.into(),
            key: r.id.to_string(),
            name: r.name.clone(),
            data: serde_json::to_value(r).unwrap_or_default(),
            raw: Some(raw.to_vec()),
            layout: recipe::LAYOUT.into(),
            complete: true,
            seen_at: ts as i64,
        });
    }
}

// ---- recording ----------------------------------------------------------

/// Offer a datagram to the recording, opening a file when recording has
/// just been switched on. A file that cannot be opened is not tried again
/// until recording is switched off and on.
fn record(s: &mut Session, d: &norrlog_wire::capture::Datagram, ip: &[u8], dec: &Decoder) {
    if !s.recording_on || s.recording.error.is_some() {
        return;
    }
    if s.recorder.is_none() {
        let game = s.game_now.unwrap_or("game");
        let opened = (|| -> anyhow::Result<_> {
            let dir = s
                .saver
                .path
                .as_deref()
                .and_then(Path::parent)
                .map(|d| d.join("captures"))
                .ok_or_else(|| anyhow::anyhow!("there is no home directory to keep captures in"))?;
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("norrlog-{game}-{}.pcap", stamp()));
            let file = std::fs::File::create(&path)?;
            Ok((
                norrlog_wire::record::Recorder::new(std::io::BufWriter::new(file))?,
                path,
            ))
        })();
        match opened {
            Ok((r, path)) => {
                s.recorder = Some(r);
                s.recording = CollectRecording {
                    path: Some(path.display().to_string()),
                    ..CollectRecording::default()
                };
            }
            Err(e) => {
                s.recording.error = Some(format!("{e:#}"));
                return;
            }
        }
    }
    let flow = Flow {
        src: d.src,
        dst: d.dst,
    };
    let game = s.game.contains(&flow)
        || s.game.contains(&flow.reverse())
        || norrlog_wire::record::keyed_and_decoding(dec, flow);
    let r = s.recorder.as_mut().expect("opened above");
    if let Err(e) = r.offer(d, ip, game) {
        s.recording.error = Some(format!("writing the capture: {e}"));
        s.recorder = None;
    }
}

/// Flush the recording so the file is readable as it grows, close it when
/// recording was switched off, and copy its counts.
fn record_tick(s: &mut Session) {
    if let Some(r) = s.recorder.as_mut() {
        if let Err(e) = r.flush() {
            s.recording.error = Some(format!("writing the capture: {e}"));
        }
        s.recording.datagrams = r.written;
        s.recording.bytes = r.bytes;
        s.recording.connections = r.conversations();
    }
    if !s.recording_on {
        s.recorder = None;
        // Switching off and on again is how a failed file is retried.
        s.recording.error = None;
    }
}

/// Local time as `20261202-134331`, for a capture's name; UTC where the
/// local offset cannot be had.
fn stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    #[cfg(unix)]
    {
        let t = now as libc::time_t;
        // SAFETY: localtime_r writes only into `tm`, which outlives the call.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if !unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return format!(
                "{:04}{:02}{:02}-{:02}{:02}{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec
            );
        }
    }
    let t =
        time::OffsetDateTime::from_unix_timestamp(now).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

// ---- the lists ----------------------------------------------------------

/// The session's lists, by the store's name for their kind.
#[derive(Clone, Copy)]
enum Kind {
    Item,
    Recipe,
    Task,
}

impl Kind {
    fn store_kind(self) -> &'static str {
        match self {
            Kind::Item => "item",
            Kind::Recipe => "recipe",
            Kind::Task => "task",
        }
    }
}

/// This session's entry for `id`, made on first sighting and marked new
/// unless a site already has it.
fn seen<'a>(
    s: &'a mut Session,
    kind: Kind,
    id: u32,
    game: Option<&'static str>,
) -> &'a mut CollectSeen {
    let present = match kind {
        Kind::Item => s.items.contains_key(&id),
        Kind::Recipe => s.recipes.contains_key(&id),
        Kind::Task => s.tasks.contains_key(&id),
    };
    if !present {
        let new = match game {
            Some(g) => !pushed(s, g).contains(&(kind.store_kind().to_string(), id.to_string())),
            None => true,
        };
        let e = CollectSeen {
            id,
            new,
            ..CollectSeen::default()
        };
        match kind {
            Kind::Item => s.items.insert(id, e),
            Kind::Recipe => s.recipes.insert(id, e),
            Kind::Task => s.tasks.insert(id, e),
        };
    }
    match kind {
        Kind::Item => s.items.get_mut(&id),
        Kind::Recipe => s.recipes.get_mut(&id),
        Kind::Task => s.tasks.get_mut(&id),
    }
    .expect("inserted above")
}

/// What sites have of `game`, read from the store at most every
/// [`PUSHED_EVERY`]. A store that cannot be read has had nothing taken, so
/// everything shows as new.
fn pushed<'a>(s: &'a mut Session, game: &'static str) -> &'a Keys {
    if s.pushed
        .as_ref()
        .is_none_or(|(g, _, at)| *g != game || at.elapsed() >= PUSHED_EVERY)
    {
        let keys = s
            .saver
            .path
            .as_deref()
            .filter(|p| p.exists())
            .and_then(|p| Store::open(p).ok())
            .and_then(|st| st.pushed_keys(game).ok())
            .unwrap_or_default();
        s.pushed = Some((game, keys, Instant::now()));
    }
    &s.pushed.as_ref().expect("loaded above").1
}

/// Mark this session's entries new or not by what sites have now: taking
/// them clears them, and a change after that brings them back.
fn refresh_new(s: &mut Session, game: &'static str) {
    if s.pushed
        .as_ref()
        .is_some_and(|(g, _, at)| *g == game && at.elapsed() < PUSHED_EVERY)
    {
        return;
    }
    let done = pushed(s, game).clone();
    for (kind, m) in [
        ("item", &mut s.items),
        ("recipe", &mut s.recipes),
        ("task", &mut s.tasks),
    ] {
        for (id, e) in m.iter_mut() {
            e.new = !done.contains(&(kind.to_string(), id.to_string()));
        }
    }
}

/// List, and when saving keep, each task whose messages arrived since the
/// last tick. A task's steps are only listed once its description has been
/// seen: a step alone has no title.
fn note_tasks(s: &mut Session, game: Option<&'static str>) {
    for (id, ts) in std::mem::take(&mut s.task_changed) {
        let Some((t, raw)) = s.task_build.get(&id).and_then(task::Building::task) else {
            continue;
        };
        let e = seen(s, Kind::Task, id, game);
        e.name = t.title.clone();
        if e.last == 0.0 {
            e.last = ts;
        }
        let mut detail = Vec::new();
        if let (Some(lo), Some(hi)) = (t.min_level, t.max_level) {
            detail.push(format!("levels {lo}-{hi}"));
        }
        detail.push(format!("{} step(s)", t.steps.len()));
        if let Some(c) = t.coin.filter(|&c| c > 0) {
            detail.push(format!("{:.2}pp", c as f64 / 1000.0));
        }
        e.detail = detail.join(" · ");
        e.lines = t.steps.iter().map(step_line).collect();
        if let Some(game) = game {
            s.saver.add(Record {
                kind: "task".into(),
                game: game.into(),
                key: id.to_string(),
                name: t.title.clone(),
                data: serde_json::to_value(&t).unwrap_or_default(),
                raw: Some(raw),
                layout: task::LAYOUT.into(),
                complete: true,
                seen_at: ts as i64,
            });
        }
    }
}

/// A task step in one line.
fn step_line(st: &task::Step) -> String {
    let what = match st.kind {
        None => String::new(),
        Some(k) => {
            let name = st
                .kind_name
                .map(str::to_string)
                .unwrap_or_else(|| format!("type {k}"));
            let object = if st.target.is_empty() {
                &st.item
            } else {
                &st.target
            };
            if object.is_empty() {
                format!("{name} {}", st.count)
            } else {
                format!("{name} {} {object}", st.count)
            }
        }
    };
    let text: String = st.text.chars().take(80).collect();
    match (what.is_empty(), text.is_empty()) {
        (true, _) => format!("{}. {text}", st.index + 1),
        (false, true) => format!("{}. {what}", st.index + 1),
        (false, false) => format!("{}. {what}: {text}", st.index + 1),
    }
}

const CLASSES: [&str; 16] = [
    "WAR", "CLR", "PAL", "RNG", "SHD", "DRU", "MNK", "BRD", "ROG", "SHM", "NEC", "WIZ", "MAG",
    "ENC", "BST", "BER",
];

/// An item's main lines: what a player looks at first, and nothing that is
/// zero.
fn stats(i: &item::Item) -> Vec<String> {
    let n = |f: &str| i.int(f).unwrap_or(0);
    let mut out = Vec::new();
    if n("magic") != 0 {
        out.push("MAGIC ITEM".to_string());
    }
    // Pools read as amounts ("HP 25"), stats and resists as bonuses ("+5").
    let line = |pairs: &[(&str, &str)], signed: bool| {
        pairs
            .iter()
            .filter(|(_, f)| n(f) != 0)
            .map(|(label, f)| {
                if signed {
                    format!("{label} {:+}", n(f))
                } else {
                    format!("{label} {}", n(f))
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    };
    let mut push = |l: String| {
        if !l.is_empty() {
            out.push(l)
        }
    };
    push(line(
        &[
            ("AC", "ac"),
            ("HP", "hp"),
            ("Mana", "mana"),
            ("End", "endurance"),
        ],
        false,
    ));
    if n("damage") != 0 {
        push(format!("Dmg {}  Delay {}", n("damage"), n("delay")));
    }
    push(line(
        &[
            ("STR", "astr"),
            ("STA", "asta"),
            ("AGI", "aagi"),
            ("DEX", "adex"),
            ("WIS", "awis"),
            ("INT", "aint"),
            ("CHA", "acha"),
        ],
        true,
    ));
    push(line(
        &[
            ("SV Fire", "fr"),
            ("SV Cold", "cr"),
            ("SV Magic", "mr"),
            ("SV Disease", "dr"),
            ("SV Poison", "pr"),
            ("SV Corrupt", "svcorruption"),
        ],
        true,
    ));
    let classes = n("classes") as u32 & 0xffff;
    if classes == 0xffff {
        push("Class: ALL".into());
    } else if classes != 0 {
        let names: Vec<&str> = CLASSES
            .iter()
            .enumerate()
            .filter(|(b, _)| classes & (1 << b) != 0)
            .map(|(_, c)| *c)
            .collect();
        push(format!("Class: {}", names.join(" ")));
    }
    let mut last = Vec::new();
    if n("reqlevel") != 0 {
        last.push(format!("Required level {}", n("reqlevel")));
    }
    if n("reclevel") != 0 {
        last.push(format!("Recommended level {}", n("reclevel")));
    }
    last.push(format!("WT {:.1}", n("weight") as f64 / 10.0));
    push(last.join("  "));
    out
}

/// Conversations among directions: a flow and its reverse are one.
fn conversations(flows: impl Iterator<Item = Flow>) -> usize {
    flows
        .map(|f| f.min(f.reverse()))
        .collect::<HashSet<_>>()
        .len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("norrlogd-collect-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn record(key: u32, name: &str) -> Record {
        Record {
            kind: "item".into(),
            game: "eq".into(),
            key: key.to_string(),
            name: name.into(),
            data: serde_json::json!({ "name": name }),
            raw: None,
            layout: "test".into(),
            complete: true,
            seen_at: 0,
        }
    }

    #[test]
    fn the_store_is_counted_on_a_write_or_now_and_then_not_every_flush() {
        let t = Instant::now();
        assert!(recount_due(None, false, t), "never counted");
        assert!(!recount_due(Some(t), false, t + Duration::from_millis(500)));
        assert!(recount_due(Some(t), true, t + Duration::from_millis(500)));
        assert!(recount_due(Some(t), false, t + RECOUNT_EVERY));
    }

    #[test]
    fn listening_turns_to_reading_once_something_is_read() {
        let mut s = Session::new(None);
        let base = CollectState {
            running: true,
            why: LISTENING.into(),
            ..Default::default()
        };
        assert_eq!(why_now(&base, &s), LISTENING);
        s.tasks.insert(1, CollectSeen::default());
        assert!(why_now(&base, &s).starts_with("Reading the game's traffic"));
        // A stopped reader keeps saying why it stopped.
        let stopped = CollectState {
            running: false,
            why: "norrlog-sniff stopped.".into(),
            ..Default::default()
        };
        assert_eq!(why_now(&stopped, &s), "norrlog-sniff stopped.");
    }

    #[test]
    fn nothing_is_saved_until_the_game_is_known() {
        let d = scratch("gate");
        let path = d.join("collected.sqlite");
        let mut s = Session::new(Some(path.clone()));
        s.saver.on = true;
        s.saver.add(record(1001, "Tharn's Cloth Cap"));
        s.saver.flush();
        assert!(!path.exists(), "no store before the game is known");
        assert!(s
            .saver
            .state
            .error
            .as_deref()
            .unwrap()
            .contains("which game"));

        s.set_game(Some("eq"));
        s.saver.add(record(1001, "Tharn's Cloth Cap"));
        s.saver.flush();
        assert_eq!(s.saver.state.new, 1);
        assert_eq!(s.saver.state.error, None);
        let st = Store::open(&path).unwrap();
        assert_eq!(st.all(Some("item")).unwrap().len(), 1);

        // Saving off: sightings are dropped, not queued for later.
        s.saver.on = false;
        s.saver.add(record(1002, "Orrin's Boots"));
        s.saver.flush();
        assert_eq!(
            Store::open(&path).unwrap().all(Some("item")).unwrap().len(),
            1
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_a_site_has_taken_is_not_new() {
        let d = scratch("pushed");
        let path = d.join("collected.sqlite");
        let mut st = Store::open(&path).unwrap();
        st.put_all(&[record(1, "Cloth Cap"), record(2, "Leather Boots")])
            .unwrap();
        let took = st.pending(Some("item")).unwrap();
        st.mark_pushed(&took[..1], 5).unwrap();

        let mut s = Session::new(Some(path.clone()));
        s.set_game(Some("eq"));
        assert!(!seen(&mut s, Kind::Item, 1, Some("eq")).new);
        assert!(seen(&mut s, Kind::Item, 2, Some("eq")).new);
        // An unknown game marks everything new: nothing to check against.
        let mut unknown = Session::new(Some(path.clone()));
        assert!(seen(&mut unknown, Kind::Item, 1, None).new);

        // A site takes the other one; the next recheck clears it.
        let rest = st.pending(Some("item")).unwrap();
        st.mark_pushed(&rest, 6).unwrap();
        s.pushed = None;
        refresh_new(&mut s, "eq");
        assert!(!s.items[&2].new);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lists_are_capped_newest_first_and_new_counted_beyond_the_cap() {
        let mut s = Session::new(None);
        for id in 0..(SHOWN as u32 + 100) {
            let e = CollectSeen {
                id,
                name: format!("Item {id}"),
                last: id as f64,
                new: id % 2 == 0,
                ..CollectSeen::default()
            };
            s.items.insert(id, e);
        }
        let out = snapshot(&CollectState::default(), &s, &Decoder::new());
        assert_eq!(out.items, SHOWN + 100);
        assert_eq!(out.recent_items.len(), SHOWN);
        assert_eq!(out.recent_items[0].id, SHOWN as u32 + 99);
        assert!(out.recent_items.windows(2).all(|w| w[0].last >= w[1].last));
        assert!(out.new_items.iter().all(|e| e.new));
        assert_eq!(out.new_item_count, (SHOWN + 100) / 2);
        assert_eq!(out.new_items.len(), (SHOWN + 100) / 2);
    }

    #[test]
    fn switches_are_remembered_beside_the_collectors_other_settings() {
        let d = scratch("switches");
        let p = d.join("settings.json");
        std::fs::write(&p, r#"{"save_packets": true, "other": 7}"#).unwrap();
        let c = Collector::new(Some(p.clone()), None);
        let st = c.state();
        assert!(st.save && !st.record);
        let st = c.set(None, Some(true)).unwrap();
        assert!(st.save && st.record);
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["record_packets"], true);
        assert_eq!(v["save_packets"], true);
        assert_eq!(v["other"], 7, "what else the file holds is kept");
        assert!(c.dirty.load(Ordering::Relaxed));
        assert_eq!(load_switches(&p), (true, true));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_panic_while_reading_is_skipped_and_logged_once() {
        let mut logged = HashSet::new();
        for _ in 0..3 {
            guarded(&mut logged, "reading a packet", || panic!("bad layout"));
        }
        assert_eq!(logged.len(), 1);
        let mut ran = false;
        guarded(&mut logged, "reading a packet", || ran = true);
        assert!(ran);
    }

    #[test]
    fn only_games_the_store_keeps_are_filed() {
        assert_eq!(store_game(Some(Game::EverQuest)), Some("eq"));
        assert_eq!(store_game(Some(Game::EverQuestLegends)), Some("eql"));
        assert_eq!(store_game(Some(Game::Unknown)), None);
        assert_eq!(store_game(None), None);
    }

    #[test]
    fn a_new_game_starts_the_lists_again() {
        let mut s = Session::new(None);
        s.set_game(Some("eq"));
        s.items.insert(
            1,
            CollectSeen {
                id: 1,
                ..CollectSeen::default()
            },
        );
        s.set_game(Some("eql"));
        assert!(s.items.is_empty());
        assert_eq!(s.saver.game, Some("eql"));
    }
}
