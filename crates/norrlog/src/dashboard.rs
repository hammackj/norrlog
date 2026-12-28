//! Dashboard: the Combat box (one fight, the session or this zone, by
//! damage, healing or damage taken), the class module and your spells
//! running on others; in EverQuest Legends, the dungeon crawl you are in.
//!
//! Every snapshot, whichever tab is open: the live fight is taken from it,
//! and `/api/session` is asked again (at most every 2 s, and only while
//! Session or This zone is selected). A failed fetch keeps what was there.

use crate::api::Api;
use crate::fight::{Metric, metric, plain_meter};
use crate::format::{dur, num, when};
use crate::parts::{BarAnim, band};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{h_flex, v_flex};
use norrlog_api::{
    ClassPanel, CrawlReport, CrawlRun, EncounterSummary, LiveCrawl, OnOther, RareTimer,
    SessionReply,
};
use std::time::{Duration, Instant};

const SESSION_POLL: Duration = Duration::from_secs(2);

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
    last_session: Option<Instant>,
    /// Rares killed in the instance you are in, from the snapshot.
    rare_timers: Vec<RareTimer>,
    /// The dungeon crawl you are in, from the snapshot.
    crawl: Option<LiveCrawl>,
    /// Your past runs, asked for when a crawl starts or completes, and
    /// which crawl they were asked for.
    crawl_past: Option<Vec<CrawlRun>>,
    crawl_key: Option<(String, i64, bool)>,
    /// The instance you said is not a crawl (its label and when it was
    /// entered): its box is put away unless it completes after all.
    not_a_crawl: Option<(String, i64)>,
    /// Which box's picture was last copied or saved ("crawl", "rares"),
    /// and what came of it: "image", "saved" or why it failed.
    exported: Option<(&'static str, Result<&'static str, String>)>,
    /// A mark from the meter that did not save, shown under it.
    mark_note: crate::fight::MarkNote,
    tasks: Vec<Task<()>>,
}

impl DashboardView {
    /// Right-clicking a meter row marks it in the daemon, which republishes
    /// the snapshot this view is already following. A save that failed is
    /// said under the meter until the next mark, as the republished meter
    /// shows the mark either way.
    fn on_mark(&self, cx: &mut Context<Self>) -> Option<crate::fight::OnMark> {
        let api = self.api.clone()?;
        let view = cx.entity().downgrade();
        Some(std::rc::Rc::new(move |name, ask, cx| {
            let (path, body) = ask.request(&name);
            let sent = api.post_json(path.into(), body);
            let view = view.clone();
            cx.spawn(async move |cx| {
                let sent = sent.await;
                let _ = view.update(cx, |v, cx| {
                    v.mark_note.after(&name, &sent);
                    cx.notify();
                });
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
            last_session: None,
            crawl: None,
            rare_timers: Vec::new(),
            crawl_past: None,
            crawl_key: None,
            exported: None,
            not_a_crawl: not_a_crawl_saved(),
            mark_note: Default::default(),
            tasks: Vec::new(),
        }
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        self.api = api;
        self.last_session = None;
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
        crawl: Option<LiveCrawl>,
        rare_timers: Vec<RareTimer>,
        cx: &mut Context<Self>,
    ) {
        self.seen = true;
        self.rare_timers = if crate::features::has("crawls") {
            rare_timers
        } else {
            Vec::new()
        };
        self.on_crawl(crawl.filter(|_| crate::features::has("crawls")), cx);
        self.current = current;
        self.on_others = on_others;
        self.others_at = Instant::now();
        self.class_panel = class_panel;
        self.class_at = self.others_at;
        if self.on_others.is_empty()
            && self.class_panel.is_none()
            && self.crawl.is_none()
            && self.rare_timers.is_empty()
        {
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
        cx.notify();
    }

    /// The crawl from a snapshot. Past runs are asked for again when a new
    /// crawl starts and when it completes (it is among them then).
    fn on_crawl(&mut self, crawl: Option<LiveCrawl>, cx: &mut Context<Self>) {
        let key = crawl
            .as_ref()
            .map(|c| (c.run.label.clone(), c.run.started, c.done));
        self.crawl = crawl;
        if key == self.crawl_key {
            return;
        }
        let new_run =
            key.as_ref().map(|k| (&k.0, k.1)) != self.crawl_key.as_ref().map(|k| (&k.0, k.1));
        self.crawl_key = key.clone();
        if new_run {
            self.crawl_past = None;
        }
        let (Some(api), Some(_)) = (self.api.clone(), key.clone()) else {
            return;
        };
        self.track(cx.spawn(async move |this, cx| {
            let Ok(r) = api.get::<CrawlReport>("/api/crawls".into()).await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                if v.crawl_key == key {
                    v.crawl_past = Some(r.every);
                    cx.notify();
                }
            });
        }));
    }

    /// Whether the box is put away: you said this instance is not a crawl,
    /// and no completion line has said otherwise.
    fn put_away(&self, c: &LiveCrawl) -> bool {
        !c.done
            && self
                .not_a_crawl
                .as_ref()
                .is_some_and(|(l, t)| *l == c.run.label && *t == c.run.started)
    }

    /// Mark the instance you are in as not a crawl, or take that back;
    /// kept in the settings so a restart remembers it.
    fn set_not_a_crawl(&mut self, mark: Option<(String, i64)>, cx: &mut Context<Self>) {
        let saved = mark
            .as_ref()
            .map_or(String::new(), |(l, t)| format!("{l}\t{t}"));
        let mut patch = serde_json::Map::new();
        patch.insert("notACrawl".into(), saved.into());
        let _ = crate::config::save_patch(patch);
        self.not_a_crawl = mark;
        cx.notify();
    }

    /// The crawl box's buttons: Not a crawl while it might be farmed, then
    /// its pictures.
    fn render_crawl_buttons(
        &self,
        live: &LiveCrawl,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use gpui_component::Sizable as _;
        use gpui_component::button::{Button, ButtonVariants as _};
        let mut out = Vec::new();
        if !live.done {
            let key = (live.run.label.clone(), live.run.started);
            out.push(
                Button::new("crawl-not-a-crawl")
                    .label("Not a crawl")
                    .small()
                    .ghost()
                    .tooltip("Farming, not a dungeon crawl: put this box away for this instance")
                    .on_click(
                        cx.listener(move |v, _, _, cx| v.set_not_a_crawl(Some(key.clone()), cx)),
                    )
                    .into_any_element(),
            );
        }
        let card = crate::live_crawl::card(live, self.crawl_past.as_deref(), now);
        out.extend(self.render_picture_buttons(
            "crawl",
            card,
            "crawl-progress.png",
            "this run so far",
            cx,
        ));
        out
    }

    /// Copy image and Save image for one of the boxes: `card` is drawn as
    /// it stands when clicked.
    fn render_picture_buttons(
        &self,
        which: &'static str,
        card: crate::bestiary_export::Card,
        file: &'static str,
        thing: &'static str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use gpui_component::Sizable as _;
        use gpui_component::button::{Button, ButtonVariants as _};
        let mine = self
            .exported
            .as_ref()
            .filter(|(w, _)| *w == which)
            .map(|(_, r)| r);
        let mut out = Vec::new();
        if let Some(Err(e)) = mine {
            out.push(
                div()
                    .text_xs()
                    .text_color(hex(ENEMY))
                    .child(e.clone())
                    .into_any_element(),
            );
        }
        for (label, save) in [("Copy image", false), ("Save image…", true)] {
            let card = card.clone();
            let shown = match mine {
                Some(Ok("saved")) if save => "Saved",
                Some(Ok("image")) if !save => "Copied",
                _ => label,
            };
            let id = SharedString::from(format!("{which}-{}", if save { "save" } else { "copy" }));
            out.push(
                Button::new(id)
                    .label(shown)
                    .small()
                    .ghost()
                    .tooltip(if save {
                        format!("Save {thing} as a PNG")
                    } else {
                        format!("Copy {thing} as a picture to paste into chat")
                    })
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let card = card.clone();
                        let path = save.then(|| {
                            let dir = std::env::var_os("HOME")
                                .or_else(|| std::env::var_os("USERPROFILE"))
                                .map(std::path::PathBuf::from)
                                .unwrap_or_else(|| ".".into());
                            cx.prompt_for_new_path(&dir, Some(file))
                        });
                        // Detached: a save dialog can stay open as long as
                        // the user likes, and a dropped task would cancel it.
                        cx.spawn_in(window, async move |this, cx| {
                            let path = match path {
                                Some(rx) => match rx.await {
                                    Ok(Ok(Some(p))) => Some(p),
                                    _ => return,
                                },
                                None => None,
                            };
                            let made = cx
                                .background_spawn(async move {
                                    let png = crate::bestiary_export::png(&card)?;
                                    if let Some(p) = &path {
                                        std::fs::write(p, &png).map_err(|e| e.to_string())?;
                                        return Ok(None);
                                    }
                                    match crate::meter_export::copy_png_natively(&png) {
                                        Some(done) => done.map(|()| None),
                                        None => Ok(Some(png)),
                                    }
                                })
                                .await;
                            let _ = this.update(cx, |v, cx| {
                                v.exported = Some((
                                    which,
                                    match made {
                                        Ok(_) if save => Ok("saved"),
                                        Ok(Some(png)) => {
                                            cx.write_to_clipboard(ClipboardItem::new_image(
                                                &Image::from_bytes(ImageFormat::Png, png),
                                            ));
                                            Ok("image")
                                        }
                                        Ok(None) => Ok("image"),
                                        Err(e) => Err(e),
                                    },
                                ));
                                cx.notify();
                            });
                        })
                        .detach();
                    }))
                    .into_any_element(),
            );
        }
        out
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
                    .when_some(self.crawl.as_ref().filter(|c| self.put_away(c)), |d, _| {
                        use gpui_component::Sizable as _;
                        use gpui_component::button::{Button, ButtonVariants as _};
                        d.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .text_xs()
                                .text_color(hex(MUTED))
                                .child("This instance is marked not a dungeon crawl.")
                                .child(
                                    Button::new("crawl-is-a-crawl")
                                        .label("Show it")
                                        .small()
                                        .ghost()
                                        .on_click(
                                            cx.listener(|v, _, _, cx| v.set_not_a_crawl(None, cx)),
                                        ),
                                ),
                        )
                    })
                    .when_some(self.crawl.as_ref().filter(|c| !self.put_away(c)), |d, c| {
                        // Log time: the player's clock read as UTC.
                        let now = chrono::Local::now().naive_local().and_utc().timestamp();
                        // A crawl and an instance made to farm read alike
                        // until the crawl's completion line.
                        d.child(if c.done {
                            band("Dungeon crawl", "this run, against your past crawls of it")
                        } else {
                            band(
                                "This instance",
                                "so far, against your past crawls of it: a crawl, \
                                 or farmed, the log cannot tell until one completes",
                            )
                        })
                        .child(crate::live_crawl::render(
                            c,
                            self.crawl_past.as_deref(),
                            now,
                            self.render_crawl_buttons(c, now, cx),
                        ))
                    })
                    .when(!self.rare_timers.is_empty(), |d| {
                        let now = chrono::Local::now().naive_local().and_utc().timestamp();
                        d.child(band(
                            "Rare spawns",
                            "when each rare you killed in this instance should be back",
                        ))
                        .child(crate::rare_timers::render(
                            &self.rare_timers,
                            now,
                            self.render_picture_buttons(
                                "rares",
                                crate::rare_timers::card(&self.rare_timers, now),
                                "rare-spawns.png",
                                "the rare spawns",
                                cx,
                            ),
                        ))
                    })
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
                    .child(self.render_on_others()),
            )
    }
}

/// The instance the settings say is not a crawl.
fn not_a_crawl_saved() -> Option<(String, i64)> {
    let saved = crate::config::ParserConfig::load().not_a_crawl;
    let (label, at) = saved.split_once('\t')?;
    Some((label.to_string(), at.parse().ok()?))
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
                    Pane::Damage => {
                        let on_mark = self.on_mark(cx);
                        let meter = plain_meter(
                            &e.meter,
                            "No damage recorded",
                            Some(&mut self.bars.borrow_mut()),
                            on_mark,
                        );
                        match self.mark_note.text() {
                            Some(note) => v_flex()
                                .gap_2()
                                .child(meter)
                                .child(crate::fight::MarkNote::line(note)),
                            None => meter,
                        }
                    }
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
