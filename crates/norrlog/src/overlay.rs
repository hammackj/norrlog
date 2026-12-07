//! The in-game overlay: a transparent window over the game that draws the
//! same panels as the daemon's `/overlay` page.
//!
//! # Why a native window
//!
//! The daemon's page stays what OBS loads. Over the game, though, a window
//! has to stay on top of a fullscreen client, let clicks through, and take no
//! focus, and only a native window manages that everywhere: as a wlr-layer-
//! shell surface on the overlay layer under Wayland, and as an
//! override-redirect popup under X11, which the window manager can neither
//! lower nor decorate. A webview window around the page (the other way
//! tried) asked for "keep above" and went under a fullscreen game, took
//! focus, and would have cost the daemon WebKitGTK. Two drawings of the same
//! panels is the price, so this module follows `overlay.js` closely and
//! names the function it mirrors.
//!
//! # Settings
//!
//! The windows read and write the config's `overlayOptions`,
//! `overlayBounds`, `overlayClickThrough`, and `overlay2…` for the charm
//! overlay; the earlier Electron app wrote the same keys, so a layout made
//! there carried over. The options are the page's
//! query string, parsed the way `overlay.js` parses it.

mod options;
mod panels;
mod window;

pub(crate) use self::{options::*, panels::*, window::*};

use crate::format::{dur, num};
use gpui::*;
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---- which overlay ---------------------------------------------------------

/// The main overlay, or the second one Electron opens for charm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Main,
    Charm,
}

impl Kind {
    fn options_key(self) -> &'static str {
        match self {
            Kind::Main => "overlayOptions",
            Kind::Charm => "overlay2Options",
        }
    }
    fn bounds_key(self) -> &'static str {
        match self {
            Kind::Main => "overlayBounds",
            Kind::Charm => "overlay2Bounds",
        }
    }
    fn click_key(self) -> &'static str {
        match self {
            Kind::Main => "overlayClickThrough",
            Kind::Charm => "overlay2ClickThrough",
        }
    }
    fn default_options(self) -> &'static str {
        match self {
            Kind::Main => "panels=meter,buffs&rows=6",
            Kind::Charm => "panels=charm&rows=5",
        }
    }
    fn default_bounds(self) -> Geometry {
        match self {
            Kind::Main => Geometry {
                x: 40.,
                y: 40.,
                width: 380.,
                height: 460.,
            },
            Kind::Charm => Geometry {
                x: 460.,
                y: 40.,
                width: 300.,
                height: 220.,
            },
        }
    }
}

/// Where the window sits, in the Electron config's shape.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Geometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// An overlay's saved settings.
#[derive(Debug, Clone)]
pub struct Saved {
    pub options: String,
    pub bounds: Geometry,
    pub click_through: bool,
}

impl Saved {
    /// From the config file, with Electron's defaults for anything missing.
    pub fn load(kind: Kind) -> Self {
        let cfg: Value = crate::config::path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        Saved {
            options: cfg
                .get(kind.options_key())
                .and_then(Value::as_str)
                .unwrap_or(kind.default_options())
                .to_string(),
            bounds: cfg
                .get(kind.bounds_key())
                .and_then(|b| serde_json::from_value::<Geometry>(b.clone()).ok())
                .filter(|g| g.width >= 40. && g.height >= 40.)
                .unwrap_or(kind.default_bounds()),
            click_through: cfg
                .get(kind.click_key())
                .and_then(Value::as_bool)
                .unwrap_or(true),
        }
    }

    pub fn save(&self, kind: Kind) -> std::io::Result<()> {
        let mut patch = serde_json::Map::new();
        patch.insert(kind.options_key().into(), self.options.clone().into());
        patch.insert(
            kind.bounds_key().into(),
            serde_json::to_value(self.bounds).map_err(std::io::Error::other)?,
        );
        patch.insert(kind.click_key().into(), self.click_through.into());
        crate::config::save_patch(patch)
    }
}

// ---- options, as overlay.js reads its query string -------------------------

const TEXT: u32 = 0xe8eaf0;
/// Lifted from 0x9aa2b0, with the panels' scrim from 0.74 to 0.86: judged
/// over saved game screenshots, the dim figures lost to bright snow and a
/// busy scene read through the panel. The page's `--text-dim` matches.
const DIM: u32 = 0xaeb5c2;
/// The panels' backing (`--bg-panel` in the page).
const SCRIM_ALPHA: f32 = 0.86;
const ACCENT: u32 = 0xe0ad46;
const YOU: u32 = 0x22d3ee;
const ENEMY: u32 = 0xdd7076;
const PET: u32 = 0xb195e0;
const HEAL: u32 = 0x86cc74;
const WASH: u32 = 0xe8eaf0;
const SCRIM: u32 = 0x0e1014;

fn rgba_of(rgb: u32, a: f32) -> Rgba {
    let mut c = gpui::rgb(rgb);
    c.a = a;
    c
}

/// `.row.you` / `.pet` / `.enemy`, or a plain row.
#[derive(Clone, Copy)]
enum Side {
    You,
    Pet,
    Enemy,
    Plain,
}

impl Side {
    fn of(r: &Value) -> Self {
        if flag(r, "is_you") {
            Side::You
        } else if flag(r, "is_pet") {
            Side::Pet
        } else if flag(r, "is_enemy") {
            Side::Enemy
        } else {
            Side::Plain
        }
    }
    fn bar(self) -> Rgba {
        match self {
            Side::You => rgba_of(YOU, 0.4),
            Side::Enemy => rgba_of(ENEMY, 0.3),
            Side::Pet => rgba_of(PET, 0.34),
            Side::Plain => rgba_of(WASH, 0.15),
        }
    }
    fn name(self) -> u32 {
        match self {
            Side::You => YOU,
            Side::Pet => PET,
            _ => TEXT,
        }
    }
}

fn flag(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}
fn f(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.)
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// A length in the page's CSS pixels. The window's rem is 16 of them times
/// `scale=`, so the option grows the whole layout, as the page's transform
/// does, and not only its text.
fn u(v: f32) -> Rems {
    rems(v / 16.)
}

// ---- the view --------------------------------------------------------------

/// Where the user dragged an overlay to. The shell saves it and reopens the
/// window there: neither a layer surface nor an override-redirect popup can
/// be moved by the window manager, or by GPUI once it exists.
pub struct Moved(pub Geometry);

impl EventEmitter<Moved> for OverlayView {}

/// The height the overlay fitted itself to, for the placement map in
/// Settings to draw it at its real size.
pub struct Fitted(pub f32);

impl EventEmitter<Fitted> for OverlayView {}

/// Movement under this is a click, not a drag.
const DRAG_SLOP: f32 = 4.;

pub struct OverlayView {
    /// What it was opened with, for the shell to tell what changed.
    pub saved: Saved,
    opts: Options,
    snap: Option<Arc<Value>>,
    /// When the snapshot arrived, so buff timers count down between pushes,
    /// as the page's one-second tick does.
    at: Instant,
    /// The daemon is gone; the page shows "Reconnecting…".
    lost: bool,
    /// What the page polls for, each at the page's own interval, and only
    /// while its panel is shown: `/api/charm`, `/api/incoming`, `/api/sky`,
    /// `/api/panels` and `/api/session`.
    charm: Option<Value>,
    incoming: Option<Value>,
    sky: Option<Value>,
    /// `/api/questlines/here`: what the quest lines want from this zone.
    collect: Option<Value>,
    apps: Vec<Value>,
    session: Option<Value>,
    dps: Dps,
    /// Seconds since the overlay opened, to space the polls.
    ticks: u64,
    /// More panels than the screen has room for; the bottom edge says so.
    clipped: bool,
    /// A drag in progress: where the button went down, and where the
    /// pointer is now, in the window's coordinates.
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    api: Option<crate::api::Api>,
    /// Alerts that fired lately, newest first, with when they arrived. Shown
    /// above the panels for [`BANNER_FOR`]: an alert is heard, and now also
    /// seen where the eye already is.
    banners: Vec<(Instant, String, String)>,
    /// Countdowns started by alerts that carry a timer: (rule id, name,
    /// started, seconds). One per rule; firing again restarts it.
    timers: Vec<(String, String, Instant, u32)>,
    _tick: Task<()>,
    /// Redraws the timer bars five times a second, so they glide rather
    /// than step, while a timer panel is shown.
    _glide: Task<()>,
    /// Where each timer ends, held steady between snapshots.
    ends: crate::steady::Ends,
    /// Floating combat text in flight, and the last sequence taken from a
    /// snapshot (`None` until the first, which only sets the start).
    floats: Vec<Float>,
    float_seen: Option<u64>,
}

/// One number on its way up the combat-text panel.
struct Float {
    born: Instant,
    seq: u64,
    kind: String,
    amount: f64,
    crit: bool,
}

/// How long a number takes to rise and fade (the page's `--fct-life`).
const FLOAT_FOR: Duration = Duration::from_millis(1800);
/// The combat-text panel's height, in the page's pixels.
const FLOAT_HEIGHT: f32 = 120.;
/// At most this many in flight; a burst keeps its newest.
const FLOATS_MAX: usize = 24;

/// The combat text in `snap` newer than `seen`, oldest first, and the new
/// `seen`. The first snapshot only sets where to start, so opening the
/// overlay mid-fight replays nothing; a sequence that went backwards is a
/// restarted daemon, and starts again from its number.
fn fresh_floats(seen: Option<u64>, snap: &Value) -> (Vec<Value>, Option<u64>) {
    let Some(top) = snap.get("combat_seq").and_then(Value::as_u64) else {
        return (Vec::new(), seen);
    };
    match seen {
        Some(seen) if top >= seen => {
            let new = snap
                .get("combat_text")
                .and_then(Value::as_array)
                .map(|a| a.as_slice())
                .unwrap_or_default()
                .iter()
                .filter(|c| {
                    c.get("seq")
                        .and_then(Value::as_u64)
                        .is_some_and(|q| q > seen)
                })
                .cloned()
                .collect();
            (new, Some(top))
        }
        _ => (Vec::new(), Some(top)),
    }
}

/// How long an alert's banner stays up.
const BANNER_FOR: Duration = Duration::from_secs(8);
/// At most this many at once; a burst shows its newest.
const BANNERS_MAX: usize = 3;

/// Damage per log-second for the dps panel (`renderDps`): the difference
/// between successive snapshots' running totals, put in the second the log
/// reported it. On the log clock, so a backlog caught up in one instant is
/// not read as a burst.
#[derive(Default)]
struct Dps {
    fight: Option<u64>,
    prev: Option<f64>,
    per_second: std::collections::BTreeMap<i64, f64>,
}

const DPS_ROLL: i64 = 10;
const DPS_SPARK: i64 = 60;

impl Dps {
    fn on_snapshot(&mut self, now: Option<i64>, enc: Option<&Value>) {
        let (Some(now), Some(enc)) = (now, enc) else {
            return;
        };
        let id = enc.get("id").and_then(Value::as_u64);
        // A new fight starts a new history.
        if id != self.fight {
            *self = Dps {
                fight: id,
                ..Default::default()
            };
        }
        let total = f(enc, "your_damage");
        if let Some(prev) = self.prev
            && total > prev
        {
            *self.per_second.entry(now).or_default() += total - prev;
        }
        self.prev = Some(total);
        self.per_second.retain(|t, _| now - t <= DPS_SPARK);
    }

    /// The last minute, a bucket a second, idle seconds as real zeroes.
    fn buckets(&self, now: i64) -> Vec<f64> {
        (now - DPS_SPARK + 1..=now)
            .map(|t| self.per_second.get(&t).copied().unwrap_or(0.))
            .collect()
    }
}

/// How long a meter row stays at full strength once it goes quiet, how long
/// it then takes to fade, and how far (`STALE_*` in the page).
const STALE_AFTER: f64 = 8.;
const STALE_FADE: f64 = 22.;
const STALE_FLOOR: f64 = 0.34;

impl OverlayView {
    pub fn new(saved: Saved, cx: &mut Context<Self>) -> Self {
        let opts = Options::parse(&saved.options);
        // The page's one-second tick for buff timers, and the charm poll.
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(()) = this.update(cx, |v, cx| {
                    v.poll(cx);
                    v.banners.retain(|(at, _, _)| at.elapsed() < BANNER_FOR);
                    v.timers
                        .retain(|(_, _, at, secs)| at.elapsed().as_secs_f64() < *secs as f64);
                    v.ticks += 1;
                    cx.notify();
                }) else {
                    break;
                };
            }
        });
        let glide = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let Ok(()) = this.update(cx, |v, cx| {
                    if ["buffs", "debuffs", "others", "class"]
                        .iter()
                        .any(|p| v.opts.has(p))
                    {
                        cx.notify();
                    }
                }) else {
                    break;
                };
            }
        });
        OverlayView {
            saved,
            opts,
            snap: None,
            at: Instant::now(),
            lost: false,
            charm: None,
            incoming: None,
            sky: None,
            collect: None,
            apps: Vec::new(),
            session: None,
            dps: Dps::default(),
            ticks: 0,
            clipped: false,
            drag: None,
            api: None,
            banners: Vec::new(),
            timers: Vec::new(),
            _tick: tick,
            _glide: glide,
            ends: Default::default(),
            floats: Vec::new(),
            float_seen: None,
        }
    }

    pub fn set_api(&mut self, api: Option<crate::api::Api>, cx: &mut Context<Self>) {
        self.lost = api.is_none();
        self.api = api;
        cx.notify();
    }

    pub fn on_snapshot(&mut self, snap: Arc<Value>, cx: &mut Context<Self>) {
        if self.opts.has("dps") {
            // Not under a scope: a session has no "now".
            let enc = if self.opts.scope.is_some() {
                None
            } else {
                snap.get("current").filter(|c| !c.is_null())
            };
            self.dps
                .on_snapshot(snap.get("log_time").and_then(Value::as_i64), enc);
        }
        if self.opts.has("fct") {
            let (new, seen) = fresh_floats(self.float_seen, &snap);
            self.float_seen = seen;
            let now = Instant::now();
            self.floats.extend(new.iter().map(|c| Float {
                born: now,
                seq: c.get("seq").and_then(Value::as_u64).unwrap_or(0),
                kind: s(c, "kind").to_string(),
                amount: f(c, "amount"),
                crit: flag(c, "crit"),
            }));
            let over = self.floats.len().saturating_sub(FLOATS_MAX);
            self.floats.drain(..over);
        }
        self.snap = Some(snap);
        self.at = Instant::now();
        self.lost = false;
        cx.notify();
    }

    /// Alerts that have just fired, from the shell, which has already played
    /// them.
    pub fn on_alerts(&mut self, fires: &[norrlog_api::AlertFire], cx: &mut Context<Self>) {
        if fires.is_empty() || !self.opts.alerts {
            return;
        }
        for f in fires {
            self.banners
                .insert(0, (Instant::now(), f.name.clone(), f.detail.clone()));
            if f.timer > 0 {
                self.timers.retain(|(id, ..)| *id != f.rule_id);
                self.timers
                    .push((f.rule_id.clone(), f.name.clone(), Instant::now(), f.timer));
            }
        }
        self.banners.truncate(BANNERS_MAX);
        cx.notify();
    }

    /// New options from Settings.
    pub fn set_options(&mut self, options: String, cx: &mut Context<Self>) {
        self.opts = Options::parse(&options);
        self.saved.options = options;
        if !self.opts.alerts {
            self.banners.clear();
            self.timers.clear();
        }
        // A panel that polls starts at once, not on its interval.
        self.ticks = 0;
        cx.notify();
    }

    /// The page's polls, on its intervals: charm every second, incoming
    /// and the session every two, other apps' panels every five, Sky every
    /// twenty. Each starts on the first tick.
    fn poll(&mut self, cx: &mut Context<Self>) {
        let n = self.ticks;
        let o = &self.opts;
        if o.has("charm") {
            self.fetch("/api/charm".into(), cx, |me, v| me.charm = Some(v));
        }
        if o.has("incoming") && n.is_multiple_of(2) {
            // The fight in progress, or nothing: between fights the panel
            // hides rather than show a dead one.
            match self
                .snap
                .as_ref()
                .and_then(|s| s.get("current"))
                .and_then(|c| c.get("id"))
                .and_then(Value::as_u64)
            {
                Some(id) => self.fetch(format!("/api/incoming?encounter={id}"), cx, |me, v| {
                    me.incoming = Some(v)
                }),
                None => self.incoming = None,
            }
        }
        if let Some(scope) = o.scope.clone()
            && n.is_multiple_of(2)
        {
            self.fetch(format!("/api/session?scope={scope}"), cx, |me, v| {
                me.session = Some(v)
            });
        }
        if o.has("apps") && n.is_multiple_of(5) {
            self.fetch("/api/panels".into(), cx, |me, v| {
                me.apps = v
                    .get("panels")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            });
        }
        if o.has("collect") && n.is_multiple_of(10) {
            self.fetch("/api/questlines/here".into(), cx, |me, v| {
                me.collect = Some(v)
            });
        }
        if o.has("sky") && n.is_multiple_of(20) && crate::features::sky_tracked() {
            self.fetch("/api/sky".into(), cx, |me, v| me.sky = Some(v));
        }
    }

    /// A GET whose answer `put` keeps. A failure is silent, as in the page:
    /// the last answer stands until the next tick.
    fn fetch(
        &self,
        path: String,
        cx: &mut Context<Self>,
        put: impl FnOnce(&mut Self, Value) + 'static,
    ) {
        let Some(api) = self.api.clone() else { return };
        cx.spawn(async move |this, cx| {
            if let Ok(v) = api.get::<Value>(path).await {
                let _ = this.update(cx, |me, cx| {
                    put(me, v);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Seconds since the snapshot, for timers counting down between pushes.
    fn elapsed(&self) -> f64 {
        self.at.elapsed().as_secs_f64()
    }
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(16. * self.opts.scale));
        self.floats.retain(|fl| fl.born.elapsed() < FLOAT_FOR);
        if !self.floats.is_empty() {
            window.request_animation_frame();
        }
        let me = cx.entity().downgrade();
        let col = div()
            .flex()
            .flex_col()
            .gap(u(6.))
            .w_full()
            .text_color(gpui::rgb(TEXT))
            .text_size(u(13.))
            .on_children_prepainted(move |children, window, cx| {
                let (over, height) = fit_height(children, window, cx);
                let _ = me.update(cx, |v, cx| {
                    if v.clipped != over {
                        v.clipped = over;
                        cx.notify();
                    }
                    if let Some(h) = height
                        && (v.saved.bounds.height - h).abs() > 4.
                    {
                        v.saved.bounds.height = h;
                        cx.emit(Fitted(h));
                    }
                });
            });
        let col = self.panels(col);
        let root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(col)
            .children(self.clipped.then(more_below));
        // With click-through on the mouse never reaches the window.
        if self.saved.click_through {
            return root;
        }
        root.cursor(if self.drag.is_some() {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .children(self.drag_hint())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|v, e: &MouseDownEvent, _, cx| {
                v.drag = Some((e.position, e.position));
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
            if let Some((_, at)) = v.drag.as_mut() {
                if e.pressed_button == Some(MouseButton::Left) {
                    *at = e.position;
                } else {
                    // The release happened somewhere we did not hear it.
                    v.drag = None;
                }
                cx.notify();
            }
        }))
        .on_mouse_up(MouseButton::Left, cx.listener(Self::drop_at))
        .on_mouse_up_out(MouseButton::Left, cx.listener(Self::drop_at))
    }
}

impl OverlayView {
    /// Where the window goes once the drag ends.
    fn dragged_to(&self) -> Option<Geometry> {
        let (from, to) = self.drag?;
        let (dx, dy) = (f32::from(to.x - from.x), f32::from(to.y - from.y));
        (dx.abs() >= DRAG_SLOP || dy.abs() >= DRAG_SLOP).then(|| Geometry {
            x: (self.saved.bounds.x + dx).round(),
            y: (self.saved.bounds.y + dy).round(),
            ..self.saved.bounds
        })
    }

    fn drop_at(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, at)) = self.drag.as_mut() {
            *at = e.position;
        }
        let to = self.dragged_to();
        self.drag = None;
        cx.notify();
        if let Some(g) = to {
            cx.emit(Moved(g));
        }
    }

    /// An outline and where the overlay will land, while it is dragged.
    fn drag_hint(&self) -> Option<Div> {
        let g = self.dragged_to()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .border_2()
                .border_color(rgba_of(ACCENT, 0.9))
                .rounded(u(6.))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .px(u(8.))
                        .py(u(4.))
                        .rounded(u(4.))
                        .bg(rgba_of(SCRIM, 0.92))
                        .text_color(gpui::rgb(ACCENT))
                        .child(format!("release to move to {}, {}", g.x, g.y)),
                ),
        )
    }

    /// The panels, in the page's order, then the status line. Alerts that
    /// fired lately go first, above everything.
    fn panels(&self, mut col: Div) -> Div {
        col = col.children(
            self.banners
                .iter()
                .map(|(_, name, detail)| banner(name, detail)),
        );
        // Alert countdowns, soonest out first, beneath the banners that
        // started them.
        let mut timers: Vec<(f64, &str, u32)> = self
            .timers
            .iter()
            .map(|(_, name, at, secs)| {
                (
                    (*secs as f64 - at.elapsed().as_secs_f64()).max(0.),
                    name.as_str(),
                    *secs,
                )
            })
            .collect();
        timers.sort_by(|a, b| a.0.total_cmp(&b.0));
        if !timers.is_empty() {
            col = col.child(panel(
                "Timers".into(),
                None,
                false,
                timers
                    .into_iter()
                    .map(|(left, name, secs)| {
                        bar_row(
                            div().text_color(gpui::rgb(ACCENT)).child(name.to_string()),
                            vec![(dur(left.ceil()), TEXT)],
                            left / secs.max(1) as f64,
                            rgba_of(ACCENT, 0.35),
                            1.,
                        )
                        .into_any_element()
                    })
                    .collect(),
            ));
        }
        let o = &self.opts;
        let Some(snap) = self.snap.clone() else {
            // "Connecting…", with nothing else drawn yet.
            if o.has("meter") {
                col = col.child(panel("Connecting…".into(), None, true, vec![]));
            }
            return col.child(status(self.lost.then_some(RECONNECTING)));
        };
        let snap = &*snap;
        // The page's fixed order, whatever order `panels=` names them in.
        for p in [
            "meter", "xp", "heals", "taken", "motes", "dps", "outgoing", "incoming", "auras",
            "debuffs", "others", "buffs", "class", "fct", "charm", "apps", "sky", "collect",
        ] {
            // Motes and Sky are Legends'; live EverQuest has neither.
            if !o.has(p) || !crate::features::panel_shown(p) {
                continue;
            }
            let el = match p {
                "meter" => Some(self.meter(snap)),
                "xp" => self.xp(snap),
                "heals" => Some(self.metric(
                    snap,
                    "Healing",
                    "healing",
                    Some("hps"),
                    "heal_share",
                    "No healing yet",
                )),
                "taken" => Some(self.metric(
                    snap,
                    "Damage taken",
                    "damage_taken",
                    None,
                    "taken_share",
                    "No damage taken",
                )),
                "motes" => Some(self.motes(snap)),
                "auras" => Some(self.auras(snap)),
                "debuffs" => Some(self.debuffs(snap)),
                "others" => Some(self.others(snap)),
                "fct" => Some(self.combat_text()),
                "buffs" => Some(self.buffs(snap)),
                "class" => self.class_panel(snap),
                "charm" => self.charm_panel(),
                "dps" => self.dps_panel(snap),
                "outgoing" => self.outgoing(snap),
                "incoming" => self.incoming_panel(),
                "apps" => self.app_panels(),
                "sky" => self.sky_panel(),
                "collect" => self.collect_panel(),
                _ => None,
            };
            if let Some(el) = el {
                col = col.child(el);
            }
        }
        let live = snap.get("live").and_then(Value::as_bool) != Some(false);
        col.child(status(if self.lost {
            Some(RECONNECTING)
        } else if !live {
            Some(READING)
        } else {
            None
        }))
    }
}

#[cfg(test)]
mod tests;
