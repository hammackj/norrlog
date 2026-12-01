//! Quest lines in the Quest Tracker: a long quest as a tree, ticked off from
//! the log, the bags and the player's own ticks.
//!
//! `/api/questlines` is fetched when the tab opens and every ten seconds
//! while it is on screen. Clicking a line's box ticks it by hand
//! (`/api/questlines/tick`), for what the log cannot show: a trophy handed
//! over, a skill learned before the log began.

use crate::api::{Api, query};
use crate::format::dur;
use crate::parts::{band, card, dim, empty, hint, open_web};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable, h_flex, v_flex};
use norrlog_api::{LineState, Need, QuestlineReply};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(10);

pub struct QuestlineView {
    api: Option<Api>,
    reply: Option<QuestlineReply>,
    /// The quest line shown; the first the daemon lists when none is chosen.
    chosen: Option<String>,
    /// Lines whose parts are showing.
    open: HashSet<String>,
    /// Lines the player has folded since the first draw, so a refresh does
    /// not open them again.
    seeded: bool,
    hide_done: bool,
    last_load: Option<Instant>,
    loading: Option<Task<()>>,
}

impl QuestlineView {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        QuestlineView {
            api: None,
            reply: None,
            chosen: None,
            open: HashSet::new(),
            seeded: false,
            hide_done: false,
            last_load: None,
            loading: None,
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

    /// A failure is silent: the last draw stays.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        let path = match &self.chosen {
            Some(id) => format!("/api/questlines?{}", query(&[("id", id.clone())])),
            None => "/api/questlines".to_string(),
        };
        self.loading = Some(cx.spawn(async move |this, cx| {
            let got = api.get::<QuestlineReply>(path).await;
            let _ = this.update(cx, |v, cx| {
                if let Ok(r) = got {
                    if !v.seeded {
                        // The steps still to do start open, one level down.
                        v.open = r
                            .report
                            .parts
                            .iter()
                            .filter(|l| !l.done)
                            .map(|l| l.id.clone())
                            .collect();
                        v.seeded = true;
                    }
                    v.reply = Some(r);
                }
                cx.notify();
            });
        }));
    }

    fn tick(&mut self, line: String, on: bool, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        let body = serde_json::json!({ "line": line, "on": on });
        cx.spawn(async move |this, cx| {
            let _ = api.post_json("/api/questlines/tick".into(), body).await;
            let _ = this.update(cx, |v, cx| v.load(cx));
        })
        .detach();
    }

    fn choose(&mut self, id: String, cx: &mut Context<Self>) {
        self.chosen = Some(id);
        self.seeded = false;
        self.load(cx);
    }
}

/// "forage", "drop" and the rest, as headings.
fn source_heading(get: Option<&str>) -> &'static str {
    match get {
        Some("forage") => "Forage",
        Some("drop") => "Drops",
        Some("ground") => "Ground spawns",
        Some("fish") => "Fishing",
        Some("cast") => "Cast by another class",
        Some("quest") => "Quest rewards",
        Some("buy") => "Vendors",
        _ => "Other",
    }
}

fn make_text(l: &LineState) -> Option<String> {
    let m = l.make.as_ref()?;
    let mut bits = Vec::new();
    match (m.skill.is_empty(), m.trivial) {
        (false, Some(t)) => bits.push(format!("{} {t}", m.skill)),
        (false, None) => bits.push(m.skill.clone()),
        (true, Some(t)) => bits.push(format!("trivial {t}")),
        (true, None) => {}
    }
    if let Some(c) = &m.container {
        bits.push(c.clone());
    }
    if m.makes > 1 {
        bits.push(format!("makes {}", m.makes));
    }
    (!bits.is_empty()).then(|| bits.join(" · "))
}

fn source_text(get: Option<&str>, zone: Option<&str>, from: Option<&str>) -> Option<String> {
    let mut bits: Vec<String> = Vec::new();
    if let Some(g) = get {
        bits.push(g.to_string());
    }
    if let Some(f) = from {
        bits.push(f.to_string());
    }
    if let Some(z) = zone {
        bits.push(z.to_string());
    }
    (!bits.is_empty()).then(|| bits.join(" · "))
}

impl QuestlineView {
    /// The rows to draw: open lines' parts, depth first.
    fn rows<'a>(
        &self,
        lines: &'a [LineState],
        depth: usize,
        out: &mut Vec<(usize, &'a LineState)>,
    ) {
        for l in lines {
            if self.hide_done && l.done {
                continue;
            }
            out.push((depth, l));
            if self.open.contains(&l.id) {
                self.rows(&l.parts, depth + 1, out);
            }
        }
    }

    fn render_line(&self, depth: usize, l: &LineState, cx: &mut Context<Self>) -> Div {
        let has_parts = !l.parts.is_empty();
        let open = self.open.contains(&l.id);
        let id = l.id.clone();
        let colour = if l.done {
            OK
        } else if l.ready {
            WARN
        } else if l.optional {
            MUTED
        } else {
            TEXT
        };
        let toggle = {
            let id = id.clone();
            cx.listener(move |v, _: &ClickEvent, _, cx| {
                if !v.open.remove(&id) {
                    v.open.insert(id.clone());
                }
                cx.notify();
            })
        };
        let tick = {
            let id = id.clone();
            let on = !l.ticked;
            cx.listener(move |v, _: &ClickEvent, _, cx| v.tick(id.clone(), on, cx))
        };
        // The box: done, ticked, or neither. Clicking it ticks by hand; a
        // line the log ticked cannot be unticked here.
        let mark = div()
            .id(SharedString::from(format!("tick-{id}")))
            .w(px(16.))
            .h(px(16.))
            .flex_none()
            .rounded(px(3.))
            .border_1()
            .border_color(if l.done { hex(OK) } else { hex(BORDER) })
            .bg(if l.ticked {
                wash(OK, 0.45)
            } else if l.done {
                wash(OK, 0.18)
            } else {
                hex(SUNKEN)
            })
            .text_xs()
            .flex()
            .items_center()
            .justify_center()
            .text_color(hex(OK))
            .child(if l.done { "✓" } else { "" })
            .cursor_pointer()
            .when(l.ticked || !l.done, |d| d.on_click(tick))
            .tooltip(|w, cx| {
                gpui_component::tooltip::Tooltip::new("Tick by hand, or take the tick off")
                    .build(w, cx)
            });

        let count = if l.count > 1 {
            Some(format!("{}/{}", l.have, l.count))
        } else {
            None
        };
        let progress =
            (has_parts && l.leaves > 1).then(|| format!("{} of {}", l.leaves_done, l.leaves));
        let details: Vec<String> = [
            make_text(l),
            source_text(l.get.as_deref(), l.zone.as_deref(), l.from.as_deref()),
            l.tool.then(|| "tool, handed back".to_string()),
            l.any.then(|| "any one of these".to_string()),
            l.optional.then(|| "optional".to_string()),
            l.task.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();

        let head = h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .id(SharedString::from(format!("fold-{id}")))
                    .w(px(14.))
                    .flex_none()
                    .text_color(hex(MUTED))
                    .when(has_parts, |d| {
                        d.cursor_pointer()
                            .child(if open { "▾" } else { "▸" })
                            .on_click(toggle)
                    }),
            )
            .child(mark)
            .child(
                div()
                    .text_color(hex(colour))
                    .when(l.kind == "step" && depth == 0, |d| {
                        d.font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(l.label.clone()),
            )
            .children(count.map(|c| div().text_color(hex(MUTED)).child(c)))
            .children(progress.map(|p| div().text_sm().text_color(hex(MUTED)).child(p)))
            .children(l.status.clone().map(|s| {
                div()
                    .text_sm()
                    .text_color(hex(if l.done { OK } else { MUTED }))
                    .child(s)
            }))
            .when(l.ready, |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(hex(WARN))
                        .child(if l.make.is_some() {
                            "ready to combine"
                        } else {
                            "ready to hand in"
                        }),
                )
            })
            .children(l.link.clone().map(|url| {
                div()
                    .id(SharedString::from(format!("link-{id}")))
                    .text_sm()
                    .text_color(hex(LINK))
                    .cursor_pointer()
                    .child("guide ↗")
                    .on_click(move |_, _, cx| {
                        open_web(cx, &url);
                    })
            }));

        v_flex()
            .pl(px(depth as f32 * 18.))
            .py(px(2.))
            .child(head)
            .when(!details.is_empty() || l.note.is_some(), |d| {
                d.child(
                    v_flex()
                        .pl(px(44.))
                        .children(
                            (!details.is_empty()).then(|| dim(details.join("  ·  ")).text_xs()),
                        )
                        .children(l.note.clone().map(|n| hint(n).text_xs())),
                )
            })
    }

    fn render_needs(&self, needs: &[Need]) -> Div {
        let mut groups: Vec<(&'static str, Vec<&Need>)> = Vec::new();
        for n in needs {
            let h = source_heading(n.get.as_deref());
            match groups.iter_mut().find(|(g, _)| *g == h) {
                Some((_, v)) => v.push(n),
                None => groups.push((h, vec![n])),
            }
        }
        v_flex().gap_3().children(groups.into_iter().map(|(h, v)| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(MUTED))
                        .child(h),
                )
                .children(v.into_iter().map(|n| {
                    let place = source_text(None, n.zone.as_deref(), n.from.as_deref());
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .w(px(36.))
                                .flex_none()
                                .text_color(hex(MUTED))
                                .child(format!("{}×", n.count)),
                        )
                        .child(div().child(n.item.clone()))
                        .children(place.map(|p| dim(p).text_sm()))
                        .children(n.note.clone().map(|t| dim(t).text_xs()))
                }))
        }))
    }
}

impl Render for QuestlineView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !crate::features::has("questlines") {
            return div()
                .id("ql-scroll")
                .size_full()
                .child(card("Quest Tracker").child(band(
                    "Quest lines",
                    "none for this game: the Artisan's Prize and the Planes of Power are live EverQuest's",
                )))
                .into_any_element();
        }
        let Some(reply) = self.reply.clone() else {
            return div()
                .id("ql-scroll")
                .size_full()
                .child(card("Quest Tracker").child(band("Quest lines", "reading the log…")))
                .into_any_element();
        };
        let r = &reply.report;

        // Which quest line.
        let picker = h_flex()
            .gap_2()
            .flex_wrap()
            .children(reply.questlines.iter().map(|(id, name)| {
                let on = *id == r.id;
                let pick = id.clone();
                Button::new(SharedString::from(format!("ql-{id}")))
                    .label(name.clone())
                    .small()
                    .when(on, |b| b.primary())
                    .when(!on, |b| b.ghost())
                    .on_click(cx.listener(move |v, _, _, cx| v.choose(pick.clone(), cx)))
            }));

        let bags = if r.bags_read {
            format!(
                "Inventory dump read{}.",
                r.bags_age_seconds
                    .map(|a| format!(", {} old", dur(a as f64)))
                    .unwrap_or_default()
            )
        } else {
            "No inventory dump for this character yet: type /outputfile inventory in game so what is in your bags and bank counts.".to_string()
        };
        let bags = if r.achievements_read {
            format!("{bags} Achievements dump read: the flags it shows are ticked.")
        } else {
            format!(
                "{bags} Type /outputfile achievements too: the Planes of Power flags are in it."
            )
        };

        // Every skill the log or a recipe dump knows of.
        let mut names: Vec<&String> = r.skills.keys().chain(r.recipes.keys()).collect();
        names.sort();
        names.dedup();
        let skills = h_flex().gap_2().flex_wrap().children(if names.is_empty() {
            vec![dim("No tradeskill skill-ups in this log yet. Achievements such as Baking (250) count too.").into_any_element()]
        } else {
            names
                .into_iter()
                .map(|s| {
                    h_flex()
                        .gap_1()
                        .px_2()
                        .py(px(2.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(hex(BORDER))
                        .child(div().child(s.clone()))
                        .when_some(r.skills.get(s), |d, v| {
                            d.child(div().text_color(hex(ACCENT)).child(v.to_string()))
                        })
                        .when_some(r.recipes.get(s), |d, n| {
                            d.child(dim(format!("· {n} recipes")).text_sm())
                        })
                        .into_any_element()
                })
                .collect()
        });

        let ready = if r.ready.is_empty() {
            empty("Nothing has every part in hand yet.")
        } else {
            v_flex().gap_1().children(r.ready.iter().map(|x| {
                let what = match &x.make {
                    Some(m) => {
                        let mut t = if m.skill.is_empty() { String::new() } else { m.skill.clone() };
                        if let Some(tr) = m.trivial {
                            t += &format!(" {tr}");
                        }
                        if let Some(c) = &m.container {
                            t += &format!(" · {c}");
                        }
                        t
                    }
                    None => source_text(Some("hand in"), x.zone.as_deref(), x.from.as_deref()).unwrap_or_default(),
                };
                let low = matches!((&x.make, x.skill_now), (Some(m), Some(s)) if m.trivial.is_some_and(|t| s < t));
                h_flex()
                    .gap_2()
                    .child(div().text_color(hex(WARN)).child(x.item.clone()))
                    .child(dim(what).text_sm())
                    .children(x.skill_now.map(|s| {
                        div()
                            .text_sm()
                            .text_color(hex(if low { WARN } else { MUTED }))
                            .child(format!("your skill {s}"))
                    }))
            }))
        };

        let mut rows = Vec::new();
        self.rows(&r.parts, 0, &mut rows);
        let tree = v_flex()
            .gap(px(1.))
            .children(rows.into_iter().map(|(d, l)| self.render_line(d, l, cx)));

        let summary = format!("{} of {} lines done", r.leaves_done, r.leaves);
        let source = r.source.clone();
        let hide = self.hide_done;
        let body = v_flex()
            .gap_3()
            .child(picker)
            .child(hint(r.about.clone()))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Button::new("ql-guide")
                            .label("Open the guide")
                            .small()
                            .ghost()
                            .on_click(move |_, _, cx| {
                                open_web(cx, &source);
                            }),
                    )
                    .child(
                        Button::new("ql-hide")
                            .label(if hide {
                                "Show done lines"
                            } else {
                                "Hide done lines"
                            })
                            .small()
                            .ghost()
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.hide_done = !v.hide_done;
                                cx.notify();
                            })),
                    )
                    .child(dim(bags).text_sm()),
            )
            .child(band(
                "Your tradeskills",
                "from skill-ups and achievements; recipes known from /outputfile recipes",
            ))
            .child(skills)
            .child(band("Ready now", "every part in hand"))
            .child(ready)
            .child(band(
                "Steps",
                "click a box to tick what the log cannot show",
            ))
            .child(tree)
            .child(band(
                "Still to get",
                "summed across every line not yet done",
            ))
            .child(if r.needs.is_empty() {
                empty("Nothing left to gather.")
            } else {
                self.render_needs(&r.needs)
            });

        div()
            .id("ql-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                card("Quest Tracker")
                    .text_base()
                    .child(band(&r.name, &summary))
                    .child(body),
            )
            .into_any_element()
    }
}
