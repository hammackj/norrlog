//! HTTP + WebSocket API, and static hosting for the overlay.
//!
//! The overlay is served from this process rather than from a file:// URL so
//! that OBS can point a Browser Source at a plain http://127.0.0.1 address, and
//! so the Electron windows and OBS all consume exactly the same page.

use crate::engine::{Engine, Snapshot};
use crate::locks::{Guarded, Shared};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::broadcast;

/// Shared application state.
#[derive(Clone)]
pub struct AppState {
    /// Who this daemon is, and who is using it: `/api/hello` and idle exit.
    pub life: Arc<Life>,
    /// The log being followed, and the directory to look for others in.
    pub log_path: std::path::PathBuf,
    pub logs_dir: Option<std::path::PathBuf>,
    /// Durable history; absent when the database could not be opened.
    pub store: Option<Arc<Mutex<crate::store::Store>>>,
    /// The engine, locked briefly for detail queries. The follower thread holds
    /// this while ingesting a batch of lines.
    pub engine: Arc<Mutex<Engine>>,
    /// Latest snapshot, published by the follower so the hot path (overlay
    /// polling, WebSocket fan-out) never contends on the engine lock.
    pub snapshot: Arc<RwLock<Snapshot>>,
    /// Fires whenever a new snapshot is published.
    pub updates: broadcast::Sender<()>,
    /// Things that happened, as they happen: `/api/events`.
    pub events: broadcast::Sender<norrlog_api::Event>,
    /// Item reference data from the eqdb companion site, with the bundled
    /// data behind it.
    pub itemdb: Arc<crate::itemdb::ItemDb>,
    /// The accumulated item-id record. Absent when there is nowhere to keep
    /// it; present but empty when there is no game folder to read.
    pub ids: Option<Arc<Mutex<crate::dumps::Ids>>>,
    /// Panels other apps have put up for the overlay: id -> (panel, put at,
    /// expires at). See [`norrlog_api::Panel`].
    pub panels: Arc<Mutex<Panels>>,
}

/// Overlay panels by id: the panel, when it was put up, when it expires.
pub type Panels = std::collections::HashMap<String, (norrlog_api::Panel, i64, i64)>;

/// What [`my_dumps`] answers with.
type MyDumps = (
    Option<(String, String)>,
    Vec<(String, String)>,
    Vec<norrlog_api::BagSource>,
);

pub fn router(state: AppState) -> Router {
    let router = Router::new()
        .route("/", get(index))
        .route("/overlay", get(overlay_page))
        .route("/api/logs/status", get(logs_status))
        .route("/api/daemon-log", get(daemon_log))
        .route("/api/item-ids", get(item_ids))
        .route("/overlay.css", get(overlay_css))
        .route("/overlay.js", get(overlay_js))
        .route("/api/snapshot", get(snapshot))
        .route("/api/panels", get(panels_list))
        .route(
            "/api/panels/{id}",
            axum::routing::put(panel_put).delete(panel_delete),
        )
        .route("/api/encounters", get(encounters))
        .route("/api/encounters/session", get(session_detail))
        .route("/api/encounters/{id}", get(encounter_detail))
        .route("/api/mobs", get(mobs))
        .route("/api/loot", get(loot))
        .route("/api/coin", get(coin))
        .route("/api/loot/item", get(loot_item))
        .route("/api/classes", get(classes))
        .route("/api/experience", get(experience))
        .route("/api/procs", get(procs))
        .route("/api/lockouts", get(lockouts))
        .route("/api/missions", get(missions))
        .route("/api/tradeskills", get(tradeskills))
        .route("/api/forage", get(forage))
        .route("/api/items", get(items))
        .route("/api/drops", get(drops))
        .route("/api/bestiary", get(bestiary))
        .route("/api/tasks", get(tasks).post(define_task))
        .route("/api/history", get(history))
        .route("/api/raid-kills", get(raid_kills))
        .route("/api/logs", get(logs))
        .route("/api/class-levels", get(class_levels).post(set_class_level))
        .route("/api/export", get(export))
        .route("/api/encounters/export", get(export_encounters))
        .route("/api/charm", get(charm))
        .route("/api/tells", get(tells))
        .route("/api/aa", get(aa))
        .route("/api/item", get(item_lookup))
        .route("/api/item-icon", get(item_icon))
        .route("/api/spell", get(spell_lookup))
        .route("/api/sky", get(sky).post(define_sky_quest))
        .route("/api/questlines", get(questlines))
        .route("/api/questlines/tick", post(questline_tick))
        .route("/api/questlines/here", get(questlines_here))
        .route("/api/achievements", get(achievements))
        .route("/api/wiki", get(wiki))
        .route("/api/incoming", get(incoming))
        .route("/api/buff-marks", get(get_marks).post(set_mark))
        .route(
            "/api/actor-marks",
            get(get_actor_marks).post(set_actor_mark),
        )
        .route("/api/actor-classes", post(set_actor_class))
        .route(
            "/api/class-modules",
            get(get_class_modules).post(set_class_module),
        )
        .route("/api/item-brief", get(item_brief))
        .route("/api/alerts", get(alerts).post(put_alert))
        .route("/api/xp-bar", post(put_xp_bar))
        .route("/api/update/latest", get(get_update_latest))
        .route("/api/update/fetch", post(post_update_fetch))
        .route("/api/alerts/delete", post(delete_alert))
        .route("/api/lines", get(lines))
        .route("/api/search", get(search))
        .route("/api/session", get(session))
        .route("/ws", get(ws_upgrade))
        .route("/api/hello", get(hello))
        .route("/api/events", get(events_upgrade))
        .route("/api/pickups", get(api_pickups))
        .route("/api/bags", get(api_bags))
        .route("/api/bundle", get(api_bundle));
    router
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state.life),
            while_reading,
        ))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state.life),
            touch,
        ))
        // Outermost, so a refused request is not counted as activity.
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state.life),
            local_only,
        ))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Lifecycle: who this is, and whether anybody still needs it
// ---------------------------------------------------------------------------

/// The daemon's identity and its clients.
///
/// One daemon is shared by the parser app and the eqldb collector, and
/// whichever starts first starts it. So nothing owns it, and it has to know
/// for itself when it is no longer wanted: no socket open, and nothing asked
/// of it for a while. Both halves count, because the OBS overlay holds a
/// socket but a script polling `/api/snapshot` does not.
pub struct Life {
    hello: norrlog_api::Hello,
    clients: std::sync::atomic::AtomicUsize,
    /// When this was made, on the monotonic clock: what `last_activity`
    /// counts from, so a change to the system clock neither ends an idle
    /// daemon early nor keeps it up late.
    epoch: std::time::Instant,
    /// Milliseconds after `epoch` of the last request or socket close.
    last_activity: std::sync::atomic::AtomicU64,
    /// Stay up with no client: the tray's "keep running". An OBS browser
    /// source polls rather than holding a socket, so it never counts.
    stay: std::sync::atomic::AtomicBool,
    /// On the initial parse of the log. Not idle, however long it takes: the
    /// engine is held for all of it, so nobody's request is answered and
    /// nothing can count as wanting the daemon. An 800 MB log takes over a
    /// minute, past the app's idle exit, and the daemon used to stop itself
    /// before it had ever answered.
    parsing: std::sync::atomic::AtomicBool,
    /// How far that parse has read, in bytes, of how many.
    parse_read: std::sync::atomic::AtomicU64,
    parse_total: std::sync::atomic::AtomicU64,
    /// Something besides a client that needs the daemon up: background work
    /// no window has to watch.
    busy: std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl Life {
    pub fn new(hello: norrlog_api::Hello) -> Life {
        Life {
            hello,
            clients: Default::default(),
            epoch: std::time::Instant::now(),
            last_activity: Default::default(),
            stay: Default::default(),
            parsing: Default::default(),
            parse_read: Default::default(),
            parse_total: Default::default(),
            busy: Default::default(),
        }
    }

    /// Keep the daemon up while `busy` says so, client or not. Set once.
    #[allow(dead_code)] // for a build that adds such work
    pub fn keep_up_while(&self, busy: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.busy.set(Box::new(busy));
    }

    fn is_busy(&self) -> bool {
        self.busy.get().is_some_and(|f| f())
    }

    pub fn is_parsing(&self) -> bool {
        self.parsing.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Record how far the initial parse has read.
    pub fn parse_progress(&self, read: u64, total: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        self.parse_total.store(total, Relaxed);
        self.parse_read.store(read, Relaxed);
    }

    /// Mark the initial parse begun or done. Done starts the idle wait from
    /// now: a client that gave up waiting is retrying, and needs the time to
    /// find the daemon answering.
    pub fn set_parsing(&self, on: bool) {
        self.parsing.store(on, std::sync::atomic::Ordering::SeqCst);
        self.touch();
    }

    pub fn stays(&self) -> bool {
        self.stay.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn set_stay(&self, on: bool) {
        self.stay.store(on, std::sync::atomic::Ordering::SeqCst);
        // Unticking starts the idle wait from now, not from whenever the
        // last client left an hour ago.
        self.touch();
    }

    pub fn hello(&self) -> norrlog_api::Hello {
        use std::sync::atomic::Ordering::{Relaxed, SeqCst};
        norrlog_api::Hello {
            clients: self.clients(),
            parsing: self
                .parsing
                .load(SeqCst)
                .then(|| norrlog_api::ParseProgress {
                    read: self.parse_read.load(Relaxed),
                    total: self.parse_total.load(Relaxed),
                }),
            ..self.hello.clone()
        }
    }

    pub fn clients(&self) -> usize {
        self.clients.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn touch(&self) {
        let since = std::time::Instant::now().saturating_duration_since(self.epoch);
        self.last_activity.store(
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX),
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    /// Whether nobody has needed this daemon for `secs` seconds as of `now`.
    pub fn idle_past(&self, now: std::time::Instant, secs: u64) -> bool {
        self.idle_for(now)
            .is_some_and(|idle| idle >= std::time::Duration::from_secs(secs))
    }

    /// How long since anybody needed this daemon, or `None` while a client
    /// is connected or it has been told to stay.
    pub fn idle_for(&self, now: std::time::Instant) -> Option<std::time::Duration> {
        if self.is_busy() {
            // Busy counts as activity: the wait starts when it stops.
            self.touch();
            return None;
        }
        (self.clients() == 0
            && !self.stays()
            && !self.parsing.load(std::sync::atomic::Ordering::SeqCst))
        .then(|| {
            let last = std::time::Duration::from_millis(
                self.last_activity.load(std::sync::atomic::Ordering::SeqCst),
            );
            now.saturating_duration_since(self.epoch)
                .saturating_sub(last)
        })
    }

    /// Count a socket for as long as the returned guard lives.
    fn connect(self: &Arc<Self>) -> ClientGuard {
        self.clients
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.touch();
        ClientGuard(Arc::clone(self))
    }
}

/// Uncounts a client when its socket task ends, however it ends.
struct ClientGuard(Arc<Life>);

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0
            .clients
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        // From the close, not from the open: the idle wait starts when the
        // last client *leaves*.
        self.0.touch();
    }
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Every request is a sign of life.
async fn touch(
    State(life): State<Arc<Life>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    life.touch();
    next.run(req).await
}

/// Answer at once while the first read of the log is running.
///
/// That read holds the engine throughout, and nearly every handler locks
/// it, blocking a runtime worker while it waits. The overlay and the app
/// poll, so within a minute every worker was parked on the lock and even
/// `/api/hello`, which never touches the engine, went unanswered: the app
/// reported the daemon lost instead of showing how far the read had got.
/// Only `/api/hello` and the pages themselves (no `/api` or `/ws`) are let
/// through; everything else is told to come back.
async fn while_reading(
    State(life): State<Arc<Life>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if life.is_parsing() && waits_on_the_engine(req.uri().path()) {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "norrlogd is still reading the log; /api/hello says how far",
        );
    }
    next.run(req).await
}

fn waits_on_the_engine(path: &str) -> bool {
    path != "/api/hello" && (path.starts_with("/api/") || path == "/ws")
}

/// Refuse requests that a web page elsewhere made through the user's browser.
///
/// Listening on loopback keeps other machines out, not other websites: any
/// page the user has open can open a WebSocket to 127.0.0.1, and the snapshot
/// it would be sent names the character, the zone, the tells. So:
///
/// * **Origin**, when a browser sends one, must be one of this daemon's own
///   pages (the overlay, in OBS or a browser), or `file://`, which is how
///   the Electron app's pages are loaded while it lasts. `null` is refused:
///   a sandboxed frame on any site sends it.
/// * **Host** must name this daemon. A page on a domain re-pointed at
///   127.0.0.1 (DNS rebinding) is same-origin with itself, and sends its own
///   name here.
///
/// Native clients (Norrlog, the collector, curl) send no Origin and a Host
/// of `127.0.0.1:port`, and pass.
async fn local_only(
    State(life): State<Arc<Life>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if let Some(why) = refusal(req.headers(), life.hello.port) {
        return api_error(StatusCode::FORBIDDEN, why);
    }
    next.run(req).await
}

/// Why a request is refused, or `None` to let it through.
fn refusal(headers: &axum::http::HeaderMap, port: u16) -> Option<String> {
    // A header that is not text cannot name this daemon either.
    let text = |name| {
        headers
            .get(name)
            .map(|v: &axum::http::HeaderValue| v.to_str().unwrap_or("?").to_string())
    };
    if let Some(host) = text(axum::http::header::HOST).filter(|h| !is_local_host(h, port)) {
        return Some(format!("refused: Host {host} is not this daemon"));
    }
    if let Some(origin) = text(axum::http::header::ORIGIN).filter(|o| !is_local_origin(o, port)) {
        return Some(format!("refused: requests from {origin} are not accepted"));
    }
    None
}

fn is_local_host(host: &str, port: u16) -> bool {
    ["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|h| host.eq_ignore_ascii_case(&format!("{h}:{port}")))
}

fn is_local_origin(origin: &str, port: u16) -> bool {
    origin == "file://"
        || origin
            .strip_prefix("http://")
            .is_some_and(|host| is_local_host(host, port))
}

/// Exit once nobody has needed this daemon for `secs` seconds.
///
/// Checked on a timer rather than at the moment the last client leaves, so a
/// client that reconnects — an app reloading its window, OBS switching scenes
/// — is not a reason to exit. History is flushed on its own timer, so
/// whatever the last flush wrote is what a kill would have left.
pub fn spawn_idle_exit(life: Arc<Life>, secs: u64) {
    tokio::spawn(async move {
        let tick = std::time::Duration::from_secs(secs.clamp(1, 5));
        loop {
            tokio::time::sleep(tick).await;
            if life.idle_past(std::time::Instant::now(), secs) {
                use std::io::Write;
                let _ = writeln!(
                    std::io::stderr(),
                    "[norrlogd] no client for {secs}s; exiting"
                );
                std::process::exit(0);
            }
        }
    });
}

/// `GET /api/hello`.
async fn hello(State(s): State<AppState>) -> Json<norrlog_api::Hello> {
    // Not waiting on the engine: the initial parse holds it throughout, and
    // this is how a client hears how far that parse has got. A handler
    // blocked on it also holds a runtime worker, and enough of those stopped
    // the daemon accepting connections at all.
    let (clock_offset, zone) = if s.life.is_parsing() {
        (None, None)
    } else {
        let e = s.engine.locked("engine");
        (e.clock_offset(), e.zone_place())
    };
    Json(norrlog_api::Hello {
        clock_offset,
        zone,
        ..s.life.hello()
    })
}

// ---------------------------------------------------------------------------
// Static assets
// ---------------------------------------------------------------------------

// Assets are embedded so the binary runs from anywhere, including when
// launched as a child process with an arbitrary working directory.

/// The bundled item data, now empty.
///
/// It was a copy of 220 eqlwiki.com item pages (stats and icons), compiled in
/// as an offline fallback. The wiki states no license and the icons are game
/// art, so it could not ship in the open-source build. eqldb, which already
/// served 211 of the 220, is the only source now. `/api/wiki` and the `wiki`
/// field of `/api/item` stay, empty, so both apps keep working while they
/// still ask for them.
const WIKI_ITEMS: &str = "{}";

const OVERLAY_HTML: &str = include_str!("../assets/overlay.html");
const OVERLAY_CSS: &str = include_str!("../assets/overlay.css");
const OVERLAY_JS: &str = include_str!("../assets/overlay.js");
const INDEX_HTML: &str = include_str!("../assets/index.html");

fn html(body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

async fn index() -> Response {
    html(INDEX_HTML)
}

async fn overlay_page() -> Response {
    html(OVERLAY_HTML)
}

async fn overlay_css() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        OVERLAY_CSS,
    )
        .into_response()
}

async fn overlay_js() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        OVERLAY_JS,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// REST
// ---------------------------------------------------------------------------

async fn snapshot(State(s): State<AppState>) -> Json<Snapshot> {
    Json(s.snapshot.reading("snapshot").clone())
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    /// Case-insensitive substring match on the encounter title.
    search: Option<String>,
    zone: Option<String>,
    /// Only encounters at or after this unix timestamp.
    since: Option<i64>,
    /// Only encounters at or before this unix timestamp.
    until: Option<i64>,
    /// Drop fights shorter than this many seconds; filters out trash pulls.
    min_duration: Option<i64>,
    /// Class trio that fought it, e.g. "WAR/DRU/BRD". Order-insensitive: the
    /// label is canonical, but nobody types it that way.
    build: Option<String>,
    /// Instance tier, 0-4. "all d4 fights" is the question this answers.
    difficulty: Option<u8>,
}

/// Does this fight involve a creature the searcher named?
///
/// Matched against every opponent, not only the title. `title` names the
/// creature that took the most damage and folds the rest into "+N more", so
/// on a log where two thirds of fights have more than one opponent, a name
/// search over titles alone found 32% of the fights that actually contained
/// the creature. The one you are looking for is more often inside the "+N".
fn search_matches(enc: &norrlog_core::encounter::Encounter, needle: &str) -> bool {
    enc.title().to_lowercase().contains(needle)
        || enc
            .opponents()
            .iter()
            .any(|o| o.to_lowercase().contains(needle))
}

/// Compare a requested build against a canonical label, ignoring order and
/// separators, so "brd/dru/war", "WAR DRU BRD" and "WAR/DRU/BRD" all match.
fn build_matches(want: &str, label: &str) -> bool {
    let norm = |s: &str| {
        let mut parts: Vec<String> = s
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|p| !p.is_empty())
            .map(|p| p.to_uppercase())
            .collect();
        parts.sort();
        parts
    };
    let (w, l) = (norm(want), norm(label));
    // A partial request is a filter, not an equality test: "WAR" finds every
    // build containing a warrior, which is what someone comparing builds wants.
    !w.is_empty() && w.iter().all(|p| l.contains(p))
}

/// The historical browser: filter and page through every parsed encounter.
async fn encounters(
    State(s): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let search = q.search.map(|v| v.to_lowercase());
    let zone = q.zone.map(|v| v.to_lowercase());

    // Newest first: the most recent fight is nearly always the one wanted.
    let filtered: Vec<_> = engine
        .encounters()
        .iter()
        .rev()
        .filter(|e| {
            if let Some(sc) = &search {
                if !search_matches(e, sc) {
                    return false;
                }
            }
            if let Some(z) = &zone {
                if !e
                    .zone
                    .as_ref()
                    .is_some_and(|ez| ez.to_lowercase().contains(z))
                {
                    return false;
                }
            }
            if q.since.is_some_and(|t| e.end < t) {
                return false;
            }
            if q.until.is_some_and(|t| e.start > t) {
                return false;
            }
            if q.min_duration.is_some_and(|d| e.duration() < d) {
                return false;
            }
            if let Some(d) = q.difficulty {
                let tier = e
                    .zone
                    .as_deref()
                    .map(norrlog_core::lockout::difficulty_of)
                    .unwrap_or(0);
                if tier != d {
                    return false;
                }
            }
            true
        })
        // Build last and separately: resolving it means scanning class evidence
        // around the fight, which is far dearer than any other test here, so it
        // only runs on what survived them.
        .filter(|e| {
            q.build.as_deref().is_none_or(|want| {
                build_matches(want, &engine.build_label(e.start + (e.end - e.start) / 2))
            })
        })
        .collect();

    let total = filtered.len();
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(100).min(1000);
    let page: Vec<_> = filtered
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|e| engine.summarise(e, false))
        .collect();

    Json(serde_json::json!({ "total": total, "offset": offset, "encounters": page }))
}

/// The historical browser, one row per creature instead of per fight.
///
/// Same filters as `/api/encounters`, so the two are interchangeable views of
/// the same question; `search` matches the creature's own name here, which is
/// the whole point of the view.
async fn mobs(State(s): State<AppState>, Query(q): Query<ListQuery>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let search = q.search.map(|v| v.to_lowercase());
    let zone = q.zone.map(|v| v.to_lowercase());

    let mut rows: Vec<norrlog_api::MobRow> = Vec::new();
    for e in engine.encounters().iter().rev() {
        if let Some(z) = &zone {
            if !e
                .zone
                .as_ref()
                .is_some_and(|ez| ez.to_lowercase().contains(z))
            {
                continue;
            }
        }
        if q.since.is_some_and(|t| e.end < t) || q.until.is_some_and(|t| e.start > t) {
            continue;
        }
        if q.min_duration.is_some_and(|d| e.duration() < d) {
            continue;
        }
        let difficulty = e
            .zone
            .as_deref()
            .map(norrlog_core::lockout::difficulty_of)
            .unwrap_or(0);
        if q.difficulty.is_some_and(|d| difficulty != d) {
            continue;
        }
        let per_mob = e.per_mob();
        // Matching creatures only. The rest of the pull is not what was asked
        // for, and listing it would put the old problem back one level down.
        let wanted: Vec<_> = per_mob
            .iter()
            .filter(|m| {
                search
                    .as_deref()
                    .is_none_or(|sc| m.name.to_lowercase().contains(sc))
            })
            .collect();
        if wanted.is_empty() {
            continue;
        }
        // Last and separately, as in `encounters`: resolving a build is dearer
        // than any other test here, so it only runs on what survived them.
        let build = engine.build_label(e.start + (e.end - e.start) / 2);
        if q.build
            .as_deref()
            .is_some_and(|want| !build_matches(want, &build))
        {
            continue;
        }
        let shared_with = per_mob.len().saturating_sub(1);
        for m in wanted {
            rows.push(norrlog_api::MobRow {
                encounter_id: e.id,
                name: m.name.clone(),
                zone: e.zone.clone(),
                start: e.start,
                duration: e.duration(),
                build: build.clone(),
                difficulty,
                damage_done_to_it: m.damage_done_to_it,
                damage_it_did: m.damage_it_did,
                kills: m.kills,
                loot: m.loot,
                resists: m.resists,
                shared_with,
            });
        }
    }

    let total = rows.len();
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(100).min(1000);
    let page: Vec<_> = rows.into_iter().skip(offset).take(limit).collect();
    Json(
        serde_json::to_value(norrlog_api::MobPage {
            total,
            offset,
            mobs: page,
        })
        .unwrap_or_default(),
    )
}

/// Export chosen fights as a write-up.
///
/// Takes the same filters as the browser plus an explicit `ids` list, so what
/// you exported is what you were looking at. Markdown by default because the
/// output is meant to be pasted into a guide; CSV when it is meant to be
/// totalled up somewhere else.
async fn export_encounters(
    State(s): State<AppState>,
    Query(q): Query<ExportEncountersQuery>,
) -> Response {
    let engine = s.engine.locked("engine");
    let ids: Option<Vec<u64>> = q.ids.as_deref().map(|raw| {
        raw.split(',')
            .filter_map(|p| p.trim().parse::<u64>().ok())
            .collect()
    });

    let mut chosen: Vec<_> = engine
        .encounters()
        .iter()
        .filter(|e| match &ids {
            Some(list) => list.contains(&e.id),
            None => true,
        })
        .filter(|e| {
            q.search
                .as_deref()
                .is_none_or(|sc| search_matches(e, &sc.to_lowercase()))
        })
        .filter(|e| {
            q.difficulty.is_none_or(|d| {
                e.zone
                    .as_deref()
                    .map(norrlog_core::lockout::difficulty_of)
                    .unwrap_or(0)
                    == d
            })
        })
        .filter(|e| {
            q.build.as_deref().is_none_or(|want| {
                build_matches(want, &engine.build_label(e.start + (e.end - e.start) / 2))
            })
        })
        .collect();
    chosen.sort_by_key(|e| e.start);

    // With the meter: an export exists to be read by someone who was not
    // there, so the per-ability and per-creature detail is the point.
    let full: Vec<_> = chosen.iter().map(|e| engine.summarise(e, true)).collect();

    let csv = q.format.as_deref() == Some("csv");
    let body = if csv {
        render_encounters_csv(&full)
    } else {
        render_encounters_markdown(&full)
    };
    let (ctype, name) = if csv {
        ("text/csv", "encounters.csv")
    } else {
        ("text/markdown", "encounters.md")
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, format!("{ctype}; charset=utf-8")),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        body,
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct ExportEncountersQuery {
    /// Comma-separated encounter ids. Absent means everything the other
    /// filters allow.
    ids: Option<String>,
    search: Option<String>,
    build: Option<String>,
    difficulty: Option<u8>,
    format: Option<String>,
}

fn fmt_hms(seconds: i64) -> String {
    let (m, s) = (seconds / 60, seconds % 60);
    if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

/// The item-id record, whole.
///
/// Served rather than left as a file for other programs to find, because a
/// file is a path every reader has to be told and this daemon is already the
/// thing that knows where the record lives. The capture tree reads it to
/// decide which items still want photographing; `eqldb-export` reads it into
/// the bundle.
///
/// Whole rather than paged: it is a couple of thousand rows and every caller
/// so far wants all of them.
async fn item_ids(State(state): State<AppState>) -> impl IntoResponse {
    let Some(ids) = &state.ids else {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "no item-id record: this daemon has no config directory to keep one in"
            })),
        )
            .into_response();
    };
    let guard = ids.locked("item ids");
    Json(serde_json::json!({
        "path": guard.path().to_string_lossy(),
        "registry": guard.registry(),
    }))
    .into_response()
}

// An earlier draft let a carried item answer to the other names its id has been
// written under, on the reasoning that the site might use a different spelling.
// It is wrong here, and the real data said so: `also_known_as` conflates a
// rename, which is the same item, with an item's Exaltation augment, which
// shares its number and is a *different* item. This machine carries
// `Brell's Girdle` at +3 and +5 and a `Brell's Girdle (Exaltation)` at 0;
// pooling those grades claimed an ungraded girdle was in the bag and unblocked
// it, when photographing the augment yields a reading of the augment. It moved
// 9 items out of `blocked` that belong there. Nothing in the registry tells the
// two kinds of alias apart, so names are matched as `match_key` folds them ---
// case, the `+N` grade, and whitespace, which is every difference actually
// observed between what the client writes and what the site stores.
//
// `match_key` does not fold the backtick into the apostrophe and does not need
// to: the site stores an item under the client's own spelling, so both sides
// write the same character. Measured against the live wanted list and four
// dumps -- 14 backtick names on each side -- folding it gains 0 matches of 156.

/// The inventory dumps of the character this daemon follows: who that is,
/// each file's text, and each file's age.
///
/// Whose bags: the client writes one dump per character and this daemon
/// follows one log, so "in your bags" means the character on that log and not
/// every character who has ever typed the command. A player on Tharn was
/// offered things sitting in Mirela's bags 44 hours ago --- not
/// a prompt but a trip to the bank and a character select.
///
/// Read from the files rather than the id record, which remembers every id
/// ever seen. Sorted newest first.
fn my_dumps(state: &AppState, ids: &Arc<Mutex<crate::dumps::Ids>>) -> MyDumps {
    let me: Option<(String, String)> = state.store.as_ref().and_then(|st| {
        let st = st.lock().ok()?;
        let (c, sv) = st.identity();
        (!c.is_empty() && !sv.is_empty()).then(|| (c.to_string(), sv.to_string()))
    });
    let guard = ids.locked("item ids");
    let mut read = Vec::new();
    let mut seen = Vec::new();
    for (path, kind) in guard.sources() {
        if kind != norrlog_core::itemids::Source::Inventory {
            continue;
        }
        let file = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !mine(&file, me.as_ref()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let age = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs());
        seen.push(norrlog_api::BagSource {
            file: file.clone(),
            age_seconds: age,
        });
        read.push((file, text));
    }
    seen.sort_by_key(|b| b.age_seconds.unwrap_or(u64::MAX));
    (me, read, seen)
}

/// Items in the dumps, one per name as [`crate::itemdb::match_key`] folds it,
/// with every grade held.
fn bag_items(dumps: &[(String, String)]) -> Vec<norrlog_api::BagItem> {
    let mut out: std::collections::BTreeMap<String, (String, std::collections::BTreeSet<u32>)> =
        Default::default();
    for (_, text) in dumps {
        let Ok(rows) = norrlog_core::itemids::read_inventory(text) else {
            continue;
        };
        for r in rows {
            let k = crate::itemdb::match_key(&r.item);
            if k.is_empty() {
                continue;
            }
            let name = norrlog_core::drops::split_grade(&r.item)
                .0
                .trim()
                .to_string();
            out.entry(k)
                .or_insert_with(|| (name, Default::default()))
                .1
                .insert(r.grade);
        }
    }
    out.into_iter()
        .map(|(key, (name, grades))| norrlog_api::BagItem {
            name,
            key,
            grades: grades.into_iter().collect(),
        })
        .collect()
}

/// Is this dump the bags of the character the daemon is following?
///
/// Both halves have to be known before a file is refused. The daemon learns
/// who it is from the log's filename and whose a dump is from the dump's, and
/// either can be missing --- a renamed file parses to nothing, and a daemon
/// started on a log with no identity in its name knows nobody. Refusing on a
/// half-known answer would empty the list for a reason invisible from the
/// outside, so an unknown on either side lets the file through and the answer
/// says which case it is in.
fn mine(file: &str, me: Option<&(String, String)>) -> bool {
    let (Some(me), Some(whose)) = (me, norrlog_core::itemids::who(file)) else {
        return true;
    };
    &whose == me
}

fn render_encounters_markdown(encs: &[crate::engine::EncounterSummary]) -> String {
    let mut out = String::from("# Encounters\n");
    for e in encs {
        let when = time::OffsetDateTime::from_unix_timestamp(e.start)
            .map(|t| {
                format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}",
                    t.year(),
                    t.month() as u8,
                    t.day(),
                    t.hour(),
                    t.minute()
                )
            })
            .unwrap_or_default();
        out.push_str(&format!("\n## {}\n\n", e.title));
        out.push_str(&format!(
            "- **When** {when} · **{}**\n- **Zone** {}{}\n- **Build** {}\n",
            fmt_hms(e.duration),
            e.zone.as_deref().unwrap_or("unknown"),
            if e.difficulty > 0 {
                format!(" (d{})", e.difficulty)
            } else {
                String::new()
            },
            if e.build.is_empty() {
                "unknown"
            } else {
                &e.build
            },
        ));
        out.push_str(&format!(
            "- **You** {} damage, {:.0} dps · {} taken · {} deaths\n",
            e.your_damage, e.your_dps, e.your_damage_taken, e.your_deaths
        ));
        if e.kills > 0 || e.loot_count > 0 {
            out.push_str(&format!(
                "- **Result** {} kills, {} items\n",
                e.kills, e.loot_count
            ));
        }

        if !e.mobs.is_empty() {
            out.push_str("\n### What was fought\n\n| Creature | Killed | Damage into it | Its output | Loot |\n|---|--:|--:|--:|--:|\n");
            for m in &e.mobs {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} |\n",
                    m.name, m.kills, m.damage_done_to_it, m.damage_it_did, m.loot
                ));
            }
        }

        for g in &e.outgoing_groups {
            out.push_str(&format!(
                "\n### {} — {} ({:.0} dps, {:.0}% of your damage)\n\n| Ability | Damage | DPS | Hits | Crits | Max | Avg |\n|---|--:|--:|--:|--:|--:|--:|\n",
                g.group,
                g.damage,
                g.dps,
                g.share * 100.0
            ));
            for a in &g.abilities {
                out.push_str(&format!(
                    "| {} | {} | {:.1} | {} | {} | {} | {:.0} |\n",
                    a.name, a.damage, a.dps, a.hits, a.crits, a.max, a.average
                ));
            }
        }

        if !e.resists.is_empty() {
            out.push_str(
                "\n### Resisted\n\n| Spell | Resisted | Landed | Rate |\n|---|--:|--:|--:|\n",
            );
            for r in &e.resists {
                out.push_str(&format!(
                    "| {} | {} | {} | {} |\n",
                    r.spell,
                    r.resisted,
                    r.landed,
                    if r.resisted + r.landed == 0 {
                        "—".to_string()
                    } else {
                        format!("{:.0}%", r.rate() * 100.0)
                    }
                ));
            }
        }
    }
    out
}

fn render_encounters_csv(encs: &[crate::engine::EncounterSummary]) -> String {
    let mut out = String::from(
        "start,title,zone,difficulty,build,duration,your_damage,your_dps,damage_taken,deaths,kills,loot\n",
    );
    for e in encs {
        out.push_str(&format!(
            "{},\"{}\",\"{}\",{},{},{},{},{:.1},{},{},{},{}\n",
            e.start,
            e.title.replace('"', "'"),
            e.zone.as_deref().unwrap_or("").replace('"', "'"),
            e.difficulty,
            e.build,
            e.duration,
            e.your_damage,
            e.your_dps,
            e.your_damage_taken,
            e.your_deaths,
            e.kills,
            e.loot_count
        ));
    }
    out
}

/// Full detail for one fight, including per-actor and per-ability breakdowns.
async fn encounter_detail(State(s): State<AppState>, AxPath(id): AxPath<u64>) -> Response {
    let engine = s.engine.locked("engine");
    match engine.encounter(id) {
        Some(e) => Json(serde_json::json!({
            "summary": engine.summarise(e, true),
            "encounter": e,
            "charmed_pets": e.charmed_pets(),
            // Everything that fought for you, summoned pets included. Kept
            // beside `charmed_pets` rather than replacing it: the charm
            // figures — uptime, breaks — are only meaningful for charms.
            "your_pets": e.your_pets(),
            "your_damage_with_pets": e.your_damage_with_pets(),
        }))
        .into_response(),
        None => (StatusCode::NOT_FOUND, "no such encounter").into_response(),
    }
}

/// Every fight of this session merged into one, in the shape of
/// [`encounter_detail`], so the Encounters tab can open it like a fight. Rates
/// are per second of combat; `fights` and `combat_seconds` say what went in.
async fn session_detail(State(s): State<AppState>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let (e, summary, fights, combat) = engine.session_merged(false);
    Json(serde_json::json!({
        "summary": summary,
        "charmed_pets": e.charmed_pets(),
        "your_pets": e.your_pets(),
        "your_damage_with_pets": e.your_damage_with_pets(),
        "encounter": e,
        "fights": fights,
        "combat_seconds": combat,
        "session_start": engine.session_start(),
    }))
}

#[derive(Debug, Deserialize)]
struct LootQuery {
    /// Restrict to the current play session.
    ///
    /// Taken as a string rather than a bool so `session=1` works as well as
    /// `session=true`. A strict bool rejects the whole request for a URL a
    /// person would reasonably type, and the other overlay options here
    /// already use `1`.
    #[serde(default)]
    session: Option<String>,
}

impl LootQuery {
    fn session(&self) -> bool {
        matches!(
            self.session.as_deref(),
            Some("1") | Some("true") | Some("yes") | Some("")
        )
    }
}

async fn loot(
    State(s): State<AppState>,
    Query(q): Query<LootQuery>,
) -> Json<norrlog_api::LootList> {
    let engine = s.engine.locked("engine");
    let start = engine.session_start();
    let items = engine.loot_tally_since(q.session().then_some(start));
    Json(norrlog_api::LootList {
        total: items.len(),
        items,
        // Always reported, so the UI can label the session without a second
        // request and can say when it began even while showing everything.
        session_start: start,
        session_coin_copper: engine.session_coin(),
    })
}

/// This session's coin and rate, and the total across every log on file.
async fn coin(State(s): State<AppState>) -> Json<norrlog_api::CoinReport> {
    use norrlog_core::collect::CoinKind;
    let source = s.log_path.to_string_lossy().to_string();
    let (mut report, live, game) = {
        let e = s.engine.locked("engine");
        let (start, now) = (e.session_start(), e.now());
        let session = if start > 0 {
            coin_split(e.coin().by_kind_since(start))
        } else {
            norrlog_api::CoinSplit::default()
        };
        let elapsed = now - start;
        let report = norrlog_api::CoinReport {
            session_start: start,
            now,
            session,
            per_hour: (start > 0 && elapsed >= 300)
                .then(|| (session.income as f64 * 3600.0 / elapsed as f64).round() as u64),
            last_hour: e.coin().income_since(now - 3600),
            ..Default::default()
        };
        let live: Vec<crate::store::CoinRow> = e
            .coin()
            .totals()
            .iter()
            .map(|((day, zone, kind), t)| crate::store::CoinRow {
                day: *day,
                zone: zone.clone(),
                kind: kind.as_str().to_string(),
                copper: t.copper,
                times: t.times,
                first: t.first,
                last: t.last,
            })
            .collect();
        (report, live, e.game())
    };
    let stored = s
        .store
        .as_ref()
        .and_then(|st| st.locked("history").coin_rows(game, &source).ok())
        .unwrap_or_default();
    let mut all: std::collections::BTreeMap<CoinKind, u64> = Default::default();
    let mut days: std::collections::BTreeMap<i64, (u64, u64)> = Default::default();
    let mut zones: std::collections::HashMap<String, u64> = Default::default();
    for r in stored.iter().chain(&live) {
        let Some(kind) = CoinKind::parse(&r.kind) else {
            continue;
        };
        *all.entry(kind).or_default() += r.copper;
        let d = days.entry(r.day).or_default();
        if kind.income() {
            d.0 += r.copper;
            if !r.zone.is_empty() {
                *zones.entry(r.zone.clone()).or_default() += r.copper;
            }
        } else {
            d.1 += r.copper;
        }
        report.since = Some(report.since.map_or(r.first, |f| f.min(r.first)));
    }
    report.all_time = coin_split(all);
    report.days = days
        .into_iter()
        .rev()
        .take(14)
        .map(|(day, (income, spent))| norrlog_api::CoinDay {
            date: log_date(day),
            income,
            spent,
        })
        .collect();
    let mut zones: Vec<norrlog_api::CoinZone> = zones
        .into_iter()
        .map(|(zone, income)| norrlog_api::CoinZone { zone, income })
        .collect();
    zones.sort_by(|a, b| b.income.cmp(&a.income).then(a.zone.cmp(&b.zone)));
    zones.truncate(8);
    report.zones = zones;
    Json(report)
}

fn coin_split(
    by: std::collections::BTreeMap<norrlog_core::collect::CoinKind, u64>,
) -> norrlog_api::CoinSplit {
    use norrlog_core::collect::CoinKind as K;
    let get = |k| by.get(&k).copied().unwrap_or(0);
    let split = norrlog_api::CoinSplit {
        corpse: get(K::Corpse),
        autosold: get(K::AutoSold),
        merchant: get(K::Merchant),
        spent: get(K::Spent),
        income: 0,
    };
    norrlog_api::CoinSplit {
        income: split.corpse + split.autosold + split.merchant,
        ..split
    }
}

/// `YYYY-MM-DD` for a day number of the log's clock.
fn log_date(day: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(day * 86_400)
        .map(|t| format!("{:04}-{:02}-{:02}", t.year(), t.month() as u8, t.day()))
        .unwrap_or_default()
}

#[derive(Debug, Deserialize)]
struct LootItemQuery {
    item: String,
}

/// Drill into one item: which creatures dropped it, how often against how many
/// kills, where, and what it was worth.
///
/// Takes the name as a query parameter rather than a path segment: item names
/// contain slashes, apostrophes and plus signs, and routing on them means
/// fighting the encoding for no benefit.
async fn loot_item(State(s): State<AppState>, Query(q): Query<LootItemQuery>) -> Response {
    let engine = s.engine.locked("engine");
    match engine.loot_detail(&q.item) {
        Some(d) => Json(d).into_response(),
        None => (StatusCode::NOT_FOUND, "no such item in this log").into_response(),
    }
}

/// Level-progression analysis: per-level history, best zones, best mobs.
/// Everything that fired on its own, and how often per minute of combat.
async fn procs(State(s): State<AppState>) -> Json<norrlog_core::procs::ProcReport> {
    Json(s.engine.locked("engine").proc_report())
}

async fn experience(State(s): State<AppState>) -> Json<crate::engine::ExperienceReport> {
    let engine = s.engine.locked("engine");
    let now = engine.now();
    Json(engine.experience_report(now))
}

/// What level each class in the loadout is.
///
/// Separate from `/api/experience`, which reports progress through whatever
/// level the client last announced. Classes level independently here, so one
/// number cannot describe a loadout.
async fn class_levels(
    State(s): State<AppState>,
) -> Json<norrlog_core::classlevel::ClassLevelReport> {
    let engine = s.engine.locked("engine");
    Json(engine.class_level_report())
}

#[derive(Debug, Deserialize)]
struct ClassLevelBody {
    /// Class abbreviation, e.g. "WAR".
    class: String,
    level: u32,
}

/// Record a level the player read off their own character sheet.
///
/// Persisted, because it is the answer to the cases inference cannot reach —
/// and because retyping it after every restart would be absurd.
///
/// Saved first, then applied: a correction the database refused would show
/// as made and then be gone at the next start. A refusal is an error status
/// with the reason, and the engine is left as it was. With no history kept
/// at all (no data directory), the level is applied for this run and the
/// answer says it was not saved, as the settings endpoints do.
async fn set_class_level(State(s): State<AppState>, Json(body): Json<ClassLevelBody>) -> Response {
    let Some(class) = norrlog_core::class::parse_class_list(&body.class)
        .into_iter()
        .next()
    else {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("unknown class {:?}", body.class),
        );
    };
    let (cap, at) = {
        let engine = s.engine.locked("engine");
        (engine.level_cap(), engine.now())
    };
    if body.level == 0 || body.level > cap {
        return api_error(StatusCode::BAD_REQUEST, format!("a level from 1 to {cap}"));
    }
    let apply = || {
        s.engine
            .locked("engine")
            .set_stated_level(class, body.level, at);
    };
    let Some(store) = &s.store else {
        apply();
        return saved_or_not(Err(anyhow::anyhow!(
            "no history is kept, so it lasts until norrlogd stops"
        )));
    };
    let saved = match store.lock() {
        Ok(mut st) => st
            .put_class_level(class.abbrev(), body.level, at)
            .map_err(|e| e.to_string()),
        Err(_) => Err("the history database is unavailable after an earlier failure".to_string()),
    };
    match saved {
        Ok(()) => {
            apply();
            Json(serde_json::json!({"ok": true, "class": class.abbrev(), "level": body.level}))
                .into_response()
        }
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Not saved: {e}")),
    }
}

/// Weekly/daily boss lockouts, as a boss x difficulty grid.
async fn lockouts(State(s): State<AppState>) -> Json<norrlog_core::lockout::LockoutReport> {
    let engine = s.engine.locked("engine");
    let now = engine.now();
    Json(engine.lockout_report(now))
}

/// Missions' replay timers: those still running and those run out within
/// a day.
async fn missions(State(s): State<AppState>) -> Json<norrlog_api::ReplayReport> {
    let engine = s.engine.locked("engine");
    let now = engine.now();
    Json(engine.replay_report(now))
}

/// Tradeskill progress, combines and component use.
async fn tradeskills(
    State(s): State<AppState>,
) -> Json<norrlog_core::tradeskill::TradeskillReport> {
    let engine = s.engine.locked("engine");
    Json(engine.tradeskill_report())
}

/// The item database: recipes, drop sources, prices and combine counts, one
/// record per item, tagged with the game the observations came from.
///
/// This is the export a reference site would consume. Curated fields (recipes,
/// tools) and observed fields (drops, prices, combines) are kept in separate
/// keys so a reader can always tell which is which.
async fn items(State(s): State<AppState>) -> Json<crate::engine::ItemDatabase> {
    let mut db = { s.engine.locked("engine").item_database() };

    // Everything on file, not only what this log happens to contain — the
    // point of collecting is that it accumulates. Rows for other games are
    // left out rather than pooled: the same creature need not drop the same
    // things in both.
    if let Some(store) = &s.store {
        if let Ok(st) = store.lock() {
            let kills: std::collections::HashMap<String, u64> = st
                .all_kills()
                .unwrap_or_default()
                .into_iter()
                .filter(|(g, _, _)| *g == db.game.slug())
                .map(|(_, npc, n)| (npc.to_lowercase(), n))
                .collect();
            if let Ok(rows) = st.all_drops() {
                for row in rows {
                    if row.game != db.game.slug() {
                        continue;
                    }
                    let item = row.item;
                    let sighting = norrlog_core::drops::DropSighting {
                        kills: kills.get(&row.npc.to_lowercase()).copied().unwrap_or(0),
                        npc: row.npc,
                        zones: row.zones,
                        looted: row.looted,
                        left: row.left,
                        quantity: row.quantity,
                        // The stored table never recorded which grades were
                        // seen, only the counts, so history cannot supply a
                        // breakdown. Empty says that; a fabricated all-grade-0
                        // row would claim every historical drop was ungraded.
                        grades: Vec::new(),
                        // Same reasoning, and the same shape of answer: the
                        // stored table holds one count and a set of zone
                        // names, so it cannot say how many came from where.
                        // Empty is "not recorded", which is true of every
                        // row written before drops carried a place.
                        places: Vec::new(),
                        first_seen: row.first_seen,
                        last_seen: row.last_seen,
                    };
                    match db
                        .items
                        .iter_mut()
                        .find(|e| e.item.eq_ignore_ascii_case(&item))
                    {
                        Some(e) => {
                            // The stored row already includes this log's own
                            // contribution, flushed earlier, so it replaces
                            // rather than adds to what the engine reported.
                            match e
                                .dropped_by
                                .iter_mut()
                                .find(|d| d.npc.eq_ignore_ascii_case(&sighting.npc))
                            {
                                Some(d) if d.looted + d.left >= sighting.looted + sighting.left => {
                                }
                                Some(d) => *d = sighting,
                                None => e.dropped_by.push(sighting),
                            }
                        }
                        None => db.items.push(crate::engine::ItemEntry {
                            item,
                            game: db.game,
                            dropped_by: vec![sighting],
                            ..Default::default()
                        }),
                    }
                }
            }
            // Merchants on file, same treatment as drops: the stored row
            // already contains this log's contribution, so it replaces rather
            // than adds to what the engine reported.
            if let Ok(rows) = st.all_vendors() {
                for (game, item, merchant, zone, unit_copper, bought, quoted, last_bought) in rows {
                    if game != db.game.slug() {
                        continue;
                    }
                    let vendor = norrlog_core::tradeskill::VendorPrice {
                        merchant,
                        zone: Some(zone).filter(|z| !z.is_empty()),
                        unit_copper,
                        bought,
                        quoted,
                        last_bought,
                    };
                    match db
                        .items
                        .iter_mut()
                        .find(|e| e.item.eq_ignore_ascii_case(&item))
                    {
                        Some(e) => match e
                            .sold_by
                            .iter_mut()
                            .find(|v| v.merchant.eq_ignore_ascii_case(&vendor.merchant))
                        {
                            Some(v) if v.bought >= vendor.bought => {}
                            Some(v) => *v = vendor,
                            None => e.sold_by.push(vendor),
                        },
                        None => db.items.push(crate::engine::ItemEntry {
                            item,
                            game: db.game,
                            merchant_copper: Some(vendor.unit_copper),
                            bought: vendor.bought,
                            sold_by: vec![vendor],
                            ..Default::default()
                        }),
                    }
                }
            }
            db.kills = kills.into_iter().collect();
        }
    }
    for e in &mut db.items {
        e.sold_by.sort_by_key(|v| std::cmp::Reverse(v.unit_copper));
    }
    for e in &mut db.items {
        e.dropped_by.sort_by_key(|d| std::cmp::Reverse(d.looted));
    }
    db.items.sort_by_key(|e| e.item.to_lowercase());
    db.kills.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Json(db)
}

/// Creature profiles: one per (zone, mode, difficulty, name).
///
/// Every log on file, not only the one being followed. The stored side
/// deliberately excludes the current log — those rows exist too, flushed on a
/// timer, and counting them as well as the engine's live view would double
/// every kill in the file open right now. So: history from every *other* log,
/// plus the engine for this one, which also keeps the figures current between
/// flushes rather than up to a flush interval stale.
async fn bestiary(State(s): State<AppState>) -> Json<norrlog_core::bestiary::BestiaryReport> {
    let (mut live, live_health, game, mut seen) = {
        let e = s.engine.locked("engine");
        (
            e.bestiary_report(),
            e.bestiary_health_samples(),
            e.game(),
            e.considers_seen(),
        )
    };

    let Some(store) = &s.store else {
        norrlog_core::bestiary::attach_considers(&mut live.npcs, &seen);
        return Json(live);
    };
    let Ok(st) = store.lock() else {
        norrlog_core::bestiary::attach_considers(&mut live.npcs, &seen);
        return Json(live);
    };
    let source = s.log_path.to_string_lossy().to_string();
    // Rows for other games are left out rather than pooled: the same creature
    // need not have the same health or hit as hard in both.
    let Ok((stored, stored_health)) = st.bestiary_excluding(game.slug(), &source) else {
        norrlog_core::bestiary::attach_considers(&mut live.npcs, &seen);
        return Json(live);
    };

    // The live log's considers are not on file until the next flush, and
    // once they are, this excludes them, so nothing is counted twice.
    if let Ok(stored_seen) = st.considers_excluding(game, &source) {
        for (k, (levels, rare)) in stored_seen {
            let e = seen.entry(k).or_default();
            for (level, times) in levels {
                *e.0.entry(level).or_default() += times;
            }
            e.1 |= rare;
        }
    }
    let health = [live_health, stored_health].concat();
    let mut npcs = norrlog_core::bestiary::merge(live.npcs.into_iter().chain(stored), &health);
    norrlog_core::bestiary::attach_considers(&mut npcs, &seen);
    Json(norrlog_core::bestiary::BestiaryReport { game, npcs })
}

/// What was seen dropping from what, with the kill counts behind it.
async fn drops(State(s): State<AppState>) -> Json<norrlog_core::drops::DropReport> {
    let engine = s.engine.locked("engine");
    Json(engine.drop_report())
}

#[derive(Debug, Deserialize)]
struct IncomingQuery {
    /// Restrict to one fight; omit for every fight.
    encounter: Option<u64>,
}

/// What has been hitting you: by mechanism, ability and attacker.
async fn incoming(
    State(s): State<AppState>,
    Query(q): Query<IncomingQuery>,
) -> Json<crate::engine::IncomingReport> {
    let engine = s.engine.locked("engine");
    Json(engine.incoming_report(q.encounter))
}

#[derive(Debug, Deserialize)]
struct MarkRequest {
    name: String,
    /// "aura", "permanent", or anything else to clear.
    mark: Option<String>,
}

async fn get_marks(State(s): State<AppState>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let marks: Vec<_> = engine
        .buff_marks()
        .into_iter()
        .map(|(n, m)| serde_json::json!({ "name": n, "mark": m }))
        .collect();
    Json(serde_json::json!({ "marks": marks }))
}

/// Send every client the engine as it is now, without waiting for the next
/// line: after a setting changes what it shows.
fn republish(s: &AppState) {
    let snap = { s.engine.locked("engine").snapshot(40) };
    *s.snapshot.writing("snapshot") = snap;
    let _ = s.updates.send(());
}

/// The answer to a settings change. It is in effect either way; a save
/// that failed (the disk, permissions) is reported, so the app can say it
/// will not survive a restart, and the file keeps what it last held.
fn saved_or_not(saved: anyhow::Result<()>) -> Response {
    match saved {
        Ok(()) => (StatusCode::OK, "ok").into_response(),
        Err(e) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Changed for now, but not saved: {e:#}"),
        ),
    }
}

/// Declare an effect an aura or permanent, or clear the declaration.
async fn set_mark(State(s): State<AppState>, Json(req): Json<MarkRequest>) -> Response {
    let mark = match req.mark.as_deref() {
        Some("aura") => Some(norrlog_core::spell::BuffMark::Aura),
        Some("permanent") => Some(norrlog_core::spell::BuffMark::Permanent),
        _ => None,
    };
    let saved = s.engine.locked("engine").set_buff_mark(&req.name, mark);
    republish(&s);
    saved_or_not(saved)
}

/// Every class module: what it watches, its preset alerts, whether it is on
/// and whether it is the one in use.
async fn get_class_modules(State(s): State<AppState>) -> Json<serde_json::Value> {
    Json(s.engine.locked("engine").class_modules())
}

#[derive(Debug, Deserialize)]
struct ClassModuleRequest {
    class: String,
    enabled: bool,
}

/// Switch a class's module on or off.
async fn set_class_module(
    State(s): State<AppState>,
    Json(req): Json<ClassModuleRequest>,
) -> Response {
    let saved = s
        .engine
        .locked("engine")
        .set_class_module(&req.class, req.enabled);
    if let Ok(false) = saved {
        return (StatusCode::NOT_FOUND, "no module for that class").into_response();
    }
    republish(&s);
    saved_or_not(saved.map(|_| ()))
}

async fn get_actor_marks(State(s): State<AppState>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let marks: Vec<_> = engine
        .actor_marks()
        .into_iter()
        .map(|(n, m)| {
            serde_json::json!({ "name": n, "role": m.role, "owner": m.owner, "merc_type": m.merc_type })
        })
        .collect();
    Json(serde_json::json!({ "marks": marks }))
}

#[derive(Debug, Deserialize)]
struct ActorMarkRequest {
    name: String,
    /// "player", "mercenary" or "pet"; absent or anything else clears it.
    role: Option<String>,
    /// Whose mercenary or pet.
    owner: Option<String>,
    /// A mercenary's job: "healer", "tank", "melee" or "caster".
    #[serde(default)]
    merc_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ActorClassRequest {
    name: String,
    /// "Rogue", "Shadow Knight", "ROG"; absent or unknown clears it.
    class: Option<String>,
}

/// Say what class a name on the meter is, or take it back.
async fn set_actor_class(
    State(s): State<AppState>,
    Json(req): Json<ActorClassRequest>,
) -> Response {
    let class = req
        .class
        .as_deref()
        .and_then(norrlog_core::class::parse_class_name);
    let saved = s.engine.locked("engine").set_actor_class(&req.name, class);
    republish(&s);
    saved_or_not(saved)
}

/// Say what a name on the meter is, and whose, or take the mark back.
async fn set_actor_mark(State(s): State<AppState>, Json(req): Json<ActorMarkRequest>) -> Response {
    let mark = req
        .role
        .as_deref()
        .and_then(norrlog_core::roster::Role::parse)
        .map(|role| crate::engine::ActorMark {
            role,
            owner: match role {
                norrlog_core::roster::Role::Player => None,
                _ => req.owner.clone().filter(|o| !o.trim().is_empty()),
            },
            merc_type: match role {
                norrlog_core::roster::Role::Mercenary => req
                    .merc_type
                    .as_deref()
                    .map(str::to_lowercase)
                    .filter(|t| norrlog_api::MERC_TYPES.iter().any(|(v, ..)| v == t)),
                _ => None,
            },
        });
    let saved = s.engine.locked("engine").set_actor_mark(&req.name, mark);
    republish(&s);
    saved_or_not(saved)
}

/// How many item lookups may be in flight at once.
///
/// The site is a small program on somebody's server, and a page listing two
/// hundred items would otherwise open two hundred connections to it at once.
/// Eight keeps a cold fetch of the whole Plane of Sky item set to a few
/// seconds without behaving like a load test.
const BRIEF_CONCURRENCY: usize = 8;

/// The most names one request may ask about, so a caller cannot turn a single
/// URL into an unbounded fan-out. The renderer chunks past this.
const BRIEF_MAX: usize = 150;

#[derive(Debug, Deserialize)]
struct BriefQuery {
    /// Item names, `|`-separated. Not commas: item names contain those, and
    /// `|` appears in none of them.
    names: Option<String>,
}

/// Icons and site links for a batch of items, in one request.
///
/// # Why a batch
///
/// A list of quest requirements wants an icon per row, and eqdb answers about
/// one item at a time. Asking from the renderer would be one request per row
/// with the window's own connection limit in the way; asking here means the
/// lookups share this process's cache — already warm for anything hovered —
/// and run a few at a time against the site.
///
/// The reply is deliberately thin. Everything needed to draw a row and link it
/// is here, and nothing else: the full record is a hover away.
async fn item_brief(State(s): State<AppState>, Query(q): Query<BriefQuery>) -> Response {
    let names: Vec<String> = q
        .names
        .unwrap_or_default()
        .split('|')
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .take(BRIEF_MAX)
        .collect();

    let mut out = serde_json::Map::new();
    for chunk in names.chunks(BRIEF_CONCURRENCY) {
        let mut set = tokio::task::JoinSet::new();
        for name in chunk {
            let db = s.itemdb.clone();
            let name = name.clone();
            set.spawn(async move {
                // Graded drops are the same item; the site only knows the
                // ungraded name.
                let base = norrlog_core::drops::canonical_item(&name).to_string();
                let found = db.item(&base).await;
                (name, base, found)
            });
        }
        while let Some(Ok((name, base, found))) = set.join_next().await {
            let m = found
                .as_ref()
                .and_then(|v| v.get("matches"))
                .and_then(|v| v.as_array())
                .and_then(|a| a.first());
            out.insert(
                name,
                serde_json::json!({
                    "on_site": m.is_some(),
                    // The slug the site files it under, by that site's own
                    // rule: the card links to the page with it. Derived
                    // rather than read back: `/api/item` echoes the name it
                    // was asked for.
                    "slug": s.itemdb.slug_for(&base),
                    "icon": m.and_then(|m| m.get("icon")).filter(|i| !i.is_null()),
                }),
            );
        }
    }

    Json(serde_json::json!({
        "ok": true,
        "base": s.itemdb.base(),
        "count": out.len(),
        "items": out,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct DaemonLogQuery {
    #[serde(default)]
    since: u64,
}

/// `GET /api/daemon-log?since=N`: this daemon's own stderr, from line N.
async fn daemon_log(Query(q): Query<DaemonLogQuery>) -> Json<norrlog_api::DaemonLog> {
    Json(crate::logring::since(q.since))
}

/// `GET /api/logs/status` — every log in the folder and how much of it has been read.
///
/// One log is followed and the rest are swept on a timer, so "is this log
/// being read" no longer has a single answer, and the number that matters is
/// per log: how far behind the parser is on each. `behind` is the whole point
/// — a log nothing has ever opened reports its own size, which is the loudest
/// possible way to say so.
///
/// The watermarks come from the history database rather than from the running
/// engine, because that is what the sweep reads and writes; an engine's own
/// position would answer for the followed log and invent zeroes for the rest.
/// An unreadable database yields no marks, so every log reads as unparsed —
/// wrong in the direction that sends somebody to look, which is the right one.
async fn logs_status(State(state): State<AppState>) -> impl IntoResponse {
    let Some(dir) = crate::catchup::folder(state.logs_dir.as_deref(), &state.log_path) else {
        return Json(serde_json::json!({ "logs": [], "why": "no folder to look in" }));
    };
    let marks = match crate::history_path() {
        Some(db) => crate::catchup::watermarks_seen(&db),
        None => Default::default(),
    };
    let logs = crate::catchup::status(&dir, &state.log_path, &|p| {
        marks.get(p).copied().unwrap_or((0, 0))
    });
    Json(serde_json::json!({
        "dir": dir.to_string_lossy(),
        "every": crate::catchup::SWEEP_INTERVAL.as_secs(),
        "logs": logs,
    }))
}

// ---------------------------------------------------------------------------
// The bundle
// ---------------------------------------------------------------------------
//
// The bundle this daemon builds from its history. The eqldb collector
// fetches it from `/api/bundle`, previews it and sends it; see
// `crate::bundle` for what building it involves.

/// Where the contributor's name is kept.
///
/// The config directory, with the hand-made state, because that is what it is:
/// nothing derives it and nothing can regenerate it. Deliberately not taken
/// from the upload token — a name assigned from a credential is not an
/// attribution, and rows filed under the wrong one cannot be told apart
/// afterwards.
fn contributor_path() -> Option<std::path::PathBuf> {
    crate::paths::config_file("contributor")
}

pub fn contributor() -> String {
    contributor_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// The bundle as it stands right now.
///
/// Built for the panel and built again for the send, rather than built once
/// and held. A bundle is a statement about what this machine knows *at the
/// moment it was written*, and sending one a person looked at ten minutes ago
/// would send a document that no longer describes anything. The cost is one
/// pass over the record; the alternative is a cache whose staleness nobody
/// can see.
fn build_current(state: &AppState) -> Result<norrlog_core::bundle::Bundle, String> {
    let store = state
        .store
        .as_ref()
        .ok_or("no history database, so there is nothing to send")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // The registry is cloned out from under its lock rather than held across
    // the build: the sweep thread wants it back every minute.
    let ids = state
        .ids
        .as_ref()
        .map(|i| i.locked("item ids").registry().clone());
    let st = store.locked("bundle");
    crate::bundle::build(&st, ids.as_ref(), &contributor(), now).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Screenshots wanted
// ---------------------------------------------------------------------------
//
// eqdb publishes the items it still has no tooltip or icon for. It takes no
// filters and answers with the whole list, so it is fetched here — once, and
// cached — rather than by each panel that wants it. Going through the daemon
// also keeps the window's content-security policy closed to remote origins,
// the same reason item lookups come this way.
//
// Cross-referencing against loot happens here too, so the window and the
// overlay cannot disagree about whether an item is worth photographing.

// ---------------------------------------------------------------------------
// Alerts
// ---------------------------------------------------------------------------

/// The rule set, as the engine holds it.
///
/// Served from the engine rather than the database so a rule whose regular
/// expression failed to compile comes back carrying its error — the store only
/// knows what was written, not whether it works.
async fn alerts(State(s): State<AppState>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    Json(serde_json::json!({
        "rules": engine.alert_rules(),
        "persisted": s.store.is_some(),
    }))
}

/// Add or replace one rule.
async fn put_alert(
    State(s): State<AppState>,
    Json(rule): Json<norrlog_core::alert::AlertRule>,
) -> Response {
    if rule.id.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "an alert needs an id").into_response();
    }
    if rule.name.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "an alert needs a name").into_response();
    }
    {
        let mut engine = s.engine.locked("engine");
        engine.put_alert_rule(rule.clone());
    }
    if let Some(store) = &s.store {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Err(e) = store.locked("history").put_alert(&rule, now) {
            // The rule is live either way; say plainly that it will not
            // survive a restart rather than pretend it saved.
            return (StatusCode::OK, format!("active, but not saved: {e}")).into_response();
        }
    }
    // Hand back the stored rule so the client sees a pattern error straight
    // away rather than on the next load.
    let engine = s.engine.locked("engine");
    match engine.alert_rules().iter().find(|r| r.id == rule.id) {
        Some(r) => Json(r).into_response(),
        None => (StatusCode::OK, "ok").into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct XpBarRequest {
    /// What the bar shows now, in percent; `null` forgets the reading.
    percent: Option<f64>,
}

/// `POST /api/xp-bar`: what the experience bar shows now. The log prints
/// gains, never the bar, so its count falls short of a level it did not see
/// begin; this sets the figure the count goes on from, until the level
/// changes. Answers with the experience summary as it now stands.
async fn put_xp_bar(State(s): State<AppState>, Json(req): Json<XpBarRequest>) -> Response {
    if req.percent.is_some_and(|p| !(0.0..=100.0).contains(&p)) {
        return (
            StatusCode::BAD_REQUEST,
            "the bar is between 0 and 100 percent",
        )
            .into_response();
    }
    let (bar, snap) = {
        let mut engine = s.engine.locked("engine");
        let bar = engine.set_xp_bar(req.percent);
        (bar, engine.snapshot(crate::SNAPSHOT_RECENT))
    };
    let exp = serde_json::to_value(&snap.exp).unwrap_or_default();
    // Out at once rather than on the next log line, which in town could be
    // minutes away.
    *s.snapshot.writing("snapshot") = snap;
    let _ = s.updates.send(());
    if let Some(store) = &s.store {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Err(e) = store.locked("history").put_xp_bar(bar, now) {
            return (StatusCode::OK, format!("set, but not saved: {e}")).into_response();
        }
    }
    Json(exp).into_response()
}

#[derive(Debug, Deserialize)]
struct AlertIdRequest {
    id: String,
}

async fn delete_alert(State(s): State<AppState>, Json(req): Json<AlertIdRequest>) -> Response {
    {
        let mut engine = s.engine.locked("engine");
        engine.remove_alert_rule(&req.id);
    }
    if let Some(store) = &s.store {
        let _ = store.locked("history").delete_alert(&req.id);
    }
    (StatusCode::OK, "ok").into_response()
}

#[derive(Debug, Deserialize)]
struct SinceQuery {
    #[serde(default)]
    since: Option<u64>,
}

/// The last lines to arrive, for building a rule from something just seen.
///
/// `since` is the highest sequence the client already has, so polling costs
/// nothing when the log is quiet. Live lines only — see the engine.
async fn lines(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let lines = engine.lines_since(q.since.unwrap_or(0));
    Json(serde_json::json!({
        "lines": lines,
        "live": engine.is_live(),
    }))
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    q: String,
    /// `1`: `q` is a regular expression rather than text.
    #[serde(default)]
    regex: Option<String>,
    /// `1`: match case exactly.
    #[serde(default)]
    case: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    /// Only lines before this one (1-based): the next page back.
    #[serde(default)]
    before: Option<u64>,
    /// A log in the same folder, by file name; the followed one when absent.
    #[serde(default)]
    log: Option<String>,
}

/// Lines in a log that match, newest first. See [`crate::search`].
async fn search(State(s): State<AppState>, Query(q): Query<SearchQuery>) -> Response {
    let on = |v: &Option<String>| v.as_deref() == Some("1");
    if q.q.is_empty() {
        return (StatusCode::BAD_REQUEST, "nothing to search for").into_response();
    }
    let path = match q.log.as_deref().filter(|n| !n.is_empty()) {
        None => s.log_path.clone(),
        Some(name) => {
            let dir = s
                .logs_dir
                .clone()
                .or_else(|| s.log_path.parent().map(|p| p.to_path_buf()));
            match dir.and_then(|d| crate::search::resolve(&d, name)) {
                Some(p) => p,
                None => return (StatusCode::BAD_REQUEST, "not a log name").into_response(),
            }
        }
    };
    let re = match crate::search::pattern(&q.q, on(&q.regex), on(&q.case)) {
        Ok(re) => re,
        Err(e) => {
            return Json(norrlog_api::SearchReply {
                error: Some(e),
                ..Default::default()
            })
            .into_response();
        }
    };
    let limit = q.limit.unwrap_or(200);
    // A file read of up to a few hundred megabytes: off the async runtime.
    match tokio::task::spawn_blocking(move || crate::search::search(&path, &re, limit, q.before))
        .await
    {
        Ok(r) => Json(r).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct ScopeQuery {
    /// "session" (default) or "zone".
    #[serde(default)]
    scope: Option<String>,
}

/// Every fight of this session as one meter.
///
/// Served on request rather than carried on the snapshot: it merges every
/// encounter held in memory, and paying that on each publish would put it on
/// the path the overlay and the WebSocket share. The dashboard asks for it
/// only while the scope switch is on it.
async fn session(
    State(s): State<AppState>,
    Query(q): Query<ScopeQuery>,
) -> Json<serde_json::Value> {
    let zone_only = q.scope.as_deref() == Some("zone");
    let engine = s.engine.locked("engine");
    let (summary, fights, combat) = engine.session_summary(zone_only);
    Json(serde_json::json!({
        "summary": summary,
        "fights": fights,
        // The denominator behind every rate above, so the UI can state it
        // rather than let it be read as wall-clock time.
        "combat_seconds": combat,
        "session_start": engine.session_start(),
        "zone_only": zone_only,
    }))
}

/// Assigned tasks with step counts, and achievements earned.
async fn tasks(State(s): State<AppState>) -> Json<norrlog_core::task::TaskReport> {
    let engine = s.engine.locked("engine");
    Json(engine.task_report())
}

/// Seed a task's objectives. The client never reports them, so this is the
/// only way they can ever be known.
async fn define_task(
    State(s): State<AppState>,
    Json(def): Json<norrlog_core::task::TaskDef>,
) -> Response {
    let saved = s.engine.locked("engine").define_task(def);
    saved_or_not(saved)
}

#[derive(Debug, Deserialize)]
struct ExportQuery {
    /// "md" (default) or "csv".
    #[serde(default)]
    format: Option<String>,
    /// Restrict to one build, e.g. "WAR/DRU/BRD".
    #[serde(default)]
    build: Option<String>,
}

/// Raid statistics for writing a build guide.
///
/// Served from the durable store rather than the live engine, so it covers
/// every log file ever parsed rather than just the one being followed — which
/// is the whole point of writing a guide from it.
async fn export(State(s): State<AppState>, Query(q): Query<ExportQuery>) -> Response {
    let Some(store) = &s.store else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "history database unavailable",
        )
            .into_response();
    };
    let stats = {
        let st = store.locked("history");
        match st.raid_stats() {
            Ok(v) => v,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        }
    };
    let stats: Vec<_> = match &q.build {
        Some(b) if !b.is_empty() => stats.into_iter().filter(|r| &r.build == b).collect(),
        _ => stats,
    };

    let csv = q.format.as_deref() == Some("csv");
    let body = if csv {
        render_export_csv(&stats)
    } else {
        render_export_markdown(&stats)
    };
    let ctype = if csv { "text/csv" } else { "text/markdown" };
    let name = if csv { "raids.csv" } else { "raids.md" };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, format!("{ctype}; charset=utf-8")),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        body,
    )
        .into_response()
}

/// `1h02m03s`, or `—` when there is no timing to report.
fn hms(seconds: f64) -> String {
    if seconds <= 0.0 {
        return "—".to_string();
    }
    let s = seconds.round() as i64;
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}h{m:02}m{sec:02}s")
    } else {
        format!("{m}m{sec:02}s")
    }
}

fn render_export_markdown(stats: &[crate::store::RaidStat]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    out.push_str("# Raid history\n\n");
    if stats.is_empty() {
        out.push_str("No boss kills recorded yet.\n");
        return out;
    }

    // Grouped by build, because a guide is written about one loadout.
    let mut builds: Vec<&str> = stats.iter().map(|r| r.build.as_str()).collect();
    builds.sort_unstable();
    builds.dedup();

    for build in builds {
        let rows: Vec<_> = stats.iter().filter(|r| r.build == build).collect();
        let total: u32 = rows.iter().map(|r| r.kills).sum();
        let label = if build.is_empty() {
            "unknown build"
        } else {
            build
        };
        let _ = writeln!(out, "## {label}\n");
        let _ = writeln!(out, "{total} boss kills across {} entries.\n", rows.len());
        out.push_str("| Boss | Diff | Kills | Avg time | Best time | Avg DPS | Best DPS |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
        for r in rows {
            let _ = writeln!(
                out,
                "| {} | d{} | {} | {} | {} | {:.0} | {:.0} |",
                r.boss,
                r.difficulty,
                r.kills,
                hms(r.avg_seconds),
                hms(r.best_seconds as f64),
                r.avg_dps,
                r.best_dps,
            );
        }
        out.push('\n');
    }
    out.push_str(
        "_DPS is your own damage; charmed-pet damage is tracked separately. \
         Timing and DPS averages exclude kills whose fight could not be bounded._\n",
    );
    out
}

fn render_export_csv(stats: &[crate::store::RaidStat]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    out.push_str("build,boss,difficulty,kills,avg_seconds,best_seconds,avg_dps,best_dps,first_kill,last_kill\n");
    for r in stats {
        // Boss names contain no commas today, but quoting costs nothing and
        // stops a future one silently shifting every column.
        let _ = writeln!(
            out,
            "\"{}\",\"{}\",{},{},{:.0},{},{:.1},{:.1},{},{}",
            r.build,
            r.boss,
            r.difficulty,
            r.kills,
            r.avg_seconds,
            r.best_seconds,
            r.avg_dps,
            r.best_dps,
            r.first_kill,
            r.last_kill
        );
    }
    out
}

/// The log files available to follow.
///
/// Listed from the directory of the log currently being followed, so it works
/// whether the daemon was pointed at a file or a directory. Only `eqlog_*.txt`
/// counts: the client writes several other files into the same folder and none
/// of them are combat logs.
async fn logs(State(s): State<AppState>) -> Json<serde_json::Value> {
    let dir = s
        .logs_dir
        .clone()
        .or_else(|| s.log_path.parent().map(|p| p.to_path_buf()));
    let mut out: Vec<serde_json::Value> = Vec::new();
    if let Some(dir) = &dir {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let path = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                if !(name.starts_with("eqlog_") && name.ends_with(".txt")) {
                    continue;
                }
                let md = e.metadata().ok();
                let modified = md
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                // The client names the file after the character and server,
                // which is the only place the daemon learns either from.
                let ident = norrlog_core::Parser::identity_from_filename(&name);
                out.push(serde_json::json!({
                    "path": path.to_string_lossy(),
                    "name": name,
                    "character": ident.as_ref().map(|(c, _)| c.clone()),
                    "server": ident.as_ref().map(|(_, sv)| sv.clone()),
                    "bytes": md.as_ref().map(|m| m.len()).unwrap_or(0),
                    "modified": modified,
                    "current": path == s.log_path,
                }));
            }
        }
    }
    // Most recently written first: the one you just played is the one you
    // most likely want.
    out.sort_by(|a, b| b["modified"].as_i64().cmp(&a["modified"].as_i64()));
    // Who the history already holds records for, so switching logs shows what
    // is kept separately rather than implying one merged pile.
    let (mut known, mut following) = (Vec::new(), serde_json::Value::Null);
    if let Some(store) = &s.store {
        if let Ok(store) = store.lock() {
            let (c, sv) = store.identity();
            following = serde_json::json!({"character": c, "server": sv});
            if let Ok(rows) = store.characters() {
                known = rows
                    .into_iter()
                    .map(|(c, sv, n)| {
                        serde_json::json!({
                            "character": c, "server": sv, "kills": n,
                        })
                    })
                    .collect();
            }
        }
    }
    Json(serde_json::json!({
        "dir": dir.map(|d| d.to_string_lossy().to_string()),
        "current": s.log_path.to_string_lossy(),
        "following": following,
        "characters": known,
        "logs": out,
    }))
}

/// Durable history: everything kept across log files.
///
/// Distinct from `/api/lockouts`, which only ever sees the
/// log currently being followed. This is the one that survives a rotation.
async fn history(State(s): State<AppState>) -> Json<serde_json::Value> {
    let Some(store) = &s.store else {
        return Json(serde_json::json!({
            "available": false,
            "reason": "history database could not be opened",
        }));
    };
    let st = store.locked("history");
    let kills = st.kills().unwrap_or_default();
    let levels = st.levels().unwrap_or_default();
    let sources = st.sources().unwrap_or_default();
    let (nk, ne, nl) = st.counts().unwrap_or((0, 0, 0));
    Json(serde_json::json!({
        "available": true,
        "kills": kills,
        "levels": levels,
        "sources": sources.iter().map(|(p, seen, bytes)| serde_json::json!({
            "path": p, "last_seen": seen, "bytes": bytes,
        })).collect::<Vec<_>>(),
        "counts": { "kills": nk, "encounters": ne, "levels": nl },
    }))
}

/// Every raid boss kill on file, for the site's leaderboard.
///
/// # Why this is served and not exported to a file
///
/// Because the daemon owns `history.db` and is holding it open in WAL mode.
/// Reading it from another process while this one is appending is the kind of
/// thing that works until it does not, and the failure is a short read rather
/// than an error. Asking the owner is free.
///
/// # Why it is unscoped
///
/// Every other reader here wants the character being followed. This one wants
/// all of them: the leaderboard compares builds, and on this machine four of
/// the nine builds on file belong to a character nobody is playing. Scoping it
/// to the current one would silently publish a leaderboard missing half its
/// history, which is worse than one that is plainly incomplete.
///
/// The boss names are the parser's own. Reconciling them with the bestiary's
/// spelling — `Innoruuk` against `Innoruuk, the Prince of Hate` — happens at
/// the other end, in `eqldb-ingest`, where the bestiary is. A daemon that knew
/// the site's spellings would be a daemon that has to be redeployed when the
/// site renames a creature.
///
///     curl -s localhost:PORT/api/raid-kills > kills.json
///     eqldb-ingest --raid-kills kills.json
async fn raid_kills(State(s): State<AppState>) -> Response {
    let Some(store) = &s.store else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "history database unavailable, so there is nothing durable to export",
        )
            .into_response();
    };
    let st = store.locked("history");
    // The same rule a bundle obeys: nothing from the test server or a scratch
    // log reaches the site. See `Store::played_only`.
    let _played = match st.played_only() {
        Ok(g) => g,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let kills = match st.exported_kills() {
        Ok(v) => v,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let scopes = match st.kill_scopes() {
        Ok(v) => v,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    // How many kills could not be placed in a fight. Reported rather than left
    // to be counted at the far end, because this is the side that knows why:
    // the encounter was pruned, or the kill predates the encounter table.
    let orphans = kills.iter().filter(|k| k.enc_start == 0).count();
    Json(serde_json::json!({
        "covers": scopes.iter().map(|(c, sv)| serde_json::json!({
            "character": c, "server": sv,
        })).collect::<Vec<_>>(),
        "kills": kills,
        "orphans": orphans,
    }))
    .into_response()
}

/// What forage has yielded, per zone.
///
/// The log's own stem is the source tag, the same one every other record
/// report carries.
async fn forage(State(s): State<AppState>) -> Json<crate::record::ForageReport> {
    // The history, not the live engine: a forage record is the whole of what
    // has ever been seen, and the engine holds only the log it is following.
    // The engine is the fallback for a daemon started without a store.
    let game = s.engine.locked("engine").game();
    if let Some(store) = &s.store {
        let st = store.locked("history");
        if let Ok(r) = st.record_reports(game) {
            return Json(r.forage);
        }
    }
    let engine = s.engine.locked("engine");
    Json(engine.record().forage("live"))
}

/// Private conversations, threaded by correspondent.
async fn tells(State(s): State<AppState>) -> Json<norrlog_core::tells::TellReport> {
    let engine = s.engine.locked("engine");
    Json(engine.tell_report())
}

/// Charm state and recent charm failures, for the resist overlay.
async fn charm(State(s): State<AppState>) -> Json<crate::engine::CharmReport> {
    let engine = s.engine.locked("engine");
    Json(engine.charm_report())
}

/// The AA catalogue read from `/alt list`.
async fn aa(State(s): State<AppState>) -> Json<norrlog_core::aa::AaReport> {
    let engine = s.engine.locked("engine");
    Json(engine.aa_report())
}

/// Item reference data: name, stats, icon and a link back to the wiki.
///
/// Served as one map rather than folded into the Sky payload, so rewards and
/// quest items share a single lookup and the quest response stays about
/// progress.
/// One item, for a tooltip.
///
/// Answers from eqdb when it can (the bundled data behind it is empty now;
/// see [`WIKI_ITEMS`]), and says which in `source` — a tooltip drawn from a file inside this binary and
/// one drawn from the live site are not the same claim, and the panel should
/// be able to say so.
///
/// Always 200. A name nothing knows about is a normal outcome, not an error:
/// the client writes plenty of item names no reference has ever heard of.
async fn item_lookup(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let raw = q.get("name").cloned().unwrap_or_default();
    // Graded drops are the same item; the tracker already folds them and the
    // site only knows the ungraded name.
    let name = norrlog_core::drops::canonical_item(&raw).to_string();

    let live = s.itemdb.item(&name).await;
    // The bundled entry rides along even on a hit. The two sources do not
    // cover the same ground: eqdb knows where an item drops and what it is
    // used in, while the shipped data has an icon for items eqdb has none for
    // yet. Handing both over lets the tooltip prefer the live answer field by
    // field without this endpoint deciding which fields matter.
    let bundled: Option<serde_json::Value> = serde_json::from_str::<serde_json::Value>(WIKI_ITEMS)
        .ok()
        .and_then(|m| m.get(name.to_lowercase()).cloned());
    let source = match (&live, &bundled) {
        (Some(_), _) => "eqdb",
        (None, Some(_)) => "bundled",
        (None, None) => "unknown",
    };
    Json(serde_json::json!({
        "name": name,
        "source": source,
        "base": s.itemdb.base(),
        "eqdb": live,
        "wiki": bundled,
    }))
    .into_response()
}

/// One spell, for a tooltip.
///
/// The name is resolved against the local spell file first so the site can be
/// asked by id: ranks share a display name, and "Puma Maw II" and "Puma Maw
/// III" are one word to a text search but different spells to a player reading
/// a tooltip. Only when the file cannot place the name does this fall back to
/// asking by name.
///
/// The local file answers on its own too — which classes can cast it and at
/// what level — so a tooltip still has something to show when the site is
/// unreachable.
async fn spell_lookup(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let name = q.get("name").cloned().unwrap_or_default();
    if name.trim().is_empty() {
        return Json(serde_json::json!({ "name": name, "source": "unknown" })).into_response();
    }

    // What this binary knows by itself, from spells_us.txt.
    let (id, local) = {
        let engine = s.engine.locked("engine");
        let db = engine.spell_db();
        let base = norrlog_core::spell::base_spell_name(&name);
        let mut ids = db.candidates_for_name(&name).to_vec();
        if ids.is_empty() {
            ids = db.candidates_for_name(base).to_vec();
        }
        let first = ids.first().copied();
        let local = first.and_then(|i| db.get(i)).map(|sp| {
            serde_json::json!({
                "id": sp.id,
                "name": sp.name,
                "is_charm": sp.is_charm,
                "classes": db.class_levels_for_name(&sp.name),
            })
        });
        (first, local)
    };

    let live = s.itemdb.spell(id, &name).await;
    let source = match (&live, &local) {
        (Some(_), _) => "eqdb",
        (None, Some(_)) => "local",
        (None, None) => "unknown",
    };
    Json(serde_json::json!({
        "name": name,
        "source": source,
        "base": s.itemdb.base(),
        "eqdb": live,
        "local": local,
    }))
    .into_response()
}

/// An item icon sheet, fetched from the companion site and passed through.
///
/// Exists so the window's content-security policy names this daemon and
/// nothing else. The site is moving from localhost to a public domain, and a
/// policy that lists origins would need editing — and a rebuild — every time
/// that changed.
async fn item_icon(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let path = q.get("path").cloned().unwrap_or_default();
    match s.itemdb.icon(&path).await {
        Some((content_type, bytes)) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                // The sheets are static and the daemon caches them anyway;
                // this stops the window re-asking as panels redraw.
                (header::CACHE_CONTROL, "public, max-age=3600".to_string()),
            ],
            bytes,
        )
            .into_response(),
        // A missing icon is not an error worth a red line in the console: the
        // card simply renders without one.
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn wiki() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        WIKI_ITEMS,
    )
        .into_response()
}

/// Plane of Sky quest progress.
/// The zone eqdb files the Plane of Sky under.
const SKY_ZONE_SLUG: &str = "the_plane_of_sky";

#[derive(Debug, Deserialize)]
struct SkyQuery {
    /// `refresh=1` re-asks the site for the zone record.
    #[serde(default)]
    refresh: Option<String>,
}

async fn sky(State(s): State<AppState>, Query(q): Query<SkyQuery>) -> Response {
    let mut report = { s.engine.locked("engine").sky_report() };
    // History spans every log ever parsed; the tracker only knows this one.
    if let Some(store) = &s.store {
        if let Ok(stored) = store.locked("history").sky_turnin_counts() {
            Engine::apply_stored_turn_ins(&mut report, &stored);
        }
    }
    let force = matches!(q.refresh.as_deref(), Some("1") | Some("true"));
    let site = sky_site_overlay(&s, &report, force).await;

    // Merged rather than nested under a new type: the report is what the page
    // has always read, and the site's account of the same quests rides
    // alongside it as a second opinion rather than replacing anything.
    let mut body = serde_json::to_value(&report).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(o) = body.as_object_mut() {
        o.insert("site".into(), site);
    }
    Json(body).into_response()
}

/// What eqdb says about the Plane of Sky, keyed to line up with our own table.
///
/// # Why an overlay and not a replacement
///
/// The quest table in `skyquest.rs` is hand-transcribed, and the site is
/// assembled from parsed logs. Neither is authoritative over the other, and
/// right now they agree exactly on every quest both know — so the interesting
/// output is not a merged record but the *difference*: which quests the site
/// has yet to hear about, which it marks as still a draft, and any field where
/// the two have drifted apart. The first of those is a list of things worth
/// contributing; the last is the alarm that would fire if either side went
/// wrong.
///
/// Replacing the table outright was considered and rejected: the site has 84
/// of our 95 quests, so taking its list wholesale would silently drop eleven.
async fn sky_site_overlay(
    s: &AppState,
    report: &norrlog_core::skyquest::SkyReport,
    force: bool,
) -> serde_json::Value {
    if s.itemdb.off() {
        return serde_json::json!({
            "ok": false,
            "off": true,
            "base": "",
            "error": "eqldb lookups are switched off",
        });
    }
    let Some((zone, age)) = s.itemdb.zone(SKY_ZONE_SLUG, force).await else {
        return serde_json::json!({
            "ok": false,
            "base": s.itemdb.base(),
            "error": "the item site could not be reached, and its Sky record has never been fetched",
        });
    };

    let empty = Vec::new();
    let site_quests = zone
        .get("quests")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    let by_name: HashMap<String, &serde_json::Value> = site_quests
        .iter()
        .filter_map(|q| {
            let n = q.get("name").and_then(|v| v.as_str())?;
            Some((n.trim().to_lowercase(), q))
        })
        .collect();

    let mut quests = serde_json::Map::new();
    let mut missing: Vec<&str> = Vec::new();
    for q in &report.quests {
        let Some(sq) = by_name.get(&q.name.trim().to_lowercase()) else {
            missing.push(&q.name);
            continue;
        };
        let start = sq.get("start").and_then(|v| v.as_str()).unwrap_or("");
        let site_items: Vec<(String, Option<String>)> = sq
            .get("items")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|i| i.as_str())
                    .map(split_site_item)
                    .collect()
            })
            .unwrap_or_default();

        quests.insert(
            q.name.clone(),
            serde_json::json!({
                "verified": sq.get("verified").and_then(|v| v.as_bool()).unwrap_or(false),
                "draft": sq.get("draft").and_then(|v| v.as_bool()).unwrap_or(false),
                "start": start,
                "notes": sq.get("notes").and_then(|v| v.as_str()).unwrap_or(""),
                "updated": sq.get("updated"),
                "contributors": sq.get("contributors"),
                "dialogue": sq.get("dialogue"),
                "items": site_items.iter().map(|(n, src)| serde_json::json!({
                    "name": n, "source": src
                })).collect::<Vec<_>>(),
                "reward": sq.get("reward"),
                "giver": sq.get("giver"),
                "disagrees": sky_disagreements(q, sq, start, &site_items),
            }),
        );
    }

    // What drops here, as the site has actually observed it — but only for the
    // items some quest asks for. The zone record lists everything that has
    // ever dropped in Sky, and a panel about quest requirements has no use for
    // the other hundred-odd.
    let wanted_items: std::collections::HashSet<String> = report
        .quests
        .iter()
        .flat_map(|q| q.items.iter())
        .map(|i| crate::itemdb::match_key(&i.name))
        .collect();
    let mut drops = serde_json::Map::new();
    for d in zone
        .get("drops")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty)
    {
        let Some(item) = d.get("item").and_then(|v| v.as_str()) else {
            continue;
        };
        if !wanted_items.contains(&crate::itemdb::match_key(item)) {
            continue;
        }
        let sources: Vec<serde_json::Value> = d
            .get("sources")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|src| {
                        let npc = src.get("npc").and_then(|v| v.as_str())?;
                        Some(serde_json::json!({
                            "npc": npc,
                            "looted": src.get("looted"),
                            // Named bosses map to an island; trash does not,
                            // and is left unplaced rather than guessed at.
                            "island": island_of_npc(npc),
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        drops.insert(
            item.to_string(),
            serde_json::json!({ "looted": d.get("looted"), "sources": sources }),
        );
    }

    serde_json::json!({
        "ok": true,
        "base": s.itemdb.base(),
        "age_seconds": age,
        "zone": zone.get("name"),
        "count": site_quests.len(),
        "matched": quests.len(),
        // Ours that the site has never heard of — the contribution list.
        "missing": missing,
        "quests": quests,
        "drops": drops,
    })
}

/// Split the site's `"Azure Ring (3-Gorga)"` into name and source note.
///
/// The site writes a requirement as one string with the note in brackets;
/// our table keeps the two apart. Only a trailing bracket counts, so an item
/// whose name contains brackets survives intact.
fn split_site_item(s: &str) -> (String, Option<String>) {
    let t = s.trim();
    let Some(body) = t.strip_suffix(')') else {
        return (t.to_string(), None);
    };
    // The matching `(` for that final `)`, not merely the last one in the
    // string: `rfind` picks the wrong bracket the moment a name contains one.
    let Some(open) = body.rfind('(') else {
        return (t.to_string(), None);
    };
    let note = &body[open + 1..];
    let name = body[..open].trim_end();
    // A note is a short aside — an island code, or the word "rune". Anything
    // with a bracket of its own is part of the name, not a note about it.
    if name.is_empty() || note.contains('(') || note.contains(')') {
        return (t.to_string(), None);
    }
    (name.to_string(), Some(note.to_string()))
}

/// The word said to a giver, out of the site's `start` sentence.
///
/// The site writes it as prose — `Hail Torgon Blademaster, then say "skill".`
/// — and the quoted word is the part our table stores as `phrase`.
fn site_phrase(start: &str) -> Option<&str> {
    let rest = start.split_once("say \"")?.1;
    rest.split_once('"').map(|(w, _)| w)
}

/// Where our table and the site's record differ, in words.
///
/// Empty today — the two agree on every quest both know — which is exactly why
/// it is worth computing. A transcription that drifts, or a site entry written
/// from a different server's requirements, shows up here rather than silently
/// contradicting whichever source a given panel happened to read.
fn sky_disagreements(
    ours: &norrlog_core::skyquest::SkyQuestProgress,
    theirs: &serde_json::Value,
    start: &str,
    site_items: &[(String, Option<String>)],
) -> Vec<String> {
    let mut out = Vec::new();
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());

    if let Some(g) = theirs.get("giver").and_then(|v| v.as_str()) {
        if !same(g, &ours.giver) {
            out.push(format!("giver: ours \"{}\", site \"{g}\"", ours.giver));
        }
    }
    if let Some(r) = theirs.get("reward").and_then(|v| v.as_str()) {
        if !same(r, &ours.reward) {
            out.push(format!("reward: ours \"{}\", site \"{r}\"", ours.reward));
        }
    }
    if let Some(p) = site_phrase(start) {
        if !same(p, &ours.phrase) {
            out.push(format!("phrase: ours \"{}\", site \"{p}\"", ours.phrase));
        }
    }
    // Compared as sets: the site lists the rune among the items and so do we,
    // but neither promises an order.
    let norm = |v: &str| crate::itemdb::match_key(v);
    let ours_items: std::collections::BTreeSet<String> =
        ours.items.iter().map(|i| norm(&i.name)).collect();
    let their_items: std::collections::BTreeSet<String> =
        site_items.iter().map(|(n, _)| norm(n)).collect();
    if !their_items.is_empty() && ours_items != their_items {
        let only_ours: Vec<&str> = ours_items
            .difference(&their_items)
            .map(String::as_str)
            .collect();
        let only_theirs: Vec<&str> = their_items
            .difference(&ours_items)
            .map(String::as_str)
            .collect();
        out.push(format!(
            "items: only ours [{}], only site [{}]",
            only_ours.join(", "),
            only_theirs.join(", ")
        ));
    }
    out
}

/// The island a named belongs to, or `None` for trash and anything unplaced.
fn island_of_npc(npc: &str) -> Option<&'static str> {
    norrlog_core::skyquest::SKY_ISLANDS
        .iter()
        .find(|(_, _, bosses)| bosses.iter().any(|b| b.eq_ignore_ascii_case(npc.trim())))
        .map(|(code, _, _)| *code)
}

#[derive(Deserialize)]
struct QuestlineQuery {
    #[serde(default)]
    id: Option<String>,
}

/// `GET /api/questlines?id=`: a quest line, by default the first, ticked off
/// from the log, the hand ticks and the followed character's inventory dumps.
async fn questlines(State(s): State<AppState>, Query(q): Query<QuestlineQuery>) -> Response {
    use norrlog_core::questline;
    let all = questline::shipped();
    let game = s.engine.locked("engine").game();
    let mine = questline::shipped_for(game);
    let Some(line) = q.id.as_deref().map_or(mine.first().copied(), |id| {
        mine.iter().copied().find(|l| l.id == id)
    }) else {
        return api_error(StatusCode::NOT_FOUND, "no such quest line in this game");
    };
    let (evidence, extra) = questline_inputs(&s);
    let report = questline::evaluate(line, all, &evidence, &extra);
    Json(norrlog_api::QuestlineReply {
        questlines: mine
            .iter()
            .map(|l| (l.id.clone(), l.name.clone()))
            .collect(),
        report,
    })
    .into_response()
}

#[derive(Deserialize)]
struct HereQuery {
    #[serde(default)]
    zone: Option<String>,
}

async fn questlines_here(State(s): State<AppState>, Query(q): Query<HereQuery>) -> Response {
    use norrlog_core::questline;
    let (here, game) = {
        let e = s.engine.locked("engine");
        (e.zone_place(), e.game())
    };
    let zone = q.zone.filter(|z| !z.trim().is_empty()).or(here);
    let (evidence, extra) = questline_inputs(&s);
    let items = zone
        .as_deref()
        .map(|z| questline::needs_in(questline::shipped(), game, &evidence, &extra, z))
        .unwrap_or_default();
    Json(norrlog_api::QuestlineHere { zone, items }).into_response()
}

/// The log's evidence, the hand ticks, and what the newest dumps hold.
fn questline_inputs(
    s: &AppState,
) -> (
    norrlog_core::questline::Evidence,
    norrlog_core::questline::Extra,
) {
    let (evidence, ticked, newest) = {
        let e = s.engine.locked("engine");
        (
            e.questline_evidence(),
            e.questline_ticks(),
            e.last_timestamp(),
        )
    };
    let mut extra = norrlog_core::questline::Extra {
        ticked,
        ..Default::default()
    };
    let mut evidence = evidence;
    if let Some(ids) = &s.ids {
        extra.recipes = recipe_counts(s, ids);
        if let Some(text) = achievements_dump(s, ids) {
            for a in norrlog_core::questline::completed_in_dump(&text) {
                evidence.on_achievement(a);
            }
            extra.achievements_read = true;
        }
        let (_, read, seen) = my_dumps(s, ids);
        if !read.is_empty() {
            extra.held = Some(bag_counts(&read));
            extra.bags_age_seconds = seen.first().and_then(|b| b.age_seconds);
            // When the dump was written, in the log's clock: the client
            // writes local time with no zone on it, so a file's time is out
            // by the zone. The log file's own time is when its newest line
            // was written, which measures the zone to the quarter hour.
            let unix = |t: std::time::SystemTime| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs() as i64)
            };
            let zone = std::fs::metadata(&s.log_path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(unix)
                .filter(|_| newest > 0)
                .map_or(0, |written| log_zone_offset(newest, written));
            extra.held_at = extra.bags_age_seconds.and_then(|age| {
                let now = unix(std::time::SystemTime::now())?;
                Some(now - age as i64 + zone)
            });
        }
    }
    (evidence, extra)
}

/// Recipes known per tradeskill, from the `<Name>_<server>-<Skill>-Recipes.txt`
/// files `/outputfile recipes` writes beside the inventory dump: an ID and a
/// name a line.
fn recipe_counts(
    s: &AppState,
    ids: &Arc<Mutex<crate::dumps::Ids>>,
) -> std::collections::BTreeMap<String, u32> {
    let mut out = std::collections::BTreeMap::new();
    for (dir, prefix) in my_dump_prefixes(s, ids) {
        let Ok(dir) = std::fs::read_dir(dir) else {
            continue;
        };
        for f in dir.flatten() {
            let file = f.file_name().to_string_lossy().into_owned();
            if let Some(skill) = recipe_file_skill(&file, &prefix) {
                let known = std::fs::read_to_string(f.path())
                    .map(|t| t.lines().filter(|l| l.contains('\t')).count() as u32)
                    .unwrap_or(0);
                out.insert(skill.to_string(), known);
            }
        }
    }
    out
}

/// This character's `<Name>_<server>-Achievements.txt`, from beside its
/// inventory dump.
fn achievements_dump(s: &AppState, ids: &Arc<Mutex<crate::dumps::Ids>>) -> Option<String> {
    achievements_dump_file(s, ids).and_then(|p| std::fs::read_to_string(p).ok())
}

fn achievements_dump_file(
    s: &AppState,
    ids: &Arc<Mutex<crate::dumps::Ids>>,
) -> Option<std::path::PathBuf> {
    my_dump_prefixes(s, ids)
        .into_iter()
        .map(|(dir, prefix)| dir.join(format!("{prefix}-Achievements.txt")))
        .find(|p| p.is_file())
}

/// Every achievement in this character's dump, and the named kills since.
async fn achievements(State(s): State<AppState>) -> Json<norrlog_api::AchievementsReply> {
    let Some(file) = s
        .ids
        .as_ref()
        .and_then(|ids| achievements_dump_file(&s, ids))
    else {
        return Json(Default::default());
    };
    let Ok(text) = std::fs::read_to_string(&file) else {
        return Json(Default::default());
    };
    let unix = |t: std::time::SystemTime| {
        t.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs() as i64)
    };
    let written = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(unix);
    let now = unix(std::time::SystemTime::now()).unwrap_or(0);
    let mut categories = norrlog_core::achievements::parse(&text);
    // The dump's time in the log's clock, as for the inventory dump: see
    // `questline_inputs`.
    let killed: std::collections::HashSet<String> = {
        let e = s.engine.locked("engine");
        let newest = e.last_timestamp();
        let zone = std::fs::metadata(&s.log_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(unix)
            .filter(|_| newest > 0)
            .map_or(0, |w| log_zone_offset(newest, w));
        match written {
            Some(w) => e.killed_since(w + zone),
            None => Default::default(),
        }
    };
    let killed_since = norrlog_core::achievements::mark_kills(&mut categories, &killed);
    Json(norrlog_api::AchievementsReply {
        read: true,
        age_seconds: written.map(|w| (now - w).max(0) as u64),
        killed_since,
        categories,
    })
}

/// Where this character's inventory dumps are, and the `<Name>_<server>`
/// their sibling dumps (recipes, achievements) are named with.
fn my_dump_prefixes(
    s: &AppState,
    ids: &Arc<Mutex<crate::dumps::Ids>>,
) -> Vec<(std::path::PathBuf, String)> {
    let dumps: Vec<std::path::PathBuf> = ids
        .locked("item ids")
        .sources()
        .into_iter()
        .filter(|(_, kind)| *kind == norrlog_core::itemids::Source::Inventory)
        .map(|(p, _)| p)
        .collect();
    let me: Option<(String, String)> = s.store.as_ref().and_then(|st| {
        let st = st.lock().ok()?;
        let (c, sv) = st.identity();
        (!c.is_empty() && !sv.is_empty()).then(|| (c.to_string(), sv.to_string()))
    });
    dumps
        .into_iter()
        .filter_map(|dump| {
            let name = dump.file_name()?.to_string_lossy().into_owned();
            if !mine(&name, me.as_ref()) {
                return None;
            }
            let prefix = name.strip_suffix("-Inventory.txt")?.to_string();
            Some((dump.parent()?.to_path_buf(), prefix))
        })
        .collect()
}

/// The skill a recipe dump is for, if `file` is one of `prefix`'s.
fn recipe_file_skill<'a>(file: &'a str, prefix: &str) -> Option<&'a str> {
    file.strip_prefix(prefix)?
        .strip_prefix('-')?
        .strip_suffix("-Recipes.txt")
        .filter(|s| !s.is_empty())
}

/// The log's clock less the machine's, to the nearest quarter hour (every
/// time zone is a whole quarter hour off UTC), from the newest line's time
/// and when the file was last written.
fn log_zone_offset(newest_line: i64, file_written: i64) -> i64 {
    const Q: i64 = 15 * 60;
    (newest_line - file_written + Q / 2).div_euclid(Q) * Q
}

/// How many of each item the dumps hold, bank included, by
/// [`norrlog_core::questline::item_key`].
fn bag_counts(dumps: &[(String, String)]) -> std::collections::HashMap<String, u64> {
    let mut out = std::collections::HashMap::new();
    for (_, text) in dumps {
        let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
        let header: Vec<&str> = lines
            .next()
            .map(|h| h.split('\t').map(str::trim).collect())
            .unwrap_or_default();
        let col = |want: &str| header.iter().position(|h| h.eq_ignore_ascii_case(want));
        let (Some(name_at), Some(count_at)) = (col("Name"), col("Count")) else {
            continue;
        };
        for line in lines {
            let cells: Vec<&str> = line.split('\t').collect();
            let Some(name) = cells.get(name_at) else {
                continue;
            };
            // The Equipment section writes Name and ID and no Count: one
            // each. It holds the maxed tradeskill trophies, among others.
            let n: u64 = match cells.get(count_at) {
                Some(c) => c.trim().parse().unwrap_or(0),
                None => 1,
            };
            let name = name.trim();
            if n == 0 || name.is_empty() || name.eq_ignore_ascii_case("empty") {
                continue;
            }
            *out.entry(norrlog_core::questline::item_key(name))
                .or_default() += n;
        }
    }
    out
}

async fn questline_tick(
    State(s): State<AppState>,
    Json(t): Json<norrlog_api::QuestlineTick>,
) -> Response {
    match s.engine.locked("engine").set_questline_tick(&t.line, t.on) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => api_error(StatusCode::SERVICE_UNAVAILABLE, e.to_string()),
    }
}

/// Add or replace one Sky quest, for classes not in the built-in table.
async fn define_sky_quest(
    State(s): State<AppState>,
    Json(def): Json<norrlog_core::skyquest::SkyQuestDef>,
) -> Response {
    let saved = s.engine.locked("engine").define_sky_quest(def);
    saved_or_not(saved)
}

#[derive(Debug, Deserialize)]
struct ClassQuery {
    /// Return every class with evidence, not just the chosen trio. The trio is
    /// a judgement call; seeing what it rejected is how you check it.
    #[serde(default)]
    all: bool,
}

async fn classes(
    State(s): State<AppState>,
    Query(q): Query<ClassQuery>,
) -> Json<serde_json::Value> {
    if q.all {
        let engine = s.engine.locked("engine");
        return Json(serde_json::json!({ "ranked": engine.class_ranking() }));
    }
    let snap = s.snapshot.reading("snapshot");
    Json(serde_json::json!({ "current": snap.classes }))
}

// ---------------------------------------------------------------------------
// Typed endpoints (norrlog-api)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct PickupsQuery {
    since: Option<i64>,
}

/// `GET /api/update/latest`: the newest published release of the app.
async fn get_update_latest() -> Response {
    let answer = match crate::update::latest().await {
        Ok(release) => norrlog_api::LatestRelease {
            release,
            error: None,
        },
        Err(e) => norrlog_api::LatestRelease {
            release: None,
            error: Some(e),
        },
    };
    Json(answer).into_response()
}

/// `POST /api/update/fetch`: download a file of the newest release and its
/// signature into the data directory, for the app to check and install.
async fn post_update_fetch(Json(req): Json<norrlog_api::FetchUpdate>) -> Response {
    let Some(dir) = crate::paths::data_file("updates") else {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, "no data directory");
    };
    match crate::update::fetch(&req.tag, &req.asset, &dir).await {
        Ok(got) => Json(got).into_response(),
        Err(e) => api_error(StatusCode::BAD_GATEWAY, e),
    }
}

fn api_error(status: StatusCode, error: impl Into<String>) -> Response {
    (
        status,
        Json(norrlog_api::ApiError {
            error: error.into(),
        }),
    )
        .into_response()
}

/// A panel id: what an app names its panel by, kept to a URL-safe word.
fn panel_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Rows a panel may carry. The overlay sits over the game; a panel longer
/// than this is a list, and a list belongs in the app's own window.
const PANEL_ROWS: usize = 8;

/// `PUT /api/panels/{id}`: put a panel up, or refresh it.
async fn panel_put(
    State(s): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(mut p): Json<norrlog_api::Panel>,
) -> Response {
    if !panel_id_ok(&id) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "a panel id is 1-64 of A-Z a-z 0-9 - _ .",
        );
    }
    if p.rows.len() > PANEL_ROWS {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("a panel carries at most {PANEL_ROWS} rows"),
        );
    }
    p.ttl_secs = p.ttl_secs.clamp(5, 600);
    let now = unix_now();
    let mut all = s.panels.locked("panels");
    let put_at = all.get(&id).map(|(_, at, _)| *at).unwrap_or(now);
    let expires = now + i64::from(p.ttl_secs);
    all.insert(id, (p, put_at, expires));
    StatusCode::NO_CONTENT.into_response()
}

/// `DELETE /api/panels/{id}`: take a panel down. Taking down one that is not
/// up is not an error: the outcome asked for is the one that holds.
async fn panel_delete(
    State(s): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> StatusCode {
    s.panels.locked("panels").remove(&id);
    StatusCode::NO_CONTENT
}

/// `GET /api/panels`: the panels still up, oldest first, so one does not
/// jump above another when it is refreshed.
async fn panels_list(State(s): State<AppState>) -> Json<norrlog_api::Panels> {
    let now = unix_now();
    let mut all = s.panels.locked("panels");
    all.retain(|_, (_, _, exp)| *exp > now);
    let mut up: Vec<(i64, norrlog_api::PanelUp)> = all
        .iter()
        .map(|(id, (p, at, _))| {
            (
                *at,
                norrlog_api::PanelUp {
                    id: id.clone(),
                    panel: p.clone(),
                },
            )
        })
        .collect();
    up.sort_by(|a, b| (a.0, &a.1.id).cmp(&(b.0, &b.1.id)));
    Json(norrlog_api::Panels {
        panels: up.into_iter().map(|(_, p)| p).collect(),
    })
}

/// `GET /api/pickups?since=<log ts>`: what you picked up, one row per item.
///
/// `since` is in the log's clock; without it, the last hour before the
/// engine's `now`. Graded copies are left out, as `recent_pickups` explains.
async fn api_pickups(
    State(s): State<AppState>,
    Query(q): Query<PickupsQuery>,
) -> Json<norrlog_api::Pickups> {
    let engine = s.engine.locked("engine");
    let since = q.since.unwrap_or_else(|| engine.now() - 3600);
    let pickups = engine
        .recent_pickups(since)
        .into_iter()
        .map(|p| norrlog_api::Pickup {
            item: p.item,
            at: p.at,
            count: p.count,
            source: p.source,
            held: p.held,
            zone: p.zone,
        })
        .collect();
    Json(norrlog_api::Pickups { since, pickups })
}

/// `GET /api/bags`: what the followed character's inventory dumps hold.
async fn api_bags(State(s): State<AppState>) -> Response {
    let Some(ids) = &s.ids else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "no item-id record: this daemon has no config directory to keep one in",
        );
    };
    let (me, read, sources) = my_dumps(&s, ids);
    let (character, server) = me.unwrap_or_default();
    Json(norrlog_api::Bags {
        character,
        server,
        sources,
        items: bag_items(&read),
    })
    .into_response()
}

/// `GET /api/bundle`: the export document as it stands, for the collector to
/// check and send. The daemon builds it because the history it is built from
/// is the daemon's; sending it is the collector's business.
async fn api_bundle(State(s): State<AppState>) -> Response {
    match build_current(&s) {
        Ok(b) => Json(b).into_response(),
        Err(e) => api_error(StatusCode::SERVICE_UNAVAILABLE, e),
    }
}

async fn events_upgrade(ws: WebSocketUpgrade, State(s): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| events_loop(socket, s))
}

/// Push each [`norrlog_api::Event`] as a JSON text frame.
///
/// Nothing is sent on connect: events are news, and the state they change is
/// a request away. A client that falls behind by more than the channel holds
/// is told how many it missed in a log line, not on the wire, and should
/// re-read whatever it keeps.
async fn events_loop(mut socket: WebSocket, state: AppState) {
    let _client = state.life.connect();
    let mut rx = state.events.subscribe();
    loop {
        tokio::select! {
            got = rx.recv() => match got {
                Ok(e) => {
                    let body = serde_json::to_string(&e).unwrap_or_else(|_| "{}".into());
                    if socket.send(Message::Text(body.into())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    eprintln!("[norrlogd] events: a client fell {n} behind");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            // Read only to notice the client going: otherwise a quiet stream
            // finds out at the next event, which may be an hour away, and the
            // daemon counts a client that left as still here.
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

// ---------------------------------------------------------------------------
// WebSocket
// ---------------------------------------------------------------------------

async fn ws_upgrade(ws: WebSocketUpgrade, State(s): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| ws_loop(socket, s))
}

/// Push a fresh snapshot on every update.
///
/// Clients get the current state immediately on connect so the overlay renders
/// without waiting for the next combat line.
async fn ws_loop(mut socket: WebSocket, state: AppState) {
    let _client = state.life.connect();
    let mut rx = state.updates.subscribe();

    let initial = { state.snapshot.reading("snapshot").clone() };
    if send_snapshot(&mut socket, &initial).await.is_err() {
        return;
    }

    loop {
        // A lagging client misses intermediate updates, which is harmless: the
        // next snapshot is complete in itself. The socket is read only to
        // notice a close, which otherwise went unseen until the next send.
        tokio::select! {
            got = rx.recv() => match got {
                Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => continue,
            },
        }
        let snap = { state.snapshot.reading("snapshot").clone() };
        if send_snapshot(&mut socket, &snap).await.is_err() {
            break;
        }
    }
}

async fn send_snapshot(socket: &mut WebSocket, snap: &Snapshot) -> Result<(), axum::Error> {
    let body = serde_json::to_string(snap).unwrap_or_else(|_| "{}".to_string());
    socket.send(Message::Text(body.into())).await
}

/// Unused today, but kept so query parsing stays honest if handlers grow.
#[allow(dead_code)]
type QueryMap = HashMap<String, String>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn the_log_clock_is_out_by_whole_quarter_hours() {
        // Written at 15:20:03 UTC; the line says 10:20:00, five hours behind.
        assert_eq!(
            log_zone_offset(1_000_000 - 5 * 3600 - 3, 1_000_000),
            -5 * 3600
        );
        assert_eq!(
            log_zone_offset(1_000_000 + 5 * 3600 + 1800 + 40, 1_000_000),
            5 * 3600 + 1800
        );
        assert_eq!(log_zone_offset(1_000_000 - 2, 1_000_000), 0);
    }

    #[test]
    fn bag_counts_sum_stacks_and_fold_grades() {
        let dump = "Location\tName\tID\tCount\tSlots\n\
            General1-Slot1\tCelestial Essence\t1\t3\t0\n\
            Bank2-Slot4\tCelestial Essence\t1\t2\t0\n\
            General2\tEmpty\t0\t0\t0\n\
            Charm\tLucky Cabbage +1\t2\t1\t0\n";
        let c = bag_counts(&[("Tharn_drinal-Inventory.txt".into(), dump.into())]);
        assert_eq!(c.get("celestial essence"), Some(&5));
        assert_eq!(c.get("lucky cabbage"), Some(&1));
        assert_eq!(c.len(), 2);

        let dump = "Location\tName\tID\tCount\tSlots\n\
            Equipment\tBrewmaster's Mug\t95021\r\n\
            Personal-Depot\tRed Wine\t13030\t111\t6\n";
        let c = bag_counts(&[("Tharn_drinal-Inventory.txt".into(), dump.into())]);
        assert_eq!(
            c.get("brewmaster's mug"),
            Some(&1),
            "no Count column is one"
        );
        assert_eq!(c.get("red wine"), Some(&111));
    }

    #[test]
    fn recipe_dumps_are_named_for_their_skill() {
        let p = "Tharn_drinal";
        assert_eq!(
            recipe_file_skill("Tharn_drinal-Make Poison-Recipes.txt", p),
            Some("Make Poison")
        );
        assert_eq!(recipe_file_skill("Tharn_drinal-Inventory.txt", p), None);
        assert_eq!(
            recipe_file_skill("Brynn_drinal-Baking-Recipes.txt", p),
            None
        );
    }

    #[test]
    fn only_this_daemons_own_pages_and_hosts_are_local() {
        assert!(is_local_origin("http://127.0.0.1:8777", 8777));
        assert!(is_local_origin("http://localhost:8777", 8777));
        assert!(is_local_origin("http://[::1]:8777", 8777));
        assert!(is_local_origin("file://", 8777), "the Electron app's pages");
        assert!(
            !is_local_origin("null", 8777),
            "a sandboxed frame on any site"
        );
        assert!(!is_local_origin("http://untrusted.example", 8777));
        assert!(
            !is_local_origin("http://127.0.0.1:9999", 8777),
            "another local server's page"
        );
        assert!(!is_local_origin("https://127.0.0.1:8777", 8777));
        assert!(!is_local_origin("http://127.0.0.1:8777.evil.example", 8777));
        assert!(is_local_host("LOCALHOST:8777", 8777));
        assert!(
            !is_local_host("rebound.example:8777", 8777),
            "DNS rebinding"
        );
        assert!(!is_local_host("127.0.0.1", 8777));
    }
    use norrlog_core::spell::SpellDb;

    /// One character's bags, not every character's.
    ///
    /// A player on Tharn was offered items sitting in Mirela's
    /// bags in a dump 44 hours old. That is not a prompt to take a picture ---
    /// it is a trip to the bank and a character select --- and nothing on the
    /// row said whose it was.
    #[test]
    fn another_characters_dump_is_not_your_bags() {
        let tharn = ("Tharn".to_string(), "freeport".to_string());
        assert!(mine("Tharn_freeport-Inventory.txt", Some(&tharn)));
        assert!(!mine("Mirela_freeport-Inventory.txt", Some(&tharn)));
        // The same name on another server is another character.
        assert!(!mine("Tharn_halas-Inventory.txt", Some(&tharn)));
        // Neither half known is not a refusal: a renamed dump still holds ids,
        // and a daemon that knows nobody must not answer with nothing.
        assert!(mine("inventory.txt", Some(&tharn)));
        assert!(mine("Mirela_freeport-Inventory.txt", None));
    }

    /// A long initial parse is not idleness: nobody can be answered during
    /// it, so it once outlasted the idle exit and the daemon stopped before
    /// it ever answered. Finishing starts the wait from then.
    #[test]
    fn the_initial_parse_holds_off_the_idle_exit() {
        let life = Life::new(test_hello());
        let now = Instant::now();
        life.set_parsing(true);
        assert_eq!(life.idle_for(now + secs(1000)), None);
        life.set_parsing(false);
        let idle = life.idle_for(Instant::now()).unwrap();
        assert!(
            idle < secs(5),
            "the wait starts when the parse ends, got {idle:?}"
        );
    }

    /// The tray's "keep running" holds off the idle exit, and letting go
    /// starts the wait from then.
    #[test]
    fn staying_holds_off_the_idle_exit() {
        let life = Life::new(test_hello());
        let now = Instant::now();
        assert!(life
            .idle_for(now + secs(100))
            .is_some_and(|i| i >= secs(99)));
        life.set_stay(true);
        assert_eq!(life.idle_for(now + secs(100)), None);
        life.set_stay(false);
        assert!(life.idle_for(Instant::now()).is_some_and(|i| i < secs(5)));
    }

    /// Collecting while the game talks keeps the daemon up with no client,
    /// and the idle wait starts when it stops, not from the last request.
    #[test]
    fn busy_holds_off_the_idle_exit() {
        let life = Life::new(test_hello());
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let flag = Arc::clone(&on);
        life.keep_up_while(move || flag.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(life.idle_for(Instant::now() + secs(3600)), None);
        on.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(life.idle_for(Instant::now()).is_some_and(|i| i < secs(5)));
    }

    fn test_hello() -> norrlog_api::Hello {
        norrlog_api::Hello {
            identity: norrlog_api::IDENTITY.into(),
            version: "test".into(),
            api_version: norrlog_api::API_VERSION,
            pid: 1,
            port: 8777,
            started_at: 0,
            game: "everquest-legends".into(),
            log: "eqlog_Test_freeport.txt".into(),
            character: "Test".into(),
            server: "freeport".into(),
            game_dir: None,
            screenshots_dir: None,
            clients: 0,
            idle_exit_secs: Some(60),
            clock_offset: None,
            zone: None,
            features: None,
            parsing: None,
            collect: false,
        }
    }

    /// A connected client holds the daemon up; its leaving starts the clock.
    #[test]
    fn idle_counts_from_the_last_client_leaving() {
        let life = Arc::new(Life::new(test_hello()));
        let now = Instant::now();
        assert!(life.idle_for(now).is_some(), "nobody connected yet");
        let a = life.connect();
        let b = life.connect();
        assert_eq!(life.clients(), 2);
        assert_eq!(life.hello().clients, 2);
        assert_eq!(
            life.idle_for(now + secs(1000)),
            None,
            "a client is connected"
        );
        drop(a);
        assert_eq!(
            life.idle_for(now + secs(1000)),
            None,
            "one is still connected"
        );
        drop(b);
        assert_eq!(life.clients(), 0);
        // The clock starts at the close, not at the open.
        let idle = life.idle_for(Instant::now() + secs(30)).unwrap();
        assert!((secs(29)..=secs(31)).contains(&idle), "idle {idle:?}");
    }

    fn secs(n: u64) -> std::time::Duration {
        std::time::Duration::from_secs(n)
    }

    /// The largest timeout `--idle-exit` accepts is never reached, rather
    /// than wrapping negative and reached at once.
    #[test]
    fn the_largest_idle_exit_never_fires() {
        let life = Life::new(test_hello());
        let later = Instant::now() + secs(10 * 365 * 86_400);
        assert!(life.idle_past(later, 60));
        assert!(!life.idle_past(later, u64::MAX));
        assert!(!life.idle_past(later, i64::MAX as u64 + 1));
    }

    #[tokio::test]
    async fn only_hello_answers_while_the_log_is_read() {
        let st = state_with(&[]);
        st.life.set_parsing(true);
        let app = router(st);
        let get = |path: &str| {
            tower::ServiceExt::oneshot(
                app.clone(),
                axum::http::Request::get(path)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
        };
        assert_eq!(get("/api/hello").await.unwrap().status(), StatusCode::OK);
        assert_eq!(
            get("/api/coin").await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(get("/overlay").await.unwrap().status(), StatusCode::OK);
        assert!(!waits_on_the_engine("/overlay.js"));
        assert!(waits_on_the_engine("/ws"));
    }

    /// `/api/hello` names the daemon and its API version, and every request
    /// counts as activity.
    #[tokio::test]
    async fn hello_says_who_this_is() {
        let st = state_with(&[]);
        let life = Arc::clone(&st.life);
        // A value no request stores (they store milliseconds since the
        // daemon began, which can be 0 on a fast machine), so seeing it
        // replaced proves the request touched it.
        life.last_activity
            .store(u64::MAX, std::sync::atomic::Ordering::SeqCst);
        let app = router(st);
        let resp = tower::ServiceExt::oneshot(
            app,
            axum::http::Request::get("/api/hello")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let h: norrlog_api::Hello = serde_json::from_slice(&body).unwrap();
        assert_eq!(h.identity, "norrlogd");
        assert_eq!(h.api_version, norrlog_api::API_VERSION);
        assert_ne!(
            life.last_activity.load(std::sync::atomic::Ordering::SeqCst),
            u64::MAX
        );
    }

    fn state_with(lines: &[&str]) -> AppState {
        let mut engine = Engine::new("Tharn".to_string(), SpellDb::empty());
        for l in lines {
            engine.push_line(l);
        }
        let snap = engine.snapshot(50);
        let (tx, _) = broadcast::channel(4);
        let (events, _) = broadcast::channel(4);
        AppState {
            life: Arc::new(Life::new(test_hello())),
            events,
            store: None,
            log_path: std::path::PathBuf::from("eqlog_Test_freeport.txt"),
            logs_dir: None,
            engine: Arc::new(Mutex::new(engine)),
            snapshot: Arc::new(RwLock::new(snap)),
            updates: tx,
            // An origin nothing is listening on: the tests must never depend
            // on the companion site being up, and this proves the fallback is
            // what they exercise.
            itemdb: Arc::new(crate::itemdb::ItemDb::new(vec![
                "http://127.0.0.1:1".to_string()
            ])),
            ids: None,
            panels: Default::default(),
        }
    }

    /// A class level the database refuses is an error, and the engine keeps
    /// what it had; one it takes is in the engine and in the database a
    /// restart reads.
    #[tokio::test]
    async fn a_class_level_is_shown_only_once_saved() {
        let dir = std::env::temp_dir().join(format!("norrlogd-classlevel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = dir.join("history.db");
        let mut s = state_with(&[]);
        let store = Arc::new(Mutex::new(
            crate::store::Store::open_as(&db, "Tharn", "halas").unwrap(),
        ));
        s.store = Some(Arc::clone(&store));
        let report = |s: &AppState| {
            serde_json::to_string(&s.engine.locked("engine").class_level_report()).unwrap()
        };
        let post = |s: &AppState, class: &str, level: u32| {
            set_class_level(
                State(s.clone()),
                Json(ClassLevelBody {
                    class: class.into(),
                    level,
                }),
            )
        };

        // Refused by validation: 400, nothing changes.
        let before = report(&s);
        assert_eq!(post(&s, "NOPE", 10).await.status(), StatusCode::BAD_REQUEST);
        assert_eq!(post(&s, "WAR", 0).await.status(), StatusCode::BAD_REQUEST);
        assert_eq!(report(&s), before);

        // The database unavailable (a panic while it was held): 500, and the
        // engine does not show a level that will not survive.
        {
            let held = Arc::clone(&store);
            let _ = std::thread::spawn(move || {
                let _guard = held.lock().unwrap();
                panic!("poison the store");
            })
            .join();
        }
        let resp = post(&s, "WAR", 20).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = axum::body::to_bytes(resp.into_body(), 1 << 16)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("Not saved"));
        assert_eq!(report(&s), before);

        // A working database: 200, in the engine, and on disk for a restart.
        s.store = Some(Arc::new(Mutex::new(
            crate::store::Store::open_as(&db, "Tharn", "halas").unwrap(),
        )));
        assert_eq!(post(&s, "WAR", 20).await.status(), StatusCode::OK);
        assert_ne!(report(&s), before);
        drop(s);
        let reopened = crate::store::Store::open_as(&db, "Tharn", "halas").unwrap();
        assert!(reopened
            .class_levels()
            .unwrap()
            .iter()
            .any(|(c, l, _)| c == "WAR" && *l == 20));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The overlay's panels and the Settings tickboxes are two lists in two
    /// files, and they drift. A comment above the second one already said
    /// "adding one to the overlay means adding it here", and the `motes` panel
    /// was still added to one and not the other — leaving it reachable only by
    /// typing it into the options string by hand.
    ///
    /// So the lists are checked against each other rather than trusted.
    #[test]
    fn every_overlay_panel_is_offered_in_settings() {
        // The desktop app's list, read as source: the daemon does not depend
        // on the app, and the two are in one workspace, so this always runs.
        let settings = include_str!("../../norrlog/src/overlay_settings.rs");
        let settings = &settings[settings
            .find("pub const PANELS")
            .expect("overlay_settings.rs still has PANELS")..];
        let settings = &settings[..settings.find("];").expect("PANELS ends")];

        let panels = |src: &str, pat: &str| -> std::collections::BTreeSet<String> {
            let mut out = std::collections::BTreeSet::new();
            let mut rest = src;
            while let Some(i) = rest.find(pat) {
                rest = &rest[i + pat.len()..];
                if let Some(j) = rest.find('"') {
                    let name = &rest[..j];
                    if !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase()) {
                        out.insert(name.to_string());
                    }
                }
            }
            out
        };

        let mut in_overlay = panels(OVERLAY_JS, "panels.includes(\"");
        // An old name for `apps`, kept so saved URLs still work; Settings
        // ticks `apps` for it rather than offering it twice.
        in_overlay.remove("wanted");
        let in_settings = panels(settings, "(\"");
        assert!(!in_overlay.is_empty(), "found no panels in the overlay");

        let missing: Vec<&String> = in_overlay.difference(&in_settings).collect();
        assert!(
            missing.is_empty(),
            "the overlay has panels Settings cannot switch on: {missing:?} \
             — add them to PANELS in crates/norrlog/src/overlay_settings.rs"
        );
    }

    const SAMPLE: &[&str] = &[
        "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
        "[Tue Jul 28 14:00:01 2026] You slash a lesser mummy for 100 points of damage.",
        "[Tue Jul 28 14:00:02 2026] You have slain a lesser mummy!",
        "[Tue Jul 28 14:00:03 2026] --You have looted a Mummy Wrap from a lesser mummy's corpse.--",
        "[Tue Jul 28 15:00:00 2026] You slash a giant rat for 40 points of damage.",
        "[Tue Jul 28 15:00:01 2026] You have slain a giant rat!",
        "[Tue Jul 28 16:00:00 2026] You slash a bat for 5 points of damage.",
    ];

    #[tokio::test]
    async fn snapshot_endpoint_returns_state() {
        let s = state_with(SAMPLE);
        let Json(snap) = snapshot(State(s)).await;
        assert_eq!(snap.player, "Tharn");
        // Two closed fights plus the one still open; totals count the fight in
        // progress so headline figures move during combat.
        assert_eq!(snap.totals.encounters, 3);
        assert_eq!(snap.zone.as_deref(), Some("West Commonlands"));
    }

    #[tokio::test]
    async fn encounters_endpoint_is_newest_first() {
        let s = state_with(SAMPLE);
        let Json(v) = encounters(
            State(s),
            Query(ListQuery {
                limit: None,
                offset: None,
                search: None,
                zone: None,
                since: None,
                until: None,
                min_duration: None,
                build: None,
                difficulty: None,
            }),
        )
        .await;
        assert_eq!(v["total"], 2);
        let list = v["encounters"].as_array().unwrap();
        assert_eq!(list[0]["title"], "a giant rat", "newest fight should lead");
    }

    #[tokio::test]
    async fn encounters_endpoint_filters_by_search() {
        let s = state_with(SAMPLE);
        let Json(v) = encounters(
            State(s),
            Query(ListQuery {
                limit: None,
                offset: None,
                search: Some("mummy".into()),
                zone: None,
                since: None,
                until: None,
                min_duration: None,
                build: None,
                difficulty: None,
            }),
        )
        .await;
        assert_eq!(v["total"], 1);
        assert_eq!(v["encounters"][0]["title"], "a lesser mummy");
    }

    /// A creature folded into "+N more" is still findable by name.
    ///
    /// A fight is titled after whichever creature took the most damage, so a
    /// pull with adds hides the rest behind a count. Searching titles alone
    /// found 32% of the fights that actually contained the named creature on
    /// a real log, where two thirds of fights have more than one opponent —
    /// which reads as the parser having missed them.
    #[tokio::test]
    async fn search_finds_a_mob_the_title_folded_away() {
        // One fight, two opponents: the rat took more damage, so it is the
        // title and the bat is the "+1 more".
        let s = state_with(&[
            "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
            "[Tue Jul 28 14:00:01 2026] You slash a giant rat for 100 points of damage.",
            "[Tue Jul 28 14:00:02 2026] You slash a dusty bat for 10 points of damage.",
            "[Tue Jul 28 14:00:03 2026] You have slain a dusty bat!",
            "[Tue Jul 28 14:00:04 2026] You have slain a giant rat!",
            // Far enough later to close the fight above: the list serves
            // closed encounters, and nothing in a log says a pull is over.
            "[Tue Jul 28 15:00:00 2026] You slash a lesser mummy for 5 points of damage.",
        ]);
        let query = |search: &str| ListQuery {
            limit: None,
            offset: None,
            search: Some(search.into()),
            zone: None,
            since: None,
            until: None,
            min_duration: None,
            build: None,
            difficulty: None,
        };

        let Json(v) = encounters(State(s.clone()), Query(query("giant rat"))).await;
        assert_eq!(v["total"], 1, "the titled mob was always findable");
        assert_eq!(v["encounters"][0]["title"], "a giant rat (+1 more)");

        let Json(v) = encounters(State(s), Query(query("dusty bat"))).await;
        assert_eq!(v["total"], 1, "the folded-away mob must be findable too");
        // And the row can say which creature matched, rather than showing a
        // title with the searched name nowhere in it.
        let foes = v["encounters"][0]["opponents"].as_array().unwrap();
        assert!(
            foes.iter().any(|o| o == "a dusty bat"),
            "opponents should name every creature: {foes:?}"
        );
    }

    /// A pull arrives as one row; asking for mobs breaks it into its creatures.
    ///
    /// The unit a fight is measured in and the unit it is looked for in are
    /// not the same. A meter wants the pull — your damage over it is one
    /// number — and "how did I do against a skeletal monk" wants the creature.
    #[tokio::test]
    async fn the_mobs_view_splits_a_pull_into_its_creatures() {
        let s = state_with(&[
            "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
            "[Tue Jul 28 14:00:01 2026] You slash a giant rat for 100 points of damage.",
            "[Tue Jul 28 14:00:02 2026] You slash a dusty bat for 10 points of damage.",
            "[Tue Jul 28 14:00:03 2026] You have slain a dusty bat!",
            "[Tue Jul 28 14:00:04 2026] You have slain a giant rat!",
            "[Tue Jul 28 15:00:00 2026] You slash a lesser mummy for 5 points of damage.",
        ]);
        let query = |search: Option<&str>| ListQuery {
            limit: None,
            offset: None,
            search: search.map(Into::into),
            zone: None,
            since: None,
            until: None,
            min_duration: None,
            build: None,
            difficulty: None,
        };

        // One fight, two creatures.
        let Json(v) = encounters(State(s.clone()), Query(query(None))).await;
        assert_eq!(v["total"], 1, "the pull is still one fight");
        let Json(v) = mobs(State(s.clone()), Query(query(None))).await;
        assert_eq!(v["total"], 2, "and two mobs");

        // Asking for one creature returns that creature, not its whole pull.
        let Json(v) = mobs(State(s), Query(query(Some("dusty bat")))).await;
        assert_eq!(v["total"], 1);
        let row = &v["mobs"][0];
        assert_eq!(row["name"], "a dusty bat");
        assert_eq!(
            row["damage_done_to_it"], 10,
            "its own damage, not the pull's"
        );
        assert_eq!(row["kills"], 1);
        assert_eq!(row["shared_with"], 1, "and it says it shared the fight");
    }

    #[tokio::test]
    async fn encounters_endpoint_paginates() {
        let s = state_with(SAMPLE);
        let Json(v) = encounters(
            State(s),
            Query(ListQuery {
                limit: Some(1),
                offset: Some(1),
                search: None,
                zone: None,
                since: None,
                until: None,
                min_duration: None,
                build: None,
                difficulty: None,
            }),
        )
        .await;
        assert_eq!(v["total"], 2, "total counts all matches, not the page");
        assert_eq!(v["encounters"].as_array().unwrap().len(), 1);
        assert_eq!(v["encounters"][0]["title"], "a lesser mummy");
    }

    /// The item card reads this through the API crate's types. Graded drops
    /// fold onto the base name, and with the site unreachable there is no
    /// bundled copy to fall back on: every name is `unknown`.
    #[tokio::test]
    async fn item_lookup_matches_the_api_type() {
        let s = state_with(&[]);
        let ask = |name: &str| {
            let mut q = std::collections::HashMap::new();
            q.insert("name".to_string(), name.to_string());
            Query(q)
        };
        let resp = item_lookup(State(s.clone()), ask("Adamantium Earring +2")).await;
        let body = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        let d: norrlog_api::ItemLookup =
            serde_json::from_slice(&body).expect("lookup matches the API type");
        assert_eq!(d.name, "Adamantium Earring");
        assert_eq!(d.source, "unknown");
        assert!(d.wiki.is_none());

        let resp = item_lookup(State(s), ask("Nothing Anyone Has Heard Of")).await;
        let body = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        let d: norrlog_api::ItemLookup = serde_json::from_slice(&body).unwrap();
        assert_eq!(d.source, "unknown");
    }

    /// The spell card reads this through the API crate's types. The site is
    /// unreachable here, so the card is the spell file's alone; a name the
    /// file does not know is `unknown`, which draws no card.
    #[tokio::test]
    async fn spell_lookup_matches_the_api_type() {
        use norrlog_core::class::{Class, CLASS_CANNOT_CAST, CLASS_COUNT};
        use norrlog_core::spell::Spell;
        let mut levels = [CLASS_CANNOT_CAST; CLASS_COUNT];
        levels[Class::Shaman.index()] = 49;
        let bolt = Spell {
            id: 436,
            name: "Envenomed Bolt".into(),
            cast_time_ms: 3000,
            recovery_ms: 0,
            recast_ms: 0,
            duration_formula: 0,
            duration_cap: 0,
            mana: 409,
            landed_on_you: None,
            landed_on_other: None,
            fades: None,
            class_levels: levels,
            good_effect: 0,
            category_id: 0,
            timer: 0,
            is_charm: false,
            restricted_to: None,
            linked: Vec::new(),
            procs: Vec::new(),
        };
        let s = state_with(&[]);
        *s.engine.locked("test") =
            Engine::new("Tharn".into(), SpellDb::from_spells([(436, bolt)].into()));
        let ask = |name: &str| {
            let mut q = std::collections::HashMap::new();
            q.insert("name".to_string(), name.to_string());
            Query(q)
        };

        let resp = spell_lookup(State(s.clone()), ask("Envenomed Bolt X")).await;
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let d: norrlog_api::SpellLookup =
            serde_json::from_slice(&body).expect("lookup matches the API type");
        assert_eq!(d.source, "local");
        let local = d
            .local
            .expect("the spell file places the rank by its base name");
        assert_eq!(local.name, "Envenomed Bolt");
        assert_eq!(local.classes[Class::Shaman.index()], 49);

        let resp = spell_lookup(State(s), ask("slash")).await;
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let d: norrlog_api::SpellLookup = serde_json::from_slice(&body).unwrap();
        assert_eq!(d.source, "unknown");
    }

    #[tokio::test]
    async fn encounter_detail_returns_404_for_unknown_id() {
        let s = state_with(SAMPLE);
        let resp = encounter_detail(State(s), AxPath(9999)).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn encounter_detail_returns_breakdown() {
        let s = state_with(SAMPLE);
        let resp = encounter_detail(State(s.clone()), AxPath(1)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        // The GPUI parser reads this through the API crate's type; a field
        // the daemon renames or drops has to fail here, not in a window.
        let body = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        let d: norrlog_api::EncounterDetail =
            serde_json::from_slice(&body).expect("detail matches the API type");
        assert_eq!(d.summary.id, 1);
        assert!(d.encounter.actors.contains_key("you"));
        assert!(!d.summary.meter.is_empty(), "the detail carries the meter");
    }

    /// The session opens like a fight: the same type, every fight in it.
    #[tokio::test]
    async fn session_detail_reads_as_an_encounter() {
        let s = state_with(SAMPLE);
        let Json(v) = session_detail(State(s)).await;
        let d: norrlog_api::SessionDetail =
            serde_json::from_value(v).expect("session matches the API type");
        assert_eq!(d.detail.summary.id, 0, "no fight's id");
        assert_eq!(d.detail.summary.title, "This session");
        assert_eq!(d.fights, 1);
        assert!(d.detail.encounter.actors.contains_key("you"));
        assert!(!d.detail.summary.meter.is_empty());
        assert_eq!(d.combat_seconds, d.detail.summary.duration);
        // Every rate is over combat, the groups and their abilities too.
        let per_combat = |dmg: u64| dmg as f64 / d.combat_seconds as f64;
        let s = &d.detail.summary;
        assert!((s.your_dps - per_combat(s.your_damage)).abs() < 1.0);
        for g in &s.outgoing_groups {
            assert!((g.dps - per_combat(g.damage)).abs() < 1.0, "{}", g.group);
            for a in &g.abilities {
                assert!((a.dps - per_combat(a.damage)).abs() < 1.0, "{}", a.name);
            }
        }
    }

    #[tokio::test]
    async fn loot_endpoint_aggregates() {
        let s = state_with(SAMPLE);
        let Json(v) = loot(State(s), Query(LootQuery { session: None })).await;
        assert_eq!(v.total, 1);
        assert_eq!(v.items[0].item, "Mummy Wrap");
    }

    /// The site writes a requirement as one string with the source in
    /// brackets; our table keeps the two apart.
    #[test]
    fn a_site_requirement_splits_into_item_and_note() {
        assert_eq!(
            split_site_item("Azure Ring (3-Gorga)"),
            ("Azure Ring".into(), Some("3-Gorga".into()))
        );
        assert_eq!(
            split_site_item("Wind Rune Neza (rune)"),
            ("Wind Rune Neza".into(), Some("rune".into()))
        );
        // No bracket at all, and a bracket that is part of the name.
        assert_eq!(
            split_site_item("Efreeti Belt"),
            ("Efreeti Belt".into(), None)
        );
        assert_eq!(
            split_site_item("Some Item (with (nested) brackets)"),
            ("Some Item (with (nested) brackets)".into(), None)
        );
    }

    /// The word said to a giver is quoted inside the site's prose.
    #[test]
    fn the_phrase_comes_out_of_the_sites_start_sentence() {
        assert_eq!(
            site_phrase("Hail Torgon Blademaster, then say \"skill\"."),
            Some("skill")
        );
        assert_eq!(
            site_phrase("Hail Cilin Spellsinger, then say \"ready to be tested\"."),
            Some("ready to be tested")
        );
        // Nothing quoted, and nothing at all: both mean "the site does not say".
        assert_eq!(site_phrase("Hail the giver."), None);
        assert_eq!(site_phrase(""), None);
    }

    /// Only nameds place a drop on an island. Trash is left unplaced rather
    /// than guessed at from a similar name.
    #[test]
    fn a_named_places_a_drop_on_its_island() {
        assert_eq!(island_of_npc("Gorgalosk"), Some("3-Gorga"));
        assert_eq!(island_of_npc("gorgalosk"), Some("3-Gorga"));
        assert_eq!(island_of_npc("The Spiroc Lord"), Some("5-SL"));
        assert_eq!(island_of_npc("Eye of Veeshan"), Some("8-EoV"));
        // `a gorgalask` is trash that merely shares a root with the named.
        assert_eq!(island_of_npc("a gorgalask"), None);
        assert_eq!(island_of_npc("an azarack"), None);
        assert_eq!(island_of_npc(""), None);
    }

    /// The overlay's whole job is to notice drift, so the comparison has to
    /// fire on a real difference and stay quiet on a cosmetic one.
    #[test]
    fn the_site_and_the_table_are_compared_field_by_field() {
        let report = Engine::new("Tharn".to_string(), SpellDb::empty()).sky_report();
        let ours = report
            .quests
            .iter()
            .find(|q| q.name == "Warrior Test of Skill")
            .expect("the seeded table has this quest");

        // The site as it actually answers today: same giver, phrase, reward
        // and items, written in its own shapes.
        let start = "Hail Torgon Blademaster, then say \"skill\".";
        let agrees = serde_json::json!({
            "giver": "Torgon Blademaster",
            "reward": "Azure Ruby Ring",
        });
        let items = vec![
            ("Wind Rune Neza".to_string(), Some("rune".to_string())),
            ("Azure Ring".to_string(), Some("3-Gorga".to_string())),
        ];
        assert!(
            sky_disagreements(ours, &agrees, start, &items).is_empty(),
            "the two agree today; a false alarm here would train the eye to ignore it"
        );

        // Case and spacing are not differences.
        let loose = serde_json::json!({
            "giver": "  torgon blademaster ",
            "reward": "AZURE RUBY RING",
        });
        assert!(sky_disagreements(ours, &loose, start, &items).is_empty());

        // A real drift on every field it checks.
        let drifted = serde_json::json!({
            "giver": "Someone Else",
            "reward": "A Different Ring",
        });
        let wrong_items = vec![("Azure Ring".to_string(), None)];
        let out = sky_disagreements(
            ours,
            &drifted,
            "Hail Torgon Blademaster, then say \"strength\".",
            &wrong_items,
        );
        assert_eq!(out.len(), 4, "giver, reward, phrase and items: {out:?}");
        assert!(out.iter().any(|l| l.starts_with("giver:")));
        assert!(out.iter().any(|l| l.starts_with("reward:")));
        assert!(out.iter().any(|l| l.starts_with("phrase:")));
        assert!(out.iter().any(|l| l.contains("wind rune neza")));

        // An empty item list is the site not saying, not the site disagreeing.
        assert!(!sky_disagreements(ours, &agrees, start, &[])
            .iter()
            .any(|l| l.starts_with("items:")));
    }
}
