//! Achievements in the Quest Tracker: the game's achievements dump
//! (`/outputfile achievements`), with the named kills the log shows since it
//! was written ticked on top.
//!
//! `/api/achievements` is fetched when the section opens and once a minute
//! while it is on screen: the dump is large and changes only when the player
//! writes a new one, and the kills on top of it do not need to be instant.

use crate::api::Api;
use crate::format::dur;
use crate::parts::{band, card, dim, empty, hint};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable, h_flex, v_flex};
use norrlog_api::AchievementsReply;
use norrlog_api::achievements::{Achievement, Category, State};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(60);

/// A filter chip: its label, and whether a heading belongs.
type Filter = (&'static str, fn(&Category) -> bool);

/// The quick filters.
const FILTERS: &[Filter] = &[
    ("All", |_| true),
    ("Events", |c| c.expansion == "Events"),
    ("Hunter", |c| c.kind == "Hunter" || c.kind == "Hunts"),
    ("Hero's Journey", |c| c.expansion == "The Hero's Journey"),
    ("Slayer", |c| c.expansion == "Slayer"),
    ("Raids", |c| c.kind == "Raids"),
    ("Missions", |c| {
        c.kind == "Missions" || c.kind == "Conquests" || c.kind == "Conquest"
    }),
    ("Quests", |c| c.kind == "Quests"),
    ("Collections", |c| c.kind == "Collections"),
    ("Exploration", |c| c.kind == "Exploration"),
    ("Progression", |c| c.kind == "Progression"),
    ("Tradeskill", |c| c.expansion == "Tradeskill"),
    ("Overseer", |c| c.expansion == "Overseer"),
    ("General", |c| {
        c.expansion == "General" || c.kind == "General"
    }),
];

pub struct AchievementsView {
    api: Option<Api>,
    reply: Option<AchievementsReply>,
    error: Option<String>,
    filter: usize,
    hide_done: bool,
    search: Entity<InputState>,
    /// Headings opened or folded by hand, against the default.
    flipped: HashSet<String>,
    /// Achievements whose objectives are showing.
    open: HashSet<String>,
    last_load: Option<Instant>,
    loading: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl AchievementsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search achievements and objectives…")
        });
        let subs = vec![cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                cx.notify();
            }
        })];
        AchievementsView {
            api: None,
            reply: None,
            error: None,
            filter: 0,
            hide_done: true,
            search,
            flipped: HashSet::new(),
            open: HashSet::new(),
            last_load: None,
            loading: None,
            _subs: subs,
        }
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        self.api = api;
        self.last_load = None;
        cx.notify();
    }

    pub fn on_snapshot(&mut self, visible: bool, cx: &mut Context<Self>) {
        if visible && self.last_load.is_none_or(|t| t.elapsed() >= REFRESH) {
            self.load(cx);
        }
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        self.loading = Some(cx.spawn(async move |this, cx| {
            let got = api
                .get::<AchievementsReply>("/api/achievements".into())
                .await;
            let _ = this.update(cx, |v, cx| {
                match got {
                    Ok(r) => {
                        v.reply = Some(r);
                        v.error = None;
                    }
                    Err(e) => v.error = Some(e),
                }
                cx.notify();
            });
        }));
    }

    fn render_achievement(
        &self,
        key: String,
        a: &Achievement,
        query: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (met, total) = a.progress();
        let done = a.met();
        let since = a.state != State::Done && done;
        let open = self.open.contains(&key) || (!query.is_empty() && !matches(&a.name, query));
        let toggle = {
            let key = key.clone();
            cx.listener(move |v, _: &ClickEvent, _, cx| {
                if !v.open.remove(&key) {
                    v.open.insert(key.clone());
                }
                cx.notify();
            })
        };
        let colour = match (done, a.state) {
            (true, _) => OK,
            (false, State::Locked) => MUTED,
            _ => TEXT,
        };
        let head = h_flex()
            .id(SharedString::from(format!("ach-{key}")))
            .gap_2()
            .items_center()
            .when(total > 0, |d| d.cursor_pointer().on_click(toggle))
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .text_color(hex(MUTED))
                    .child(if total == 0 {
                        ""
                    } else if open {
                        "▾"
                    } else {
                        "▸"
                    }),
            )
            .child(
                div()
                    .w(px(16.))
                    .flex_none()
                    .text_color(hex(OK))
                    .child(if done { "✓" } else { "" }),
            )
            .child(div().text_color(hex(colour)).child(a.name.clone()))
            .when(total > 1, |d| {
                d.child(dim(format!("{met} of {total}")).text_sm())
            })
            .when(a.state == State::Locked, |d| {
                d.child(dim("locked").text_sm())
            })
            .when(since, |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(hex(ACCENT))
                        .child("done since the dump"),
                )
            });
        let objectives = open.then(|| {
            v_flex().pl(px(38.)).gap(px(2.)).children(
                a.objectives
                    .iter()
                    .filter(|o| !(self.hide_done && o.met() && !o.heading))
                    .map(|o| {
                        if o.heading {
                            return dim(o.text.clone())
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .into_any_element();
                        }
                        h_flex()
                            .gap_2()
                            .when(o.nested, |d| d.pl(px(14.)))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_none()
                                    .text_color(hex(if o.met() { OK } else { MUTED }))
                                    .child(if o.met() { "✓" } else { "○" }),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(hex(if o.met() { MUTED } else { TEXT }))
                                    .child(o.text.clone()),
                            )
                            .when(o.killed, |d| {
                                d.child(
                                    div()
                                        .text_sm()
                                        .text_color(hex(ACCENT))
                                        .child("killed since the dump"),
                                )
                            })
                            .into_any_element()
                    }),
            )
        });
        v_flex()
            .gap_1()
            .child(head)
            .children(objectives)
            .into_any_element()
    }
}

fn matches(text: &str, query: &str) -> bool {
    text.to_lowercase().contains(query)
}

/// Whether an achievement shows: not hidden as done, and matching the search
/// by its name or any of its objectives.
fn shown(a: &Achievement, hide_done: bool, query: &str) -> bool {
    !(hide_done && a.met())
        && (query.is_empty()
            || matches(&a.name, query)
            || a.objectives.iter().any(|o| matches(&o.text, query)))
}

impl Render for AchievementsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = |body: AnyElement| {
            div()
                .id("ach-scroll")
                .size_full()
                .overflow_y_scrollbar()
                .child(card("Achievements").text_base().child(body))
                .into_any_element()
        };
        let Some(reply) = self.reply.clone() else {
            return shell(
                hint(
                    self.error
                        .clone()
                        .unwrap_or_else(|| "Reading the achievements dump…".into()),
                )
                .into_any_element(),
            );
        };
        if !reply.read {
            return shell(
                hint(
                    "No achievements dump for this character yet. Type /outputfile achievements in \
                     game (and /outputfile inventory, which tells Norrlog where your dumps are).",
                )
                .into_any_element(),
            );
        }

        let query = self.search.read(cx).value().trim().to_lowercase();
        let filter = self.filter.min(FILTERS.len() - 1);
        let wanted = FILTERS[filter].1;
        let (all_met, all_total) = reply.categories.iter().fold((0, 0), |(m, t), c| {
            let (a, b) = c.progress();
            (m + a, t + b)
        });

        let chips = h_flex()
            .gap_2()
            .flex_wrap()
            .children(FILTERS.iter().enumerate().map(|(i, (name, _))| {
                Button::new(SharedString::from(format!("achf-{i}")))
                    .label(*name)
                    .small()
                    .when(i == filter, |b| b.primary())
                    .when(i != filter, |b| b.ghost())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.filter = i;
                        v.flipped.clear();
                        cx.notify();
                    }))
            }));
        let hide = self.hide_done;
        let status = format!(
            "Dump {}{}.",
            reply
                .age_seconds
                .map(|a| format!("{} old", dur(a as f64)))
                .unwrap_or_else(|| "read".into()),
            match reply.killed_since {
                0 => String::new(),
                1 => "; 1 named kill since it ticked".into(),
                n => format!("; {n} named kills since it ticked"),
            }
        );
        let tools = h_flex()
            .gap_3()
            .items_center()
            .child(div().w(px(320.)).child(Input::new(&self.search).small()))
            .child(
                Button::new("ach-hide")
                    .label(if hide { "Show done" } else { "Hide done" })
                    .small()
                    .ghost()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.hide_done = !v.hide_done;
                        cx.notify();
                    })),
            )
            .child(dim(status).text_sm());

        // A heading opens by default once the list is narrowed; with
        // everything showing there are hundreds, so they start folded.
        let narrowed = filter != 0 || !query.is_empty();
        let mut sections: Vec<AnyElement> = Vec::new();
        for (ci, c) in reply.categories.iter().enumerate() {
            if !wanted(c) {
                continue;
            }
            let rows: Vec<(usize, &Achievement)> = c
                .achievements
                .iter()
                .enumerate()
                .filter(|(_, a)| shown(a, hide, &query))
                .collect();
            if rows.is_empty() {
                continue;
            }
            let key = format!("{ci}");
            let open = narrowed != self.flipped.contains(&key);
            let (met, total) = c.progress();
            let title = if c.kind.is_empty() {
                c.expansion.clone()
            } else {
                format!("{}: {}", c.expansion, c.kind)
            };
            let toggle = {
                let key = key.clone();
                cx.listener(move |v, _: &ClickEvent, _, cx| {
                    if !v.flipped.remove(&key) {
                        v.flipped.insert(key.clone());
                    }
                    cx.notify();
                })
            };
            let head = h_flex()
                .id(SharedString::from(format!("achc-{ci}")))
                .gap_2()
                .items_center()
                .cursor_pointer()
                .on_click(toggle)
                .child(div().w(px(14.)).text_color(hex(MUTED)).child(if open {
                    "▾"
                } else {
                    "▸"
                }))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(if met == total { OK } else { TEXT }))
                        .child(title),
                )
                .child(dim(format!("{met} of {total}")).text_sm())
                .child(dim(format!("{} showing", rows.len())).text_sm());
            let body = open.then(|| {
                v_flex().pl(px(22.)).gap_1().children(
                    rows.into_iter()
                        .map(|(ai, a)| self.render_achievement(format!("{ci}-{ai}"), a, &query, cx))
                        .collect::<Vec<_>>(),
                )
            });
            sections.push(
                v_flex()
                    .gap_1()
                    .child(head)
                    .children(body)
                    .into_any_element(),
            );
        }

        let list = if sections.is_empty() {
            empty(if hide {
                "Nothing left to do here."
            } else {
                "Nothing matches."
            })
            .into_any_element()
        } else {
            v_flex().gap_2().children(sections).into_any_element()
        };
        shell(
            v_flex()
                .gap_3()
                .child(band(
                    "Achievements",
                    &format!("{all_met} of {all_total} done, from /outputfile achievements"),
                ))
                .child(chips)
                .child(tools)
                .child(list)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Achievement, Category, FILTERS, State, shown};

    #[test]
    fn the_quick_filters_find_their_headings() {
        let cat = |e: &str, k: &str| Category {
            expansion: e.into(),
            kind: k.into(),
            achievements: vec![],
        };
        let pick = |name: &str| FILTERS.iter().find(|f| f.0 == name).unwrap().1;
        assert!(pick("Hunter")(&cat("Torment of Velious", "Hunts")));
        assert!(pick("Hunter")(&cat("EverQuest", "Hunter")));
        assert!(pick("Events")(&cat("Events", "Seasonal")));
        assert!(!pick("Events")(&cat("Torment of Velious", "Quests")));
        assert!(pick("Hero's Journey")(&cat(
            "The Hero's Journey",
            "Progression"
        )));
    }

    #[test]
    fn search_matches_an_objective_and_done_ones_hide() {
        let o = |text: &str, done| norrlog_api::achievements::Objective {
            text: text.into(),
            done,
            ..Default::default()
        };
        let a = [Category {
            expansion: "X".into(),
            kind: "Hunts".into(),
            achievements: vec![
                Achievement {
                    name: "Hunter of The Eastern Wastes".into(),
                    state: State::Open,
                    objectives: vec![o("Bolman", false)],
                },
                Achievement {
                    name: "Done One".into(),
                    state: State::Done,
                    objectives: vec![],
                },
            ],
        }];
        let hunter = &a[0].achievements[0];
        assert!(shown(hunter, true, "bolman"));
        assert!(!shown(hunter, true, "sofia"));
        assert!(!shown(&a[0].achievements[1], true, ""));
        assert!(shown(&a[0].achievements[1], false, ""));
    }
}
