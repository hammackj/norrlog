//! Dashboard: the Combat box (one fight, the session or this zone, by
//! damage, healing or damage taken), the class module, your spells running
//! on others, the week's lockouts and missions' replay timers.
//!
//! Every snapshot, whichever tab is open: the live fight is taken from it,
//! `/api/session` is asked again (at most every 2 s, and only while Session
//! or This zone is selected), and `/api/lockouts` and `/api/missions` at
//! most every 15 s. A failed fetch keeps what was there.

use crate::api::Api;
use crate::fight::{Metric, metric, plain_meter};
use crate::format::{dur, now_log, num, until, when};
use crate::parts::{BarAnim, ROW, ROW_YOU, band, fill, hint, note};
use crate::table::tag;
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex};
use norrlog_api::{
    ClassPanel, EncounterSummary, LockoutReport, OnOther, ReplayReport, ReplayTimer, SessionReply,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const SESSION_POLL: Duration = Duration::from_secs(2);
const SLOW_POLL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Fight,
    Session,
    Zone,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Damage,
    Healing,
    Taken,
    Resisted,
}

pub struct DashboardView {
    api: Option<Api>,
    /// The meter's bars, eased between snapshots.
    bars: std::cell::RefCell<BarAnim>,
    scope: Scope,
    pane: Pane,
    /// Whether a snapshot has arrived yet: before one, the panes say
    /// "Waiting for a fight".
    seen: bool,
    current: Option<EncounterSummary>,
    /// Your spells on others, and when they arrived: counted down here
    /// between snapshots.
    on_others: Vec<OnOther>,
    others_at: Instant,
    /// Where each of them ends, held steady between snapshots.
    others_ends: crate::steady::Ends,
    /// The class module for the class being played, and when it arrived.
    class_panel: Option<ClassPanel>,
    class_at: Instant,
    /// Redraws five times a second while anything is counting down, so the
    /// bars glide.
    others_tick: Option<Task<()>>,
    session: Option<SessionReply>,
    lockouts: Option<LockoutReport>,
    missions: Option<ReplayReport>,
    last_missions: Option<Instant>,
    last_session: Option<Instant>,
    last_lockouts: Option<Instant>,
    notes: [bool; 1],
    tasks: Vec<Task<()>>,
}

impl DashboardView {
    /// Right-clicking a meter row marks it in the daemon, which republishes
    /// the snapshot this view is already following.
    fn on_mark(&self) -> Option<crate::fight::OnMark> {
        let api = self.api.clone()?;
        Some(std::rc::Rc::new(move |name, ask, cx| {
            let (path, body) = ask.request(&name);
            let sent = api.post_json(path.into(), body);
            cx.spawn(async move |_| {
                if let Err(e) = sent.await {
                    eprintln!("[norrlog] could not mark {name}: {e}");
                }
            })
            .detach();
        }))
    }

    pub fn new(_cx: &mut Context<Self>) -> Self {
        DashboardView {
            api: None,
            scope: Scope::Fight,
            pane: Pane::Damage,
            bars: Default::default(),
            seen: false,
            current: None,
            on_others: Vec::new(),
            others_at: Instant::now(),
            others_ends: Default::default(),
            class_panel: None,
            class_at: Instant::now(),
            others_tick: None,
            session: None,
            lockouts: None,
            missions: None,
            last_missions: None,
            last_session: None,
            last_lockouts: None,
            notes: [false; 1],
            tasks: Vec::new(),
        }
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        self.api = api;
        self.last_session = None;
        self.last_lockouts = None;
        self.last_missions = None;
        cx.notify();
    }

    fn track(&mut self, t: Task<()>) {
        self.tasks.push(t);
        if self.tasks.len() > 6 {
            self.tasks.drain(..self.tasks.len() - 6);
        }
    }

    /// A snapshot arrived, whichever tab is open.
    pub fn on_snapshot(
        &mut self,
        current: Option<EncounterSummary>,
        on_others: Vec<OnOther>,
        class_panel: Option<ClassPanel>,
        cx: &mut Context<Self>,
    ) {
        self.seen = true;
        self.current = current;
        self.on_others = on_others;
        self.others_at = Instant::now();
        self.class_panel = class_panel;
        self.class_at = self.others_at;
        if self.on_others.is_empty() && self.class_panel.is_none() {
            self.others_tick = None;
        } else if self.others_tick.is_none() {
            self.others_tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(200))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }));
        }
        if self.scope != Scope::Fight
            && self
                .last_session
                .is_none_or(|t| t.elapsed() >= SESSION_POLL)
        {
            self.load_session(cx);
        }
        if crate::features::has("lockouts")
            && self.last_lockouts.is_none_or(|t| t.elapsed() >= SLOW_POLL)
        {
            self.load_lockouts(cx);
        }
        if self.last_missions.is_none_or(|t| t.elapsed() >= SLOW_POLL) {
            self.load_missions(cx);
        }
        cx.notify();
    }

    fn load_session(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_session = Some(Instant::now());
        let scope = self.scope;
        let path = format!(
            "/api/session?scope={}",
            if scope == Scope::Zone {
                "zone"
            } else {
                "session"
            }
        );
        self.track(cx.spawn(async move |this, cx| {
            let Ok(r) = api.get::<SessionReply>(path).await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                // An answer for a scope since switched away from is dropped.
                if v.scope == scope {
                    v.session = Some(r);
                    cx.notify();
                }
            });
        }));
    }

    fn load_lockouts(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_lockouts = Some(Instant::now());
        self.track(cx.spawn(async move |this, cx| {
            let Ok(r) = api.get::<LockoutReport>("/api/lockouts".into()).await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.lockouts = Some(r);
                cx.notify();
            });
        }));
    }

    fn load_missions(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_missions = Some(Instant::now());
        self.track(cx.spawn(async move |this, cx| {
            let Ok(r) = api.get::<ReplayReport>("/api/missions".into()).await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.missions = Some(r);
                cx.notify();
            });
        }));
    }

    /// Whether the mission tracker belongs: always in a game that has
    /// missions, and in any other once the log has shown a replay timer.
    fn missions_shown(&self) -> bool {
        crate::features::has("missions")
            || self
                .missions
                .as_ref()
                .is_some_and(|m| !m.running.is_empty() || !m.ready.is_empty())
    }

    fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if scope == self.scope {
            return;
        }
        self.scope = scope;
        self.session = None;
        if scope != Scope::Fight {
            self.load_session(cx);
        }
        cx.notify();
    }
}

impl Render for DashboardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("dashboard-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .gap_3()
                    .child(band("Combat", "what the parser makes of the fighting"))
                    .child(self.render_combat(cx))
                    .when_some(self.class_panel.as_ref(), |d, p| {
                        d.child(band(&p.class, &p.about)).child(lead().child(
                            crate::class_panel::render(p, self.class_at.elapsed().as_secs_f64()),
                        ))
                    })
                    .child(band(
                        "On others",
                        "your heals over time, dots and slows, by target",
                    ))
                    .child(self.render_on_others())
                    // Legends' alone: live EverQuest has neither (see `features`).
                    .when(crate::features::has("lockouts"), |d| {
                        d.child(band("This week", "resets Tuesday 10:00"))
                            .child(self.render_lockouts(cx))
                    })
                    .when(self.missions_shown(), |d| {
                        d.child(band("Missions", "replay timers, from the log"))
                            .child(self.render_missions())
                    }),
            )
    }
}

/// A row of segmented tabs, `.subtabs`.
fn subtabs() -> Div {
    h_flex()
        .gap_1()
        .p(px(3.))
        .rounded(px(7.))
        .bg(hex(PANEL_2))
        .self_start()
}

fn subtab(
    id: &'static str,
    label: &'static str,
    count: Option<String>,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .gap_1()
        .px_3()
        .py_1()
        .rounded(px(5.))
        .cursor_pointer()
        .when(active, |d| d.bg(hex(BG)).text_color(hex(ACCENT)))
        .when(!active, |d| {
            d.text_color(hex(MUTED))
                .hover(|s| s.bg(wash(TEXT, 0.05)).text_color(hex(TEXT)))
        })
        .child(label)
        .when_some(count, |d, c| d.child(div().text_color(hex(MUTED)).child(c)))
}

/// A tab's count: blank when nothing.
fn count(n: u64) -> Option<String> {
    (n > 0).then(|| num(Some(n as f64)))
}

impl DashboardView {
    fn render_combat(&self, cx: &mut Context<Self>) -> Div {
        let live = self.scope == Scope::Fight;
        let enc = if live {
            self.current.as_ref()
        } else {
            self.session
                .as_ref()
                .filter(|s| s.fights > 0)
                .map(|s| &s.summary)
        };

        let scope_tab = |id, label, s: Scope| {
            subtab(id, label, None, self.scope == s)
                .on_click(cx.listener(move |v, _, _, cx| v.set_scope(s, cx)))
        };
        let scopes = subtabs()
            .child(scope_tab("dash-fight", "This fight", Scope::Fight))
            .child(scope_tab("dash-session", "Session", Scope::Session))
            .child(scope_tab("dash-zone", "This zone", Scope::Zone));

        let (dmg, heal, taken, resisted) = enc.map_or((0, 0, 0, 0), |e| {
            (
                e.damage_to_enemies,
                e.meter.iter().map(|r| r.healing).sum::<u64>(),
                e.meter.iter().map(|r| r.damage_taken).sum::<u64>(),
                e.resists.iter().map(|r| r.resisted).sum::<u64>(),
            )
        });
        let pane_tab = |id, label, p: Pane, n: u64| {
            subtab(id, label, count(n), self.pane == p).on_click(cx.listener(move |v, _, _, cx| {
                v.pane = p;
                cx.notify();
            }))
        };
        let panes = subtabs()
            .child(pane_tab("dash-damage", "Damage", Pane::Damage, dmg))
            .child(pane_tab("dash-healing", "Healing", Pane::Healing, heal))
            .child(pane_tab("dash-taken", "Damage taken", Pane::Taken, taken))
            // Only when something was: most fights resist nothing, and an
            // always-empty tab would be noise.
            .when(resisted > 0, |d| {
                d.child(pane_tab(
                    "dash-resisted",
                    "Resisted",
                    Pane::Resisted,
                    resisted,
                ))
            });

        let (head, body) = match enc {
            None => {
                let title = if live {
                    "No active encounter"
                } else if self.scope == Scope::Zone {
                    "Nothing fought in this zone yet"
                } else {
                    "Nothing fought this session yet"
                };
                let body = match self.pane {
                    Pane::Damage if !self.seen => empty("Waiting for a fight"),
                    Pane::Damage if live => empty("Waiting for combat…"),
                    Pane::Damage => empty("No fights to add up"),
                    Pane::Healing => empty("No healing yet"),
                    Pane::Taken => empty("Nothing has hit you yet"),
                    Pane::Resisted => empty("Nothing resisted"),
                };
                (
                    h_flex().child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(MUTED))
                            .child(title),
                    ),
                    body,
                )
            }
            Some(e) => {
                // A fight running is the snapshot carrying one, not a
                // comparison with the clock: log times are local wall time
                // read as UTC, hours away from the machine's.
                let running = live && self.current.is_some();
                let title = h_flex()
                    .gap_2()
                    .items_center()
                    .when(running, |d| {
                        d.child(
                            div()
                                .size(px(8.))
                                .rounded_full()
                                .bg(hex(HEAL))
                                .with_animation(
                                    "dash-live",
                                    Animation::new(Duration::from_millis(1800))
                                        .repeat()
                                        .with_easing(pulsating_between(0.35, 1.)),
                                    |d, t| d.opacity(t),
                                ),
                        )
                    })
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(e.title.clone()),
                    );
                let meta = format!(
                    "{} dps · {} hps · taken {} · {}",
                    num(Some(e.your_dps)),
                    num(Some(e.your_hps)),
                    num(Some(e.your_damage_taken as f64)),
                    dur(e.duration as f64)
                );
                let body = match self.pane {
                    Pane::Damage => plain_meter(
                        &e.meter,
                        "No damage recorded",
                        Some(&mut self.bars.borrow_mut()),
                        self.on_mark(),
                    ),
                    Pane::Healing => metric(
                        &e.meter,
                        Metric::Healing,
                        "No healing yet",
                        Some(&mut self.bars.borrow_mut()),
                    ),
                    Pane::Taken => metric(
                        &e.meter,
                        Metric::Taken,
                        "No damage taken",
                        Some(&mut self.bars.borrow_mut()),
                    ),
                    Pane::Resisted if e.resists.is_empty() => empty("Nothing resisted"),
                    Pane::Resisted => crate::fight::resists_table(&e.resists),
                };
                (
                    h_flex()
                        .gap_3()
                        .items_baseline()
                        .flex_wrap()
                        .child(title)
                        .child(div().text_color(hex(MUTED)).child(meta)),
                    body,
                )
            }
        };

        // State the denominator: these rates are per second of combat.
        let scope_note = self
            .session
            .as_ref()
            .filter(|s| !live && s.fights > 0)
            .map(|s| {
                let fights = s.fights.to_string();
                let combat = dur(s.combat_seconds as f64);
                let tail = format!(
                    " of combat since {}. Rates are per second of combat, not of elapsed time.",
                    when(Some(s.session_start))
                );
                div()
                    .text_sm()
                    .text_color(hex(MUTED))
                    .child(crate::parts::rich(&[
                        ("Added up over ", false),
                        (&fights, true),
                        (
                            if s.fights == 1 {
                                " fight and "
                            } else {
                                " fights and "
                            },
                            false,
                        ),
                        (&combat, true),
                        (&tail, false),
                    ]))
            });

        lead()
            .child(scopes)
            .child(head)
            .child(panes)
            .child(body)
            .children(scope_note)
    }

    /// One row per target and spell, the soonest to end first. Past the
    /// time it was expected to last and still ticking, or seen only from its
    /// ticks, a row says "ticking" rather than show a number it does not have.
    fn render_on_others(&self) -> Div {
        if self.on_others.is_empty() {
            return lead().child(empty("Nothing of yours is running on anyone."));
        }
        lead().gap_1().children(self.on_others.iter().map(|o| {
            let key = format!("{}:{}", o.target, o.spell);
            let left = o
                .remaining
                .map(|r| self.others_ends.left(&key, r as f64, self.others_at));
            let ticking = !o.worn_off && (o.overrun || left.is_none() || left == Some(0.));
            let share = match (left, o.total) {
                _ if o.worn_off => 0.,
                (Some(l), Some(t)) if t > 0 && !ticking => (l / t as f64).clamp(0., 1.),
                _ => 1.,
            };
            let colour = match o.category.as_str() {
                "heal" => HEAL,
                "damage" | "detrimental" => ENEMY,
                _ => ACCENT,
            };
            let (time, time_colour) = match left {
                _ if o.worn_off => ("worn off".to_string(), ENEMY),
                _ if ticking => ("ticking".to_string(), MUTED),
                Some(l) if l <= 6. => (dur(l), ENEMY),
                Some(l) => (dur(l), TEXT),
                None => ("ticking".to_string(), MUTED),
            };
            div()
                .relative()
                .rounded(px(4.))
                .bg(hex(PANEL_2))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .w(relative(share as f32))
                        .bg(wash(colour, if ticking { 0.12 } else { 0.28 })),
                )
                .child(
                    h_flex()
                        .relative()
                        .px_2()
                        .py(px(3.))
                        .gap_2()
                        .child(div().text_color(hex(TEXT)).child(o.target.clone()))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .text_sm()
                                .child(div().text_color(hex(colour)).child(o.spell.clone()))
                                // Where the countdown's length comes from.
                                .when(o.samples > 0, |d| {
                                    d.child(div().truncate().text_color(hex(MUTED)).child(format!(
                                        "{} typical, from your last {} wear-off{}",
                                        dur(o.total.unwrap_or(0) as f64),
                                        o.samples,
                                        if o.samples == 1 { "" } else { "s" }
                                    )))
                                }),
                        )
                        .child(div().text_color(hex(time_colour)).child(time)),
                )
        }))
    }

    fn render_lockouts(&self, cx: &mut Context<Self>) -> Div {
        let toggle = cx.listener(|v, _, _, cx| {
            v.notes[0] = !v.notes[0];
            cx.notify();
        });
        let notes = note(
            "dash-lock-note",
            self.notes[0],
            "W = weekly cleared (full loot taken, resets Tuesday 10:00) · D = daily cleared (single item, resets 10:00). \
             Difficulty comes from the zone name. Credit follows participation, not the killing blow — the game often \
             credits a charmed pet.",
            toggle,
        );
        let Some(d) = &self.lockouts else {
            return lead()
                .child(lock_title(None))
                .child(empty("No boss kills recorded yet"))
                .child(notes);
        };
        let v = &d.void_currency;
        let cells: HashMap<(&str, u8), &norrlog_api::LockoutCell> = d
            .cells
            .iter()
            .map(|c| ((c.boss.as_str(), c.difficulty), c))
            .collect();
        let diffs = 0..=d.max_difficulty;
        const BOSS_W: f32 = 210.;
        const CELL_W: f32 = 66.;

        let head = h_flex()
            .gap(px(7.))
            .text_xs()
            .text_color(hex(MUTED))
            .child(div().w(px(BOSS_W)).child("Boss"))
            .children(diffs.clone().map(|i| {
                div()
                    .w(px(CELL_W))
                    .flex()
                    .justify_center()
                    .child(format!("d{i}"))
            }))
            .child(
                div()
                    .id("dash-vt-head")
                    .w(px(40.))
                    .flex()
                    .justify_center()
                    .child("VT")
                    .tooltip(|window, cx| {
                        Tooltip::new("Void-Touched Potential earned from this raid this week")
                            .build(window, cx)
                    }),
            )
            .child(
                div()
                    .id("dash-vf-head")
                    .w(px(40.))
                    .flex()
                    .justify_center()
                    .child("VF")
                    .tooltip(|window, cx| {
                        Tooltip::new("Void Fragment of the Beyond earned from this raid this week")
                            .build(window, cx)
                    }),
            );
        let f = &d.void_fragment;

        let rows = d.bosses.iter().enumerate().map(|(bi, b)| {
            let tds = diffs.clone().map(|i| {
                let c = cells.get(&(b.as_str(), i));
                let (w, dd) = c.map_or((false, false), |c| (c.weekly_done, c.daily_done));
                let title: SharedString =
                    match c.and_then(|c| c.last_kill.map(|t| (t, c.kills_this_week))) {
                        Some((t, n)) => {
                            format!(
                                "last killed {}{}",
                                when(Some(t)),
                                if n > 0 {
                                    format!(" · {n} this week")
                                } else {
                                    String::new()
                                }
                            )
                        }
                        None => "not killed".into(),
                    }
                    .into();
                h_flex()
                    .id(SharedString::from(format!("dash-lock-{bi}-{i}")))
                    .w(px(CELL_W))
                    .justify_center()
                    .gap(px(5.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(hex(BORDER))
                    .bg(hex(PANEL_2))
                    .when(!w && !dd, |d| d.opacity(0.45))
                    .child(mark("W", w, ACCENT))
                    .child(mark("D", dd, HEAL))
                    .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            });
            // The reward is per boss per week, so it sits on the boss's row.
            let won = v
                .this_week
                .iter()
                .find(|g| g.boss.as_deref() == Some(b.as_str()));
            let badge = won.map(|g| {
                let title: SharedString =
                    format!("Void-Touched Potential earned here {}", when(Some(g.at))).into();
                div()
                    .id(SharedString::from(format!("dash-vt-{bi}")))
                    .size(px(28.))
                    .rounded(px(4.))
                    .child(tag("VT", ACCENT))
                    .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            });
            let frag = f
                .this_week
                .iter()
                .find(|g| g.boss.as_deref() == Some(b.as_str()))
                .map(|g| {
                    let title: SharedString = format!(
                        "Void Fragment of the Beyond earned here {}",
                        when(Some(g.at))
                    )
                    .into();
                    div()
                        .id(SharedString::from(format!("dash-vf-{bi}")))
                        .child(tag("VF", HEAL))
                        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                });
            h_flex()
                .gap(px(7.))
                .child(
                    div()
                        .w(px(BOSS_W))
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(b.clone()),
                )
                .children(tds)
                .child(h_flex().w(px(40.)).justify_center().children(badge))
                .child(h_flex().w(px(40.)).justify_center().children(frag))
        });

        let now = now_log();
        lead()
            .child(lock_title(Some(d)))
            .child(
                div().id("dash-lock-scroll").overflow_x_scroll().child(
                    v_flex()
                        .gap(px(5.))
                        .child(head)
                        .children(rows)
                        .when(d.bosses.is_empty(), |t| {
                            t.child(empty("No boss kills recorded yet"))
                        }),
                ),
            )
            .child(hint(format!(
                "Weekly reset in {} ({}) · daily in {}",
                until(d.week_end, now),
                when(Some(d.week_end)),
                until(d.day_end, now)
            )))
            .child(notes)
    }

    /// Each mission on a replay timer: a bar filling toward when it can be
    /// done again, then a day listed as ready.
    fn render_missions(&self) -> Div {
        let Some(m) = &self.missions else {
            return lead().child(empty("Reading the log for replay timers…"));
        };
        let now = now_log();
        // A timer the server listed as running may have run out since.
        let (running, ready): (Vec<&ReplayTimer>, Vec<&ReplayTimer>) =
            m.running.iter().partition(|t| t.ready_at > now);
        let ready: Vec<&ReplayTimer> = ready.into_iter().rev().chain(&m.ready).collect();
        if running.is_empty() && ready.is_empty() {
            return lead().child(empty(
                "No missions on a replay timer. One shows here when the game gives it.",
            ));
        }
        let rows = running
            .iter()
            .map(|t| mission_row(t, now, false))
            .chain(ready.iter().map(|t| mission_row(t, now, true)));
        lead().child(v_flex().gap_1().children(rows))
    }
}

/// One mission's row: how far through its replay timer, and when it is
/// ready; or, run out, since when.
fn mission_row(t: &ReplayTimer, now: i64, ready: bool) -> Div {
    let share = if ready {
        1.
    } else {
        t.set_at
            .filter(|&s| t.ready_at > s)
            .map_or(0., |s| (now - s) as f64 / (t.ready_at - s) as f64)
            .clamp(0., 1.)
    };
    let right = if ready {
        h_flex()
            .gap_2()
            .child(
                div()
                    .text_color(hex(MUTED))
                    .child(format!("since {}", clock(t.ready_at, now))),
            )
            .child(tag("ready", OK))
    } else {
        h_flex()
            .gap_3()
            .child(div().text_color(hex(MUTED)).child(clock(t.ready_at, now)))
            .child(
                div()
                    .min_w(px(64.))
                    .flex()
                    .justify_end()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(until(t.ready_at, now)),
            )
    };
    crate::parts::bar_row(
        share,
        fill(if ready { ROW_YOU } else { ROW }),
        t.task.clone(),
        right,
    )
}

/// A log-clock time as the hour, with the weekday when it is not within
/// the next or last day.
fn clock(ts: i64, now: i64) -> String {
    let Some(d) = chrono::DateTime::from_timestamp(ts, 0) else {
        return String::new();
    };
    if (ts - now).abs() < 20 * 3_600 {
        d.format("%H:%M").to_string()
    } else {
        d.format("%a %H:%M").to_string()
    }
}

/// `.card.lead`.
fn lead() -> Div {
    v_flex()
        .gap_3()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
}

fn empty(text: &'static str) -> Div {
    div().py_2().text_color(hex(MUTED)).child(text)
}

/// One of a cell's two lockouts.
fn mark(letter: &'static str, on: bool, color: u32) -> Div {
    div()
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .when(on, |d| d.bg(hex(color)).text_color(hex(BG)))
        .when(!on, |d| {
            d.border_1()
                .border_color(hex(BORDER))
                .text_color(hex(MUTED))
        })
        .child(letter)
}

/// The card title and its period line, whose hover names which boss paid
/// each void currency and which tasks are taken but unpaid.
fn lock_title(d: Option<&LockoutReport>) -> Div {
    let title = div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hex(MUTED))
        .child("WEEKLY & DAILY LOCKOUTS");
    let Some(d) = d else {
        return h_flex().child(title);
    };
    let tip = (d.void_currency.cap > 0 || d.void_fragment.cap > 0).then(|| void_tip(d));
    h_flex()
        .gap_1()
        .items_baseline()
        .flex_wrap()
        .child(title)
        .child(
            div()
                .id("dash-lock-period")
                .text_sm()
                .text_color(hex(MUTED))
                .child(period_line(d))
                .when_some(tip, |el, t| {
                    let t: SharedString = t.into();
                    el.tooltip(move |window, cx| Tooltip::new(t.clone()).build(window, cx))
                }),
        )
}

/// ` — week of …`, as `lock-period` reads.
fn period_line(d: &LockoutReport) -> String {
    let void = format!(
        "{}{}",
        reward_line("void-touched", &d.void_currency),
        reward_line("void fragments", &d.void_fragment)
    );
    let week = when(Some(d.week_start));
    format!(
        " — week of {} · weekly {}/{}, daily {}/{} · {} kills this week, {} today{void}{}",
        week.get(..10).unwrap_or(&week),
        d.weekly_cleared,
        d.total_cells,
        d.daily_cleared,
        d.total_cells,
        d.kills_this_week,
        d.kills_today,
        if d.current_build.is_empty() {
            String::new()
        } else {
            format!(" · as {}", d.current_build)
        }
    )
}

/// ` · <label> n/cap (k left), m open`, or nothing for a game without it.
fn reward_line(label: &str, v: &norrlog_api::VoidCurrency) -> String {
    if v.cap > 0 {
        format!(
            " · {label} {}/{}{}{}",
            v.earned_this_week,
            v.cap,
            if v.remaining > 0 {
                format!(" ({} left)", v.remaining)
            } else {
                " (capped)".into()
            },
            if v.open_this_week.is_empty() {
                String::new()
            } else {
                format!(", {} open", v.open_this_week.len())
            }
        )
    } else {
        String::new()
    }
}

fn void_tip(d: &LockoutReport) -> String {
    let mut parts = Vec::new();
    for (name, v) in [
        ("Void-Touched Potential", &d.void_currency),
        ("Void Fragment of the Beyond", &d.void_fragment),
    ] {
        if v.cap > 0 {
            parts.push(reward_tip(name, v));
        }
    }
    parts.join("\n\n")
}

fn reward_tip(name: &str, v: &norrlog_api::VoidCurrency) -> String {
    let paid: Vec<String> = v
        .this_week
        .iter()
        .map(|g| {
            format!(
                "  {} — {}",
                when(Some(g.at)),
                g.boss.as_deref().unwrap_or("source unknown")
            )
        })
        .collect();
    let open: Vec<String> = v
        .open_this_week
        .iter()
        .map(|o| {
            format!(
                "  {} — taken {}, not yet paid",
                o.boss,
                when(Some(o.assigned))
            )
        })
        .collect();
    let mut parts = vec![format!(
        "{name}: {}/{} this week, cap read off play rather than stated by the game.",
        v.earned_this_week, v.cap
    )];
    if !paid.is_empty() {
        parts.push(format!("Earned:\n{}", paid.join("\n")));
    }
    if !open.is_empty() {
        parts.push(format!("Still open:\n{}", open.join("\n")));
    }
    parts.join("\n")
}
