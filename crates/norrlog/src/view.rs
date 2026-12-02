//! The shell: header, navigation and the frame each tab draws into.
//!
//! Every tab is ported. One the app does not know says so, which only a
//! stale saved tab id can reach.

use crate::daemon::Msg;
use crate::state::{Rect, State};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::v_flex;
use norrlog_api::Hello;
use serde_json::Value;
use std::sync::Arc;

/// Nav order: (id, label).
pub const TABS: &[(&str, &str)] = &[
    ("dashboard", "Dashboard"),
    ("encounters", "Encounters"),
    ("loot", "Loot"),
    ("experience", "Experience"),
    ("tradeskills", "Tradeskills"),
    ("forage", "Forage"),
    ("bestiary", "Bestiary"),
    ("quests", "Quest Tracker"),
    ("tells", "Tells"),
    ("packets", "Collector"),
    ("search", "Search"),
    ("alerts", "Alerts"),
    ("character", "Character"),
];

enum Link {
    Attaching,
    Attached {
        hello: Box<Hello>,
        started: bool,
    },
    Lost(String),
    /// The daemon is on its initial parse, this far through.
    Reading(norrlog_api::ParseProgress),
    /// No log chosen yet, so no daemon: the first run.
    Unset,
}

impl Link {
    /// Nothing to talk to, for whatever reason.
    fn down(&self) -> bool {
        matches!(self, Link::Lost(_) | Link::Unset)
    }

    /// Kept through the re-attach the daemon thread announces before each
    /// ask, so the progress does not flicker to "connecting" every second.
    fn holds(&self) -> bool {
        self.down() || matches!(self, Link::Reading(_))
    }
}

pub struct Shell {
    link: Link,
    rt: tokio::runtime::Handle,
    encounters: Entity<crate::encounters::EncountersView>,
    loot: Entity<crate::loot::LootView>,
    classes: Entity<crate::classes::ClassesView>,
    character: Entity<crate::character::CharacterView>,
    experience: Entity<crate::experience::ExperienceView>,
    tradeskills: Entity<crate::tradeskills::TradeskillsView>,
    forage: Entity<crate::forage::ForageView>,
    bestiary: Entity<crate::bestiary::BestiaryView>,
    sky: Entity<crate::sky::SkyView>,
    questlines: Entity<crate::questlines::QuestlineView>,
    achievements: Entity<crate::achievements::AchievementsView>,
    /// The Quest Tracker's section: "lines" or "sky".
    quest_section: &'static str,
    tells: Entity<crate::tells::TellsView>,
    packets: Entity<crate::packets::PacketsView>,
    search: Entity<crate::search::SearchView>,
    alerts: Entity<crate::alerts::AlertsView>,
    settings: Entity<crate::settings::SettingsView>,
    dashboard: Entity<crate::dashboard::DashboardView>,
    /// A newer release, when there is one; see `update`.
    update: Entity<crate::update::UpdateBar>,
    tab: &'static str,
    /// The tab Settings closes back to; Settings opens from the File menu,
    /// not the nav.
    back: &'static str,
    snapshot: Option<Arc<Value>>,
    /// The daemon, once attached, for an overlay opened later.
    api: Option<crate::api::Api>,
    /// The overlay windows that are open.
    overlays: Vec<(
        crate::overlay::Kind,
        AnyWindowHandle,
        Entity<crate::overlay::OverlayView>,
    )>,
    state: State,
    _tasks: Vec<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Shell {
    pub fn new(
        mut rx: crate::daemon::Inbox,
        rt: tokio::runtime::Handle,
        state: State,
        restart: crate::settings::Restart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some(msg) = rx.recv().await {
                if this
                    .update_in(cx, |v, window, cx| v.on_msg(msg, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        // Where the window is, remembered as it moves rather than on close:
        // a window killed with the session never gets to say goodbye.
        let mut subs =
            vec![cx.observe_window_bounds(window, |v, window, _| v.remember_bounds(window))];
        // Classes is a section of Character now, and Sky of the Quest
        // Tracker.
        let saved = match state.tab.as_str() {
            "classes" => "character",
            "sky" => "quests",
            t => t,
        };
        let tab = TABS
            .iter()
            .find(|t| t.0 == saved)
            .map(|t| t.0)
            .unwrap_or("dashboard");
        let encounters = cx.new(|cx| crate::encounters::EncountersView::new(window, cx));
        let loot = cx.new(|cx| crate::loot::LootView::new(window, cx));
        let classes = cx.new(|_| crate::classes::ClassesView::new());
        let character = cx.new(|_| crate::character::CharacterView::new(classes.clone()));
        let experience = cx.new(|_| crate::experience::ExperienceView::new());
        let tradeskills = cx.new(|_| crate::tradeskills::TradeskillsView::new());
        let forage = cx.new(|_| crate::forage::ForageView::new());
        let bestiary = cx.new(|cx| crate::bestiary::BestiaryView::new(window, cx));
        let sky = cx.new(crate::sky::SkyView::new);
        let questlines = cx.new(crate::questlines::QuestlineView::new);
        let achievements = cx.new(|cx| crate::achievements::AchievementsView::new(window, cx));
        let dashboard = cx.new(crate::dashboard::DashboardView::new);
        // The dashboard's Sky bars follow the Quest Tracker's own loads.
        subs.push(
            cx.subscribe(&sky, |v: &mut Self, _, e: &crate::sky::SkyLoaded, cx| {
                let r = e.0.clone();
                v.dashboard.update(cx, |d, cx| d.set_sky(r, cx));
            }),
        );
        let tells = cx.new(|_| crate::tells::TellsView::new());
        let packets = cx.new(crate::packets::PacketsView::new);
        let search = cx.new(|cx| crate::search::SearchView::new(window, cx));
        let alerts = cx.new(|cx| crate::alerts::AlertsView::new(window, cx));
        let settings = cx.new(|cx| crate::settings::SettingsView::new(restart, window, cx));
        // Turning Plane of Sky tracking on or off redraws what shows it:
        // both are drawn cached, so nothing else would.
        subs.push(cx.subscribe(
            &settings,
            |v: &mut Self, _, _: &crate::settings::QuestsChanged, cx| {
                v.sky.update(cx, |_, cx| cx.notify());
                v.dashboard.update(cx, |d, cx| d.sky_toggled(cx));
            },
        ));
        let update = cx.new(|_| crate::update::UpdateBar::new());
        subs.push(cx.subscribe(
            &settings,
            |v: &mut Self, _, _: &crate::settings::CheckUpdates, cx| {
                v.update.update(cx, |u, cx| u.check(true, cx));
            },
        ));
        let controls = settings.read(cx).overlay.clone();
        subs.push(cx.subscribe(
            &controls,
            |v: &mut Self, _, e: &crate::overlay_settings::OverlayRequest, cx| match e {
                crate::overlay_settings::OverlayRequest::Toggle(kind) => {
                    v.toggle_overlay(*kind, cx)
                }
                crate::overlay_settings::OverlayRequest::Apply(kind, saved) => {
                    v.apply_overlay(*kind, saved.clone(), cx)
                }
            },
        ));
        Shell {
            link: Link::Attaching,
            rt,
            encounters,
            loot,
            classes,
            character,
            experience,
            tradeskills,
            forage,
            bestiary,
            sky,
            questlines,
            achievements,
            quest_section: "lines",
            back: "dashboard",
            tells,
            packets,
            search,
            alerts,
            settings,
            dashboard,
            update,
            tab,
            snapshot: None,
            api: None,
            overlays: Vec::new(),
            state,
            _tasks: vec![task],
            _subs: subs,
        }
    }

    fn on_msg(&mut self, msg: Msg, window: &mut Window, cx: &mut Context<Self>) {
        match msg {
            Msg::Attaching => {
                if !self.link.holds() {
                    self.link = Link::Attaching;
                }
            }
            Msg::Attached {
                hello,
                started,
                client,
            } => {
                crate::features::set(hello.features.clone());
                crate::features::set_collect(hello.collect);
                // A tab this game does not have (the Quest Tracker, for live
                // EverQuest)
                // gives way to the Dashboard.
                if crate::features::of_tab(self.tab).is_some_and(|f| !crate::features::has(f)) {
                    self.tab = "dashboard";
                }
                self.link = Link::Attached { hello, started };
                let api = crate::api::Api {
                    rt: self.rt.clone(),
                    client: *client,
                };
                self.api = Some(api.clone());
                self.update.update(cx, |u, cx| u.attached(api.clone(), cx));
                let base = api.base();
                let controls = self.settings.read(cx).overlay.clone();
                controls.update(cx, |c, cx| c.set_base(Some(base), cx));
                for (_, _, o) in &self.overlays {
                    o.update(cx, |v, cx| v.set_api(Some(api.clone()), cx));
                }
                let open = self.tab;
                self.encounters.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    if open == "encounters" {
                        v.load(false, cx);
                    }
                });
                self.character
                    .update(cx, |v, cx| v.set_api(Some(api.clone()), cx));
                self.experience.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    if open == "experience" {
                        v.show(window, cx);
                    }
                });
                self.tradeskills.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    if open == "tradeskills" {
                        v.load(cx);
                    }
                });
                self.forage.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    if open == "forage" {
                        v.load(cx);
                    }
                });
                self.bestiary.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    if open == "bestiary" {
                        v.load(cx);
                    }
                });
                self.alerts.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    // A fresh attach loads the tab afresh if it is open.
                    v.set_visible(false, cx);
                    v.set_visible(open == "alerts", cx);
                });
                self.dashboard
                    .update(cx, |v, cx| v.set_api(Some(api.clone()), cx));
                self.settings.update(cx, |v, cx| {
                    v.set_visible(open == "settings", cx);
                    v.set_api(Some(api.clone()), cx);
                });
                self.search
                    .update(cx, |v, cx| v.set_api(Some(api.clone()), cx));
                self.tells.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    if open == "tells" {
                        v.load(cx);
                    }
                });
                self.packets.update(cx, |v, cx| {
                    v.set_visible(open == "packets", cx);
                    v.set_api(Some(api.clone()), cx);
                });
                self.sky.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    if open == "quests" {
                        v.load(false, cx);
                    }
                });
                self.questlines.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                    if open == "quests" {
                        v.load(cx);
                    }
                });
                self.achievements.update(cx, |v, cx| {
                    v.set_api(Some(api.clone()), cx);
                });
                self.loot.update(cx, |v, cx| {
                    v.set_api(Some(api), cx);
                    if open == "loot" {
                        v.load_open(cx);
                    }
                });
            }
            Msg::Snapshot(s) => {
                // The id of the newest *closed* fight: `totals.encounters`
                // counts the one in progress too, and so moves at the wrong
                // moment.
                let newest = s
                    .get("recent")
                    .and_then(|r| r.get(0))
                    .and_then(|e| e.get("id"))
                    .and_then(Value::as_u64);
                let visible = self.tab == "encounters";
                self.encounters
                    .update(cx, |v, cx| v.newest_closed(newest, visible, cx));
                let totals = s.get("totals");
                let played = totals
                    .and_then(|t| t.get("played_seconds"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let sessions = totals
                    .and_then(|t| t.get("sessions"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let loot_open = self.tab == "loot";
                self.loot
                    .update(cx, |v, cx| v.on_snapshot(loot_open, played, sessions, cx));
                // Every push, whichever tab is open, as renderSnapshot does.
                let classes = s
                    .get("classes")
                    .and_then(|c| serde_json::from_value(c.clone()).ok())
                    .unwrap_or_default();
                self.classes.update(cx, |v, cx| v.on_snapshot(classes, cx));
                let totals = s
                    .get("totals")
                    .and_then(|t| serde_json::from_value(t.clone()).ok());
                self.character.update(cx, |v, cx| v.on_snapshot(totals, cx));
                let experience_open = self.tab == "experience";
                self.experience
                    .update(cx, |v, cx| v.on_snapshot(experience_open, window, cx));
                let tradeskills_open = self.tab == "tradeskills";
                self.tradeskills
                    .update(cx, |v, cx| v.on_snapshot(tradeskills_open, cx));
                let forage_open = self.tab == "forage";
                self.forage
                    .update(cx, |v, cx| v.on_snapshot(forage_open, cx));
                let bestiary_open = self.tab == "bestiary";
                self.bestiary
                    .update(cx, |v, cx| v.on_snapshot(bestiary_open, cx));
                let sky_open = self.tab == "quests" && self.quest_section() == "sky";
                self.sky.update(cx, |v, cx| v.on_snapshot(sky_open, cx));
                let lines_open = self.tab == "quests" && self.quest_section() == "lines";
                self.questlines
                    .update(cx, |v, cx| v.on_snapshot(lines_open, cx));
                let ach_open = self.tab == "quests" && self.quest_section() == "achievements";
                self.achievements
                    .update(cx, |v, cx| v.on_snapshot(ach_open, cx));
                let current = s
                    .get("current")
                    .filter(|c| !c.is_null())
                    .and_then(|c| serde_json::from_value(c.clone()).ok());
                let on_others = s
                    .get("on_others")
                    .and_then(|o| serde_json::from_value(o.clone()).ok())
                    .unwrap_or_default();
                let class_panel = s
                    .get("class_panel")
                    .filter(|p| !p.is_null())
                    .and_then(|p| serde_json::from_value(p.clone()).ok());
                self.dashboard.update(cx, |v, cx| {
                    v.on_snapshot(current, on_others, class_panel, cx)
                });
                // Every snapshot, whichever tab is open: alerts are heard.
                let fires = s
                    .get("alerts")
                    .and_then(|a| serde_json::from_value(a.clone()).ok())
                    .unwrap_or_default();
                let seq = s.get("alert_seq").and_then(Value::as_u64).unwrap_or(0);
                let fresh = self.alerts.update(cx, |v, cx| v.on_fires(fires, seq, cx));
                let tells_open = self.tab == "tells";
                self.tells.update(cx, |v, cx| v.on_snapshot(tells_open, cx));
                for (kind, _, o) in &self.overlays {
                    o.update(cx, |v, cx| {
                        // Alerts on the main overlay, where the eye already
                        // is in game; the charm window has one job.
                        if *kind == crate::overlay::Kind::Main {
                            v.on_alerts(&fresh, cx);
                        }
                        v.on_snapshot(s.clone(), cx)
                    });
                }
                self.snapshot = Some(s);
            }
            Msg::Unset | Msg::Lost(_) | Msg::Reading(_) => {
                self.link = match msg {
                    Msg::Reading(p) => Link::Reading(p),
                    Msg::Lost(why) => {
                        eprintln!("[norrlog] lost the daemon: {why}");
                        Link::Lost(why)
                    }
                    _ => {
                        // The first run: Settings is the only useful place.
                        if !matches!(self.link, Link::Unset) {
                            self.select("settings", window, cx);
                        }
                        Link::Unset
                    }
                };
                self.snapshot = None;
                self.api = None;
                for (_, _, o) in &self.overlays {
                    o.update(cx, |v, cx| v.set_api(None, cx));
                }
                self.encounters.update(cx, |v, cx| v.set_api(None, cx));
                self.loot.update(cx, |v, cx| v.set_api(None, cx));
                self.character.update(cx, |v, cx| v.set_api(None, cx));
                self.experience.update(cx, |v, cx| v.set_api(None, cx));
                self.tradeskills.update(cx, |v, cx| v.set_api(None, cx));
                self.forage.update(cx, |v, cx| v.set_api(None, cx));
                self.bestiary.update(cx, |v, cx| v.set_api(None, cx));
                self.sky.update(cx, |v, cx| v.set_api(None, cx));
                self.questlines.update(cx, |v, cx| v.set_api(None, cx));
                self.achievements.update(cx, |v, cx| v.set_api(None, cx));
                self.tells.update(cx, |v, cx| v.set_api(None, cx));
                self.packets.update(cx, |v, cx| v.set_api(None, cx));
                self.search.update(cx, |v, cx| v.set_api(None, cx));
                self.alerts.update(cx, |v, cx| v.set_api(None, cx));
                self.settings.update(cx, |v, cx| v.set_api(None, cx));
                if matches!(self.link, Link::Unset) {
                    self.settings.update(cx, |v, cx| v.set_unset(cx));
                }
                self.dashboard.update(cx, |v, cx| v.set_api(None, cx));
            }
        }
        cx.notify();
    }

    fn remember_bounds(&mut self, window: &Window) {
        let (b, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
        };
        let r = Rect {
            x: b.origin.x.into(),
            y: b.origin.y.into(),
            w: b.size.width.into(),
            h: b.size.height.into(),
        };
        if self.state.bounds != Some(r) || self.state.maximized != maximized {
            self.state.bounds = Some(r);
            self.state.maximized = maximized;
            self.state.save();
        }
    }

    fn select(&mut self, tab: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if tab == "settings" && self.tab != "settings" {
            self.back = self.tab;
        }
        self.tab = tab;
        // As the renderer does: opening a tab fetches it afresh.
        if tab == "encounters" {
            self.encounters.update(cx, |v, cx| v.load(false, cx));
        }
        // All, whichever subtab is showing.
        if tab == "loot" {
            self.loot.update(cx, |v, cx| v.load_open(cx));
        }
        if tab == "experience" {
            self.experience.update(cx, |v, cx| v.show(window, cx));
        }
        if tab == "tradeskills" {
            self.tradeskills.update(cx, |v, cx| v.load(cx));
        }
        if tab == "bestiary" {
            self.bestiary.update(cx, |v, cx| v.load(cx));
        }
        if tab == "forage" {
            self.forage.update(cx, |v, cx| v.load(cx));
        }
        self.alerts
            .update(cx, |v, cx| v.set_visible(tab == "alerts", cx));
        self.packets
            .update(cx, |v, cx| v.set_visible(tab == "packets", cx));
        self.settings
            .update(cx, |v, cx| v.set_visible(tab == "settings", cx));
        if tab == "tells" {
            self.tells.update(cx, |v, cx| v.load(cx));
        }
        if tab == "quests" {
            match self.quest_section() {
                "sky" => self.sky.update(cx, |v, cx| v.load(false, cx)),
                "achievements" => self.achievements.update(cx, |v, cx| v.load(cx)),
                _ => self.questlines.update(cx, |v, cx| v.load(cx)),
            }
        }
        // Settings is not a place to come back to on the next start.
        if tab != "settings" {
            self.state.tab = tab.to_string();
            self.state.save();
        }
        cx.notify();
    }

    /// Open an overlay, or close it if it is open.
    pub fn toggle_overlay(&mut self, kind: crate::overlay::Kind, cx: &mut Context<Self>) {
        if let Some(i) = self.overlays.iter().position(|(k, _, _)| *k == kind) {
            let (_, h, _) = self.overlays.remove(i);
            let _ = h.update(cx, |_, window, _| window.remove_window());
        } else if let Some((h, v)) = crate::overlay::open(kind, self.api.clone(), cx) {
            if let Some(s) = self.snapshot.clone() {
                v.update(cx, |v, cx| v.on_snapshot(s, cx));
            }
            // Dragged with click-through off: save where it was dropped,
            // and reopen it there.
            cx.subscribe(&v, move |shell, v, e: &crate::overlay::Moved, cx| {
                let mut saved = v.read(cx).saved.clone();
                saved.bounds = e.0;
                if let Err(err) = saved.save(kind) {
                    eprintln!("[norrlog] overlay: could not save its position: {err}");
                }
                shell.apply_overlay(kind, saved, cx);
            })
            .detach();
            cx.subscribe(&v, move |shell, _, e: &crate::overlay::Fitted, cx| {
                let controls = shell.settings.read(cx).overlay.clone();
                controls.update(cx, |c, cx| c.set_height(kind, e.0, cx));
            })
            .detach();
            self.overlays.push((kind, h, v));
        }
        let opened = self
            .overlays
            .iter()
            .find(|(k, _, _)| *k == kind)
            .map(|(_, _, v)| v.read(cx).saved.clone());
        let controls = self.settings.read(cx).overlay.clone();
        controls.update(cx, |c, cx| c.set_open(kind, opened.is_some(), opened, cx));
        cx.notify();
    }

    /// New settings for an overlay. Options apply in place; a move, or a
    /// change to click-through, reopens the window, as Electron rebuilt it.
    fn apply_overlay(
        &mut self,
        kind: crate::overlay::Kind,
        saved: crate::overlay::Saved,
        cx: &mut Context<Self>,
    ) {
        let Some((_, _, v)) = self.overlays.iter().find(|(k, _, _)| *k == kind) else {
            return;
        };
        let was = v.read(cx).saved.clone();
        if was.bounds.x != saved.bounds.x
            || was.bounds.y != saved.bounds.y
            || was.bounds.width != saved.bounds.width
            || was.click_through != saved.click_through
        {
            self.toggle_overlay(kind, cx);
            self.toggle_overlay(kind, cx);
        } else {
            v.update(cx, |v, cx| v.set_options(saved.options, cx));
        }
    }

    pub fn overlay_open(&self, kind: crate::overlay::Kind) -> bool {
        self.overlays.iter().any(|(k, _, _)| *k == kind)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let s = self.snapshot.as_deref();
        let mut pills = div().flex().flex_row().items_center().gap_2().ml_auto();
        let str_of = |k: &str| {
            s.and_then(|s| s.get(k))
                .and_then(Value::as_str)
                .unwrap_or("")
        };
        let character = match (
            str_of("player"),
            s.and_then(|s| s.get("level")).and_then(Value::as_i64),
        ) {
            ("", _) => "—".to_string(),
            (p, Some(l)) => format!("{p} · lvl {l}"),
            (p, None) => p.to_string(),
        };
        pills = pills.child(pill(character, TEXT, BORDER));
        let classes: Vec<&str> = s
            .and_then(|s| s.get("classes"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|c| c.get("abbrev").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        if !classes.is_empty() {
            pills = pills.child(pill(classes.join("/"), YOU, YOU));
        }
        if !str_of("zone").is_empty() {
            pills = pills.child(pill(str_of("zone").to_string(), TEXT, BORDER));
        }
        let missing = s
            .and_then(|s| s.get("log_missing"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (status, color): (String, u32) = match (
            &self.link,
            s.and_then(|s| s.get("live")).and_then(Value::as_bool),
        ) {
            (Link::Attached { .. }, _) if missing => ("waiting for the log".into(), WARN),
            (Link::Attached { .. }, Some(true)) => ("following live".into(), HEAL),
            (Link::Attached { .. }, Some(false)) => ("parsing…".into(), MUTED),
            (Link::Attached { .. }, None) | (Link::Attaching, _) => ("connecting".into(), WARN),
            (Link::Reading(p), _) => (format!("reading log {}%", p.percent()), WARN),
            (Link::Lost(_), _) => ("offline".into(), ENEMY),
            (Link::Unset, _) => ("no log chosen".into(), MUTED),
        };
        pills = pills.child(pill(status, color, color));
        let on = self.overlay_open(crate::overlay::Kind::Main);
        pills = pills.child(
            div()
                .id("overlay-toggle")
                .cursor_pointer()
                .child(pill(
                    if on { "overlay on" } else { "overlay" },
                    if on { ACCENT } else { MUTED },
                    if on { ACCENT } else { BORDER },
                ))
                .on_click(
                    cx.listener(|v, _, _, cx| v.toggle_overlay(crate::overlay::Kind::Main, cx)),
                ),
        );

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .py(px(8.))
            .bg(hex(PANEL))
            .border_b_1()
            .border_color(hex(BORDER))
            .child(self.render_file_menu(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap_2()
                    .child(div().font_weight(FontWeight::BOLD).child("Norrlog"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(hex(MUTED))
                            .child(match &self.link {
                                Link::Attached { hello, started } => format!(
                                    "norrlogd {} · port {}{}",
                                    hello.version,
                                    hello.port,
                                    if *started { " · started here" } else { "" }
                                ),
                                _ => String::new(),
                            }),
                    ),
            )
            .child(pills)
    }

    /// File: Settings and Quit. GPUI's native menu bar is macOS-only, so
    /// this is drawn in the header on every platform.
    fn render_file_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_component::Sizable as _;
        use gpui_component::button::{Button, ButtonVariants as _};
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let this = cx.entity().downgrade();
        Button::new("file-menu")
            .label("File")
            .small()
            .ghost()
            .dropdown_menu(move |menu, _, _| {
                let w = this.clone();
                menu.item(
                    PopupMenuItem::new("Settings…").on_click(move |_, window, cx| {
                        let _ = w.update(cx, |v, cx| v.select("settings", window, cx));
                    }),
                )
                .separator()
                .item(PopupMenuItem::new("Quit").on_click(|_, _, cx| cx.quit()))
            })
    }

    /// Settings, with a way back to the tab it was opened from.
    fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_component::button::{Button, ButtonVariants as _};
        use gpui_component::{Sizable as _, h_flex};
        v_flex()
            .size_full()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child("Settings"),
                    )
                    .child(div().flex_1())
                    // Nothing to go back to before a log is chosen.
                    .when(!matches!(self.link, Link::Unset), |d| {
                        d.child(
                            Button::new("settings-close")
                                .label("Close")
                                .small()
                                .ghost()
                                .on_click(
                                    cx.listener(|v, _, window, cx| v.select(v.back, window, cx)),
                                ),
                        )
                    }),
            )
            .child(
                div().flex_1().min_h_0().child(
                    self.settings
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            .into_any_element()
    }

    fn render_nav(&self, cx: &mut Context<Self>) -> Div {
        let mut nav = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .px_3()
            .bg(hex(PANEL))
            .border_b_1()
            .border_color(hex(BORDER));
        for &(id, label) in TABS {
            if crate::features::of_tab(id).is_some_and(|f| !crate::features::has(f)) {
                continue;
            }
            let on = self.tab == id;
            nav = nav.child(
                div()
                    .id(SharedString::from(format!("tab-{id}")))
                    .px(px(12.))
                    .py(px(8.))
                    .text_sm()
                    .cursor_pointer()
                    .border_b_2()
                    .border_color(if on { hex(ACCENT) } else { wash(ACCENT, 0.) })
                    .text_color(hex(if on { ACCENT } else { MUTED }))
                    .hover(|s| s.text_color(hex(if on { ACCENT } else { TEXT })))
                    .child(label)
                    .on_click(cx.listener(move |v, _, window, cx| v.select(id, window, cx))),
            );
        }
        nav
    }

    /// The Quest Tracker's section, with Plane of Sky only where it is
    /// tracked.
    /// Quest lines are live EverQuest's and Sky is Legends', so a game
    /// mostly has one; the picker is for a daemon too old to say which.
    fn quest_section(&self) -> &'static str {
        if self.quest_section == "achievements" {
            return "achievements";
        }
        match (
            crate::features::has("questlines"),
            crate::features::sky_tracked(),
        ) {
            (true, true) => self.quest_section,
            (false, true) => "sky",
            _ => "lines",
        }
    }

    /// Quest lines, and Plane of Sky beside them where it is tracked.
    fn render_quests(&self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_component::button::{Button, ButtonVariants};
        use gpui_component::{Sizable, h_flex};
        let section = self.quest_section();
        let body = match section {
            "sky" => self
                .sky
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "achievements" => self
                .achievements
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            _ => self
                .questlines
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
        };
        let pick = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .small()
                .when(section == id, |b| b.primary())
                .when(section != id, |b| b.ghost())
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.quest_section = id;
                    match id {
                        "sky" => v.sky.update(cx, |s, cx| s.load(false, cx)),
                        "achievements" => v.achievements.update(cx, |s, cx| s.load(cx)),
                        _ => v.questlines.update(cx, |s, cx| s.load(cx)),
                    }
                    cx.notify();
                }))
        };
        v_flex()
            .size_full()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .when(crate::features::has("questlines"), |d| {
                        d.child(pick("lines", "Quest lines", cx))
                    })
                    .when(crate::features::sky_tracked(), |d| {
                        d.child(pick("sky", "Plane of Sky", cx))
                    })
                    .child(pick("achievements", "Achievements", cx)),
            )
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        // Settings stays reachable without a daemon: a wrong path or port is
        // the likeliest reason there is none.
        if let Link::Lost(why) = &self.link
            && self.tab != "settings"
        {
            return notice("The daemon is not answering", why.clone()).into_any_element();
        }
        if let Link::Reading(p) = &self.link
            && self.tab != "settings"
        {
            return notice(
                "Reading your log",
                format!(
                    "{p}. Norrlog reads the whole log once when it starts, \
                     and shows everything the moment that is done. A long \
                     log takes a minute or so."
                ),
            )
            .into_any_element();
        }
        let missing = self
            .snapshot
            .as_ref()
            .and_then(|s| s.get("log_missing"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if missing && self.tab == "dashboard" {
            let log = match &self.link {
                Link::Attached { hello, .. } => hello.log.clone(),
                _ => String::new(),
            };
            return notice(
                "Waiting for the log",
                format!(
                    "{log} does not exist yet. EverQuest creates it when you turn \
                     logging on in game with /log on; Norrlog starts reading \
                     the moment it appears. If the path is wrong, fix it in \
                     Settings."
                ),
            )
            .into_any_element();
        }
        if matches!(self.link, Link::Unset) && self.tab != "settings" {
            return notice(
                "Choose your log in Settings",
                "Norrlog reads the log EverQuest writes as you play. Pick the \
                 log file, or the game's Logs folder, in Settings. Turn \
                 logging on in game with /log on."
                    .into(),
            )
            .into_any_element();
        }
        match self.tab {
            "dashboard" => self
                .dashboard
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "encounters" => self
                .encounters
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "loot" => self
                .loot
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "experience" => self
                .experience
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "character" => self
                .character
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "tradeskills" => self
                .tradeskills
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "forage" => self
                .forage
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "bestiary" => self
                .bestiary
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "alerts" => self
                .alerts
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "tells" => self
                .tells
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "packets" => self
                .packets
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "search" => self
                .search
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            "quests" => self.render_quests(cx),
            "settings" => self.render_settings(cx),
            id => {
                let (_, label) = TABS.iter().find(|t| t.0 == id).copied().unwrap_or(TABS[0]);
                notice(
                    &format!("{label} is not here yet"),
                    "This view has not been built in this app yet.".to_string(),
                )
                .into_any_element()
            }
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(hex(BG))
            .text_color(hex(TEXT))
            .text_sm()
            .child(crate::parts::scroll_watch())
            .child(self.render_header(cx))
            .child(self.update.clone())
            .child(self.render_nav(cx))
            .child(
                if matches!(
                    self.tab,
                    "encounters"
                        | "loot"
                        | "character"
                        | "experience"
                        | "tradeskills"
                        | "forage"
                        | "bestiary"
                        | "quests"
                        | "tells"
                        | "packets"
                        | "search"
                        | "alerts"
                        | "dashboard"
                ) && !self.link.down()
                    || self.tab == "settings"
                {
                    // These scroll themselves, and are drawn cached: each redraws
                    // only when it notifies, not on every snapshot the shell takes.
                    div()
                        .id("main")
                        .flex_1()
                        .min_h_0()
                        .p_4()
                        .child(self.render_body(cx))
                        .into_any_element()
                } else {
                    div()
                        .id("main")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .p_4()
                        .child(self.render_body(cx))
                        .into_any_element()
                },
            )
    }
}

fn pill(text: impl Into<SharedString>, color: u32, border: u32) -> Div {
    div()
        .px(px(9.))
        .py(px(1.))
        .rounded_full()
        .bg(hex(PANEL_2))
        .border_1()
        .border_color(wash(border, if border == BORDER { 1.0 } else { 0.35 }))
        .text_xs()
        .text_color(hex(color))
        .child(text.into())
}

/// A panel with a title and a sentence: the parser's `.empty`, with reason.
fn notice(title: &str, body: String) -> Div {
    v_flex()
        .gap_2()
        .p_4()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_string()),
        )
        .child(div().text_color(hex(MUTED)).child(body))
}
