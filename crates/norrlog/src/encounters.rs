//! Encounters: every fight in the log, filterable, newest first, and one
//! fight opened up.
//!
//! The list is fetched when the tab is opened and when a filter changes
//! (text after 220 ms of quiet, the rest at once), and again when a fight
//! closes, but only if you are looking at the top of the first page: rows
//! do not move under someone reading them. They are told instead, and get
//! the new fights by scrolling back up.

use crate::api::{Api, Followed, query};
use crate::fight::FightUi;
use crate::format::{dur, num, when};
use crate::table::{self, Col, col, muted, tag};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable, h_flex, v_flex};
use norrlog_api::{
    EncounterBrief, EncounterDetail, EncounterPage, MobPage, MobRow, SessionDetail, SessionReply,
};
use serde::Deserialize;
use std::time::Duration;

/// Rows per page: the renderer's, and as much as is worth drawing at once.
const PAGE: usize = 300;
const DEBOUNCE: Duration = Duration::from_millis(220);
/// The id the daemon gives the session merged into one fight; real fights
/// count from 1.
pub(crate) const SESSION: u64 = 0;

const FIGHT_COLS: &[Col] = &[
    col("Encounter", None, false),
    col("Zone", Some(190.), false),
    col("Build", Some(110.), false),
    col("When", Some(132.), false),
    col("Time", Some(60.), true),
    col("Your DPS", Some(70.), true),
    col("Your dmg", Some(70.), true),
    col("Total", Some(70.), true),
    col("Loot", Some(44.), true),
];
/// The stored list: what history.db keeps, which has no loot count but
/// knows which logs hold each fight.
const STORED_COLS: &[Col] = &[
    col("Encounter", None, false),
    col("Zone", Some(190.), false),
    col("Build", Some(110.), false),
    col("When", Some(132.), false),
    col("Time", Some(60.), true),
    col("Your DPS", Some(70.), true),
    col("Your dmg", Some(70.), true),
    col("Total", Some(70.), true),
    col("Logs", Some(44.), true),
];
const MOB_COLS: &[Col] = &[
    col("Mob", None, false),
    col("Zone", Some(190.), false),
    col("Build", Some(110.), false),
    col("When", Some(132.), false),
    col("Fight", Some(60.), true),
    col("Dmg to it", Some(76.), true),
    col("Dmg it did", Some(76.), true),
    col("Kills", Some(44.), true),
    col("Loot", Some(44.), true),
];

const DIFFICULTIES: &[(Option<u8>, &str)] = &[
    (None, "Difficulty: any"),
    (Some(0), "d0 open"),
    (Some(1), "d1 Awakened"),
    (Some(2), "d2 Adaptive"),
    (Some(3), "d3 Fused"),
    (Some(4), "d4 Refined"),
];

/// One fight as history.db keeps it, from `/api/encounters/stored`.
#[derive(Debug, Clone, Deserialize)]
struct StoredBrief {
    start: i64,
    title: String,
    zone: String,
    duration: i64,
    your_damage: u64,
    your_dps: f64,
    total_damage: u64,
    build: String,
    difficulty: u8,
    /// The logs that hold it.
    sources: Vec<String>,
    /// Set when the followed log holds it, so its detail can be opened.
    id: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct StoredPage {
    total: usize,
    encounters: Vec<StoredBrief>,
}

/// What the list shows: the followed log's fights, the same split by mob,
/// or every fight stored from every log read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Show {
    Fights,
    Mobs,
    Stored,
}

impl Show {
    const ALL: [(Show, &'static str); 3] = [
        (Show::Fights, "whole fights"),
        (Show::Mobs, "each mob"),
        (Show::Stored, "every log"),
    ];

    fn empty_rows(self) -> Rows {
        match self {
            Show::Fights => Rows::Fights(Vec::new()),
            Show::Mobs => Rows::Mobs(Vec::new()),
            Show::Stored => Rows::Stored(Vec::new()),
        }
    }
}

enum Rows {
    Fights(Vec<EncounterBrief>),
    Mobs(Vec<MobRow>),
    Stored(Vec<StoredBrief>),
}

impl Rows {
    fn len(&self) -> usize {
        match self {
            Rows::Fights(v) => v.len(),
            Rows::Mobs(v) => v.len(),
            Rows::Stored(v) => v.len(),
        }
    }
}

enum Detail {
    Loading(u64),
    Shown(Box<EncounterDetail>),
    Failed(String),
}

pub struct EncountersView {
    api: Option<Api>,
    /// The daemon and log the rows, the open fight and the session came
    /// from; replies asked of another are dropped.
    followed: Followed,
    search: Entity<InputState>,
    zone: Entity<InputState>,
    build: Entity<InputState>,
    min_dur: Entity<InputState>,
    difficulty: Option<u8>,
    show: Show,
    rows: Rows,
    total: usize,
    error: Option<String>,
    /// Bumped by every fresh load, so a slow answer to an older one is
    /// dropped instead of drawn over a newer.
    generation: u64,
    debounce: Option<Task<()>>,
    loading: Option<Task<()>>,
    last_closed: Option<u64>,
    new_waiting: bool,
    scroll: ScrollHandle,
    detail: Option<Detail>,
    /// This session as one row at the head of the fight list.
    session: Option<SessionReply>,
    /// What the open session was made of: fights, seconds of combat, and
    /// when it began. Set only while the session is the one open.
    pub(crate) session_open: Option<(usize, i64, i64)>,
    /// The open fight's subtab and drilled-open meter rows.
    pub(crate) fight: FightUi,
    /// A mark from the meter that did not save, shown under it.
    pub(crate) mark_note: crate::fight::MarkNote,
    /// Spell hover cards, each name asked about once.
    pub(crate) spells: Entity<crate::spell_tip::SpellCards>,
    detail_scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl EncountersView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |ph: &str, window: &mut Window, cx: &mut Context<Self>| {
            let ph = ph.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(ph))
        };
        let search = input("Search by mob name…", window, cx);
        let zone = input("Zone…", window, cx);
        let build = input("Build, e.g. WAR/DRU/BRD…", window, cx);
        let min_dur = input("Min duration (s)", window, cx);
        let mut subs = Vec::new();
        for i in [&search, &zone, &build, &min_dur] {
            subs.push(cx.subscribe(i, |v, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    v.debounced(cx);
                }
            }));
        }
        EncountersView {
            api: None,
            followed: Followed::default(),
            search,
            zone,
            build,
            min_dur,
            difficulty: None,
            show: Show::Fights,
            rows: Rows::Fights(Vec::new()),
            total: 0,
            error: None,
            generation: 0,
            debounce: None,
            loading: None,
            last_closed: None,
            new_waiting: false,
            scroll: ScrollHandle::new(),
            detail: None,
            session: None,
            session_open: None,
            fight: FightUi::default(),
            mark_note: Default::default(),
            spells: cx.new(|_| crate::spell_tip::SpellCards::new()),
            detail_scroll: ScrollHandle::new(),
            _subs: subs,
        }
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        self.spells.update(cx, |c, _| c.set_api(api.clone()));
        if self.followed.attach(api.as_ref().map(|a| &a.source)) {
            self.forget_log();
        }
        self.api = api;
        cx.notify();
    }

    /// Another log, or another daemon: its fights are numbered afresh, so
    /// nothing shown from the old one is kept, the open fight least of all,
    /// and the generation moves so a list still loading is dropped.
    fn forget_log(&mut self) {
        self.generation += 1;
        self.loading = None;
        self.rows = self.show.empty_rows();
        self.total = 0;
        self.error = None;
        self.last_closed = None;
        self.new_waiting = false;
        self.detail = None;
        self.session = None;
        self.session_open = None;
        self.fight = FightUi::default();
        self.mark_note = Default::default();
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    /// The filters as query pairs: the list and the export ask the same.
    fn filters(&self, cx: &App) -> Vec<(&'static str, String)> {
        let text = |i: &Entity<InputState>| i.read(cx).value().to_string();
        filter_pairs(
            &text(&self.search),
            &text(&self.zone),
            &text(&self.build),
            self.difficulty,
            &text(&self.min_dur),
        )
    }

    fn debounced(&mut self, cx: &mut Context<Self>) {
        self.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let _ = this.update(cx, |v, cx| v.load(false, cx));
        }));
    }

    /// The first page again (`append` false), or the next one.
    pub fn load(&mut self, append: bool, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        if !append {
            self.generation += 1;
            self.new_waiting = false;
        }
        let generation = self.generation;
        let mut q = self.filters(cx);
        q.push(("limit", PAGE.to_string()));
        q.push((
            "offset",
            if append { self.rows.len() } else { 0 }.to_string(),
        ));
        let show = self.show;
        if !append && show == Show::Fights {
            let api = api.clone();
            cx.spawn(async move |this, cx| {
                let got = api.get::<SessionReply>("/api/session".into()).await;
                let _ = this.update(cx, |v, cx| {
                    if v.generation != generation {
                        return;
                    }
                    v.session = got.ok().filter(|s| s.fights > 0);
                    cx.notify();
                });
            })
            .detach();
        }
        let path = format!(
            "{}?{}",
            match show {
                Show::Fights => "/api/encounters",
                Show::Mobs => "/api/mobs",
                Show::Stored => "/api/encounters/stored",
            },
            query(&q)
        );
        self.loading = Some(cx.spawn(async move |this, cx| {
            let got: Result<(Rows, usize), String> = match show {
                Show::Mobs => api
                    .get::<MobPage>(path)
                    .await
                    .map(|p| (Rows::Mobs(p.mobs), p.total)),
                Show::Fights => api
                    .get::<EncounterPage>(path)
                    .await
                    .map(|p| (Rows::Fights(p.encounters), p.total)),
                Show::Stored => api
                    .get::<StoredPage>(path)
                    .await
                    .map(|p| (Rows::Stored(p.encounters), p.total)),
            };
            let _ = this.update(cx, |v, cx| {
                if v.generation != generation || v.show != show {
                    return;
                }
                match got {
                    Ok((rows, total)) => {
                        v.total = total;
                        v.error = None;
                        match (append, &mut v.rows, rows) {
                            (true, Rows::Fights(have), Rows::Fights(more)) => have.extend(more),
                            (true, Rows::Mobs(have), Rows::Mobs(more)) => have.extend(more),
                            (true, Rows::Stored(have), Rows::Stored(more)) => have.extend(more),
                            (_, slot, rows) => *slot = rows,
                        }
                    }
                    // An error while appending is quiet: what is shown stays
                    // right, and the button is still there to try again.
                    Err(e) if !append => {
                        v.error = Some(e);
                        v.rows = show.empty_rows();
                        v.total = 0;
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        }));
    }

    /// From every snapshot: the newest closed fight, and whether this tab
    /// is the one showing.
    pub fn newest_closed(&mut self, id: Option<u64>, visible: bool, cx: &mut Context<Self>) {
        let Some(id) = id else { return };
        let first = self.last_closed.is_none();
        let changed = self.last_closed != Some(id);
        self.last_closed = Some(id);
        if first || !changed || !visible || self.detail.is_some() {
            return;
        }
        if self.undisturbed() {
            self.load(false, cx);
        } else if !self.new_waiting {
            self.new_waiting = true;
            cx.notify();
        }
    }

    fn undisturbed(&self) -> bool {
        self.rows.len() <= PAGE && self.scroll.offset().y > px(-8.)
    }

    fn open(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        let ticket = self.followed.ticket();
        self.detail = Some(Detail::Loading(id));
        self.session_open = None;
        self.fight = FightUi::default();
        self.detail_scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let got = fetch(&api, id).await;
            let _ = this.update(cx, |v, cx| {
                if matches!(v.detail, Some(Detail::Loading(_)))
                    && on_screen(v.detail.as_ref(), &v.followed, ticket, id)
                {
                    v.detail = Some(match got {
                        Ok((d, session)) => {
                            v.session_open = session;
                            Detail::Shown(Box::new(d))
                        }
                        Err(e) => Detail::Failed(format!("Could not load encounter: {e}")),
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Say what a name on the meter is, and whose, then show the open fight
    /// again with the mark applied. The daemon applies a mark to every fight,
    /// so the list's other fights pick it up as they are opened.
    /// Say what a name on the meter is, whose, its job or its class.
    pub(crate) fn mark(
        &mut self,
        name: String,
        ask: crate::fight::MarkAsk,
        cx: &mut Context<Self>,
    ) {
        let (path, body) = ask.request(&name);
        self.post_mark(path, name, body, cx);
    }

    /// Send a mark, then fetch the fight again so its meter shows it. A
    /// failed save is fetched again too: the daemon applied the mark before
    /// it tried to save, and the warning says it is only for now.
    fn post_mark(
        &mut self,
        path: &'static str,
        name: String,
        body: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let Some(api) = self.api.clone() else { return };
        let Some(Detail::Shown(d)) = &self.detail else {
            return;
        };
        let id = d.summary.id;
        let ticket = self.followed.ticket();
        cx.spawn(async move |this, cx| {
            let sent = api.post_json(path.into(), body).await;
            let _ = this.update(cx, |v, cx| {
                if v.followed.current(ticket) {
                    v.mark_note.after(&name, &sent);
                    cx.notify();
                }
            });
            let got = fetch(&api, id).await;
            let _ = this.update(cx, |v, cx| {
                if let (Ok((d, session)), Some(Detail::Shown(_))) = (got, &v.detail)
                    && on_screen(v.detail.as_ref(), &v.followed, ticket, id)
                {
                    v.session_open = session;
                    v.detail = Some(Detail::Shown(Box::new(d)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn export(&self, csv: bool, cx: &mut Context<Self>) {
        let Some(api) = &self.api else { return };
        // Opened rather than fetched: a download, named by the daemon's
        // Content-Disposition.
        crate::parts::open_web(cx, &export_url(&api.base(), self.filters(cx), csv));
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let cur = self.difficulty;
        let label = DIFFICULTIES
            .iter()
            .find(|d| d.0 == cur)
            .map(|d| d.1)
            .unwrap_or("Difficulty: any");
        let w = this.clone();
        let difficulty = Button::new("enc-difficulty")
            .label(label)
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for &(d, label) in DIFFICULTIES {
                    let w = w.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(cur == d).on_click(
                        move |_, _, cx| {
                            let _ = w.update(cx, |v, cx| {
                                v.difficulty = d;
                                v.load(false, cx);
                            });
                        },
                    ));
                }
                menu
            });
        let cur_show = self.show;
        let w = this.clone();
        let split = Button::new("enc-split")
            .label(match cur_show {
                Show::Fights => "Show: whole fights",
                Show::Mobs => "Show: each mob",
                Show::Stored => "Show: every log",
            })
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for (show, label) in Show::ALL {
                    let w = w.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(cur_show == show)
                            .on_click(move |_, _, cx| {
                                let _ = w.update(cx, |v, cx| {
                                    v.show = show;
                                    v.rows = show.empty_rows();
                                    v.load(false, cx);
                                });
                            }),
                    );
                }
                menu
            });
        let input = |i: &Entity<InputState>, w: f32| div().w(px(w)).child(Input::new(i).small());
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(input(&self.search, 220.))
            .child(input(&self.zone, 150.))
            .child(input(&self.build, 190.))
            .child(difficulty)
            .child(input(&self.min_dur, 120.))
            .child(split)
            // The export writes the followed log's fights, so it is offered
            // only where that is what the list shows.
            .when(self.show != Show::Stored, |d| {
                d.child(
                    Button::new("enc-md")
                        .label("Export .md")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|v, _, _, cx| v.export(false, cx))),
                )
                .child(
                    Button::new("enc-csv")
                        .label("Export .csv")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|v, _, _, cx| v.export(true, cx))),
                )
            })
            .child(muted(self.count_text()))
    }

    fn count_text(&self) -> String {
        count_text(
            self.rows.len(),
            self.total,
            self.show == Show::Mobs,
            self.new_waiting,
        )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let needle = self.search.read(cx).value().trim().to_lowercase();
        let (cols, body): (&[Col], Vec<AnyElement>) = match &self.rows {
            Rows::Fights(v) => (
                FIGHT_COLS,
                v.iter()
                    .map(|e| self.fight_row(e, &needle, cx).into_any_element())
                    .collect(),
            ),
            Rows::Mobs(v) => (
                MOB_COLS,
                v.iter()
                    .map(|m| self.mob_row(m, cx).into_any_element())
                    .collect(),
            ),
            Rows::Stored(v) => (
                STORED_COLS,
                v.iter()
                    .enumerate()
                    .map(|(i, e)| self.stored_row(i, e, cx).into_any_element())
                    .collect(),
            ),
        };
        let mut t = v_flex()
            .rounded(px(8.))
            .border_1()
            .border_color(hex(BORDER))
            .bg(hex(PANEL))
            .overflow_hidden()
            .child(table::head(cols));
        if let Some(e) = &self.error {
            t = t.child(table::empty_row(e.clone()));
        } else if body.is_empty() {
            t = t.child(table::empty_row(match self.show {
                Show::Mobs => "No matching mobs",
                Show::Fights => "No matching encounters",
                Show::Stored => "No matching encounters stored",
            }));
        } else {
            if let (Rows::Fights(_), Some(sess)) = (&self.rows, &self.session) {
                t = t.child(self.session_row(sess, cx));
            }
            t = t.children(body);
        }
        let mut out = v_flex().gap_3().child(t);
        if self.error.is_none() && self.rows.len() < self.total {
            out = out.child(
                div().flex().justify_center().child(
                    Button::new("enc-more")
                        .label("Load more")
                        .small()
                        .on_click(cx.listener(|v, _, _, cx| v.load(true, cx))),
                ),
            );
        }
        out
    }

    fn fight_row(&self, e: &EncounterBrief, needle: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        // The fight is titled after the creature that took most damage; the
        // one searched for is often among the rest, so say which matched.
        let matched = matched_opponent(&e.title, &e.opponents, needle);
        let mut name = div()
            .id(SharedString::from(format!("enc-t-{}", e.id)))
            .flex()
            .flex_row()
            .gap_1()
            .min_w_0()
            .overflow_hidden()
            // A row of its own, so the cell's ellipsis does not reach the
            // text inside: the title truncates itself rather than being
            // clipped mid-letter when the column is narrow.
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(e.title.clone()),
            );
        if let Some(m) = matched {
            name = name.child(muted(format!("· {m}")));
        }
        if e.opponents.len() > 1 {
            let all = e.opponents.join(", ");
            name = name.tooltip(move |window, cx| Tooltip::new(all.clone()).build(window, cx));
        }
        let id = e.id;
        table::row(
            SharedString::from(format!("enc-{}", e.id)),
            FIGHT_COLS,
            vec![
                name.into_any_element(),
                zone_cell(&e.zone, e.difficulty).into_any_element(),
                muted(if e.build.is_empty() {
                    "—".into()
                } else {
                    e.build.clone()
                })
                .into_any_element(),
                muted(when(Some(e.start))).into_any_element(),
                div().child(dur(e.duration as f64)).into_any_element(),
                div().child(num(Some(e.your_dps))).into_any_element(),
                div()
                    .child(num(Some(e.your_damage as f64)))
                    .into_any_element(),
                muted(num(Some(e.total_damage as f64))).into_any_element(),
                muted(blank_zero(e.loot_count as u64)).into_any_element(),
            ],
        )
        .cursor_pointer()
        .on_click(cx.listener(move |v, _, _, cx| v.open(id, cx)))
    }

    /// A stored fight. One the followed log holds opens like any other;
    /// the rest have only the summary the database keeps, and say which
    /// log to follow for the detail.
    fn stored_row(&self, i: usize, e: &StoredBrief, cx: &mut Context<Self>) -> Stateful<Div> {
        let logs = stored_logs_text(&e.sources);
        let name = div()
            .id(SharedString::from(format!("enc-st-t-{i}")))
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(e.title.clone())
            .tooltip({
                let tip = match e.id {
                    Some(_) => logs.clone(),
                    None => format!("Only the summary is stored. {logs}"),
                };
                move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
            });
        let zone = (!e.zone.is_empty()).then(|| e.zone.clone());
        let row = table::row(
            SharedString::from(format!("enc-st-{i}")),
            STORED_COLS,
            vec![
                name.into_any_element(),
                zone_cell(&zone, e.difficulty).into_any_element(),
                muted(if e.build.is_empty() {
                    "—".into()
                } else {
                    e.build.clone()
                })
                .into_any_element(),
                muted(when(Some(e.start))).into_any_element(),
                div().child(dur(e.duration as f64)).into_any_element(),
                div().child(num(Some(e.your_dps))).into_any_element(),
                div()
                    .child(num(Some(e.your_damage as f64)))
                    .into_any_element(),
                muted(num(Some(e.total_damage as f64))).into_any_element(),
                muted(e.sources.len().to_string()).into_any_element(),
            ],
        );
        match e.id {
            Some(id) => row
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, _, cx| v.open(id, cx))),
            None => row,
        }
    }

    /// Every fight since the session began, as one row that opens like a
    /// fight. Its time is time in combat, and its DPS is per second of it.
    fn session_row(&self, sess: &SessionReply, cx: &mut Context<Self>) -> Stateful<Div> {
        let s = &sess.summary;
        let fights = sess.fights;
        table::row(
            "enc-session",
            FIGHT_COLS,
            vec![
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(ACCENT))
                            .child("This session"),
                    )
                    .child(muted(format!(
                        "· {fights} fight{}",
                        if fights == 1 { "" } else { "s" }
                    )))
                    .into_any_element(),
                muted("—").into_any_element(),
                muted("—").into_any_element(),
                muted(when(Some(sess.session_start))).into_any_element(),
                div()
                    .child(dur(sess.combat_seconds as f64))
                    .into_any_element(),
                div().child(num(Some(s.your_dps))).into_any_element(),
                div()
                    .child(num(Some(s.your_damage as f64)))
                    .into_any_element(),
                muted(num(Some(s.total_damage as f64))).into_any_element(),
                muted(blank_zero(s.loot_count as u64)).into_any_element(),
            ],
        )
        .bg(hex(PANEL_2))
        .cursor_pointer()
        .tooltip(|window, cx| {
            Tooltip::new(
                "Every fight since the session began, opened like one fight. Time is time in combat; \
                 rates are per second of it.",
            )
            .build(window, cx)
        })
        .on_click(cx.listener(|v, _, _, cx| v.open(SESSION, cx)))
    }

    fn mob_row(&self, m: &MobRow, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut name = div().flex().flex_row().gap_1().child(m.name.clone());
        if m.shared_with > 0 {
            name = name.child(muted(format!("· with {} more", m.shared_with)));
        }
        let id = m.encounter_id;
        table::row(
            SharedString::from(format!("mob-{}-{}", m.encounter_id, m.name)),
            MOB_COLS,
            vec![
                name.into_any_element(),
                zone_cell(&m.zone, m.difficulty).into_any_element(),
                muted(if m.build.is_empty() {
                    "—".into()
                } else {
                    m.build.clone()
                })
                .into_any_element(),
                muted(when(Some(m.start))).into_any_element(),
                muted(dur(m.duration as f64)).into_any_element(),
                div()
                    .child(num(Some(m.damage_done_to_it as f64)))
                    .into_any_element(),
                muted(num(Some(m.damage_it_did as f64))).into_any_element(),
                muted(blank_zero(m.kills as u64)).into_any_element(),
                muted(blank_zero(m.loot as u64)).into_any_element(),
            ],
        )
        .cursor_pointer()
        .on_click(cx.listener(move |v, _, _, cx| v.open(id, cx)))
    }

    /// One fight, from `fight.rs`, under a way back to the list. The list
    /// is kept as it was, so going back costs no fetch.
    fn render_detail(&self, cx: &mut Context<Self>) -> Div {
        let back = Button::new("enc-back")
            .label("← Back to list")
            .small()
            .ghost()
            .on_click(cx.listener(|v, _, _, cx| {
                v.detail = None;
                cx.notify();
            }));
        let body = match &self.detail {
            Some(Detail::Loading(_)) | None => muted("Loading…"),
            Some(Detail::Failed(e)) => div().text_color(hex(ENEMY)).child(e.clone()),
            Some(Detail::Shown(d)) => self.render_fight(d, cx),
        };
        vbar(
            &self.detail_scroll,
            div()
                .id("fight-scroll")
                .size_full()
                .overflow_y_scroll()
                .own_axis()
                .track_scroll(&self.detail_scroll)
                .child(
                    v_flex()
                        .gap_3()
                        .pb_4()
                        .child(h_flex().child(back))
                        .child(body),
                ),
        )
        .size_full()
    }
}

impl Render for EncountersView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.detail.is_some() {
            return div()
                .size_full()
                .child(self.render_detail(cx))
                .into_any_element();
        }
        v_flex()
            .size_full()
            .gap_3()
            .child(self.render_toolbar(cx))
            .child(
                vbar(
                    &self.scroll,
                    div()
                        .id("enc-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .own_axis()
                        .track_scroll(&self.scroll)
                        // Back at the top with fights waiting: bring them in.
                        .on_scroll(cx.listener(|v, _, _, cx| {
                            if v.new_waiting && v.undisturbed() {
                                v.load(false, cx);
                            }
                        }))
                        .child(self.render_list(cx)),
                )
                .flex_1()
                .min_h_0(),
            )
            .into_any_element()
    }
}

/// Whether fight `id`, asked for under `ticket`, is still the one open: the
/// same id from the same log. An id alone is not enough, as every log
/// numbers its fights from 1.
fn on_screen(detail: Option<&Detail>, followed: &Followed, ticket: u64, id: u64) -> bool {
    let open = match detail {
        Some(Detail::Loading(want)) => *want == id,
        Some(Detail::Shown(d)) => d.summary.id == id,
        Some(Detail::Failed(_)) | None => false,
    };
    open && followed.current(ticket)
}

/// A fight's detail, or the session's with what it was made of.
async fn fetch(api: &Api, id: u64) -> Result<(EncounterDetail, Option<(usize, i64, i64)>), String> {
    if id == SESSION {
        let d = api
            .get::<SessionDetail>("/api/encounters/session".into())
            .await?;
        return Ok((
            d.detail,
            Some((d.fights, d.combat_seconds, d.session_start)),
        ));
    }
    let d = api
        .get::<EncounterDetail>(format!("/api/encounters/{id}"))
        .await?;
    Ok((d, None))
}

fn zone_cell(zone: &Option<String>, difficulty: u8) -> Div {
    let mut d = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(muted(zone.clone().unwrap_or_else(|| "—".into())));
    if difficulty > 0 {
        d = d.child(tag(format!("d{difficulty}"), PET));
    }
    d
}

/// The browser's filters as the daemon reads them, from the toolbar's text.
/// Blank boxes and a length that is not a positive number ask for nothing.
fn filter_pairs(
    search: &str,
    zone: &str,
    build: &str,
    difficulty: Option<u8>,
    min_dur: &str,
) -> Vec<(&'static str, String)> {
    let mut q = Vec::new();
    for (k, v) in [("search", search), ("zone", zone), ("build", build)] {
        let v = v.trim();
        if !v.is_empty() {
            q.push((k, v.to_string()));
        }
    }
    if let Some(d) = difficulty {
        q.push(("difficulty", d.to_string()));
    }
    if let Ok(d) = min_dur.trim().parse::<i64>()
        && d > 0
    {
        q.push(("min_duration", d.to_string()));
    }
    q
}

/// The export of what the browser lists: the same filters, no paging, since
/// the daemon writes every match.
fn export_url(base: &str, mut filters: Vec<(&'static str, String)>, csv: bool) -> String {
    if csv {
        filters.push(("format", "csv".into()));
    }
    format!("{base}/api/encounters/export?{}", query(&filters))
}

/// What the count line says: what is on screen as well as what exists, since
/// the count alone read as a promise the table was not keeping.
fn count_text(shown: usize, total: usize, by_mob: bool, waiting: bool) -> String {
    let unit = if by_mob { "mob" } else { "encounter" };
    let noun = format!("{unit}{}", if total == 1 { "" } else { "s" });
    let mut s = if shown < total {
        format!("showing {shown} of {total} {noun}")
    } else {
        format!("{total} {noun}")
    };
    if waiting {
        s.push_str(" · new fights, scroll up to refresh");
    }
    s
}

/// What a stored row's tooltip says about the logs that hold it, by file
/// name: a path says more about the machine than about the fight.
fn stored_logs_text(sources: &[String]) -> String {
    let names: Vec<&str> = sources
        .iter()
        .map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p))
        .collect();
    match names.as_slice() {
        [] => "Stored before Norrlog kept which log a fight came from.".to_string(),
        [one] => format!("From {one}."),
        many => format!("From {}.", many.join(", ")),
    }
}

/// The opponent a search matched, when it is not the one the fight is
/// titled after. `needle` is lower-case.
fn matched_opponent<'a>(title: &str, opponents: &'a [String], needle: &str) -> Option<&'a String> {
    if needle.is_empty() || title.to_lowercase().contains(needle) {
        return None;
    }
    opponents.iter().find(|o| o.to_lowercase().contains(needle))
}

fn blank_zero(n: u64) -> String {
    if n == 0 { String::new() } else { n.to_string() }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's `test` macro over the standard one.
    use super::{Detail, count_text, export_url, filter_pairs, matched_opponent, on_screen, query};
    use crate::api::{Followed, tests::source};

    #[test]
    fn the_count_says_what_is_shown_and_what_exists() {
        assert_eq!(
            count_text(300, 884, false, false),
            "showing 300 of 884 encounters"
        );
        assert_eq!(count_text(1, 1, false, false), "1 encounter");
        assert_eq!(count_text(0, 0, true, false), "0 mobs");
        assert_eq!(
            count_text(300, 885, false, true),
            "showing 300 of 885 encounters · new fights, scroll up to refresh"
        );
    }

    #[test]
    fn a_search_names_the_opponent_it_matched_only_when_the_title_hides_it() {
        let foes = vec!["a lurking mummy".to_string(), "a skeletal monk".to_string()];
        assert_eq!(
            matched_opponent("a lurking mummy (+1 more)", &foes, "monk").map(String::as_str),
            Some("a skeletal monk")
        );
        assert_eq!(
            matched_opponent("a lurking mummy (+1 more)", &foes, "mummy"),
            None
        );
        assert_eq!(
            matched_opponent("a lurking mummy (+1 more)", &foes, ""),
            None
        );
        assert_eq!(
            matched_opponent("a lurking mummy (+1 more)", &foes, "gnoll"),
            None
        );
    }

    #[test]
    fn filters_go_out_as_the_renderer_sends_them() {
        let q = query(&[
            ("search", "skeletal monk".into()),
            ("difficulty", "4".into()),
            ("min_duration", "30".into()),
        ]);
        assert_eq!(q, "search=skeletal+monk&difficulty=4&min_duration=30");
    }

    #[test]
    fn the_export_asks_for_every_filter_the_list_does() {
        let f = filter_pairs(" monk ", "Ruined Keep", "war dru", Some(3), " 30 ");
        assert_eq!(
            export_url("http://127.0.0.1:1", f.clone(), false),
            "http://127.0.0.1:1/api/encounters/export?\
             search=monk&zone=Ruined+Keep&build=war+dru&difficulty=3&min_duration=30"
        );
        assert!(
            export_url("http://h", f, true).ends_with("&min_duration=30&format=csv"),
            "csv on top of the filters"
        );
        // Nothing typed is nothing asked; a length of zero or junk is no length.
        assert!(filter_pairs(" ", "", "", None, "0").is_empty());
        assert!(filter_pairs("", "", "", None, "soon").is_empty());
        assert_eq!(
            export_url("http://h", Vec::new(), false),
            "http://h/api/encounters/export?"
        );
    }

    /// Fight 3 opened on log A, the log switched to B and fight 3 opened
    /// there: A's answer for its own fight 3, arriving late, is not B's.
    #[test]
    fn a_late_fight_from_the_old_log_is_not_shown_under_the_same_id() {
        let (a, b) = (
            source(7, "eqlog_Alpha_test.txt"),
            source(7, "eqlog_Beta_test.txt"),
        );
        let mut f = Followed::default();
        f.attach(Some(&a));
        let asked_of_a = f.ticket();
        let detail = Some(Detail::Loading(3));
        assert!(on_screen(detail.as_ref(), &f, asked_of_a, 3));

        f.attach(Some(&b));
        let asked_of_b = f.ticket();
        assert!(
            !on_screen(detail.as_ref(), &f, asked_of_a, 3),
            "late, from A"
        );
        assert!(on_screen(detail.as_ref(), &f, asked_of_b, 3), "B's own");
        assert!(
            !on_screen(detail.as_ref(), &f, asked_of_b, 4),
            "another fight"
        );
        assert!(!on_screen(None, &f, asked_of_b, 3), "closed meanwhile");
        let failed = Some(Detail::Failed("gone".into()));
        assert!(!on_screen(failed.as_ref(), &f, asked_of_b, 3));
    }

    #[test]
    fn a_stored_row_names_its_logs_by_file() {
        use super::stored_logs_text;
        assert_eq!(
            stored_logs_text(&["/games/eq/Logs/eqlog_Test_test.txt".into()]),
            "From eqlog_Test_test.txt."
        );
        assert_eq!(
            stored_logs_text(&[
                r"C:\EQ\Logs\eqlog_Test_a.txt".into(),
                "eqlog_Test_b.txt".into()
            ]),
            "From eqlog_Test_a.txt, eqlog_Test_b.txt."
        );
        assert!(stored_logs_text(&[]).starts_with("Stored before"));
    }

    #[test]
    fn the_stored_reply_reads_with_and_without_an_id() {
        let page: super::StoredPage = serde_json::from_str(
            r#"{"total":2,"offset":0,"encounters":[
                {"start":10,"end":12,"title":"a rat","zone":"","duration":2,"your_damage":40,
                 "your_dps":20.0,"total_damage":40,"kills":1,"deaths":0,"build":"",
                 "difficulty":0,"sources":["a.txt"],"id":3},
                {"start":5,"end":9,"title":"a bat","zone":"Unrest","duration":4,"your_damage":8,
                 "your_dps":2.0,"total_damage":8,"kills":1,"deaths":0,"build":"WAR/DRU/BRD",
                 "difficulty":2,"sources":[],"id":null}]}"#,
        )
        .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.encounters[0].id, Some(3));
        assert_eq!(page.encounters[1].id, None);
        assert_eq!(page.encounters[1].difficulty, 2);
    }
}
