//! HTTP + WebSocket API, and static hosting for the overlay.
//!
//! The overlay is served from this process rather than from a file:// URL so
//! that OBS can point a Browser Source at a plain http://127.0.0.1 address, and
//! so the Electron windows and OBS all consume exactly the same page.

mod alerts;
mod character;
mod fights;
mod items;
mod logs;
mod loot;
mod marks;
mod pages;

/// The bundled item data, for the daemon's own help test.
#[cfg(test)]
pub(crate) const WIKI_ITEMS_FOR_TESTS: &str = pages::WIKI_ITEMS;
mod panels;
mod quests;
mod sockets;

use self::{
    alerts::*, character::*, fights::*, items::*, logs::*, loot::*, marks::*, pages::*, panels::*,
    quests::*, sockets::*,
};
pub use logs::contributor;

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
        .route("/api/guides", get(guides))
        .route("/api/guides/tick", post(guide_tick))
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
    /// Where the engine's reading of the log starts, in the log's clock,
    /// when a `--since` window kept it from reading the log from its start;
    /// 0 when it did. See [`Life::window`].
    window: std::sync::atomic::AtomicI64,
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
            window: Default::default(),
        }
    }

    /// The start of a `--since` window the engine read the log from, or
    /// `None` when it read the log from its first line. What the engine
    /// holds is then only part of the log, and anything totalled over the
    /// whole log has to take the rest from the history.
    pub fn window(&self) -> Option<i64> {
        Some(self.window.load(std::sync::atomic::Ordering::SeqCst)).filter(|&t| t != 0)
    }

    pub fn set_window(&self, start: Option<i64>) {
        self.window
            .store(start.unwrap_or(0), std::sync::atomic::Ordering::SeqCst);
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

/// The log's clock less the machine's, to the nearest quarter hour (every
/// time zone is a whole quarter hour off UTC), from the newest line's time
/// and when the file was last written.
fn log_zone_offset(newest_line: i64, file_written: i64) -> i64 {
    const Q: i64 = 15 * 60;
    (newest_line - file_written + Q / 2).div_euclid(Q) * Q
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

/// Unused today, but kept so query parsing stays honest if handlers grow.
#[allow(dead_code)]
type QueryMap = HashMap<String, String>;

#[cfg(test)]
mod fights_tests;
#[cfg(test)]
mod items_tests;
#[cfg(test)]
mod quests_tests;
#[cfg(test)]
pub(crate) mod tests;
