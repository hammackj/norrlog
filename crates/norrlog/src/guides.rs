//! Epics in the Quest Tracker: step-by-step guides (the class epics, the
//! Cabilis class quests), ticked off from the log and by hand.
//!
//! `/api/guides` is fetched when the section opens and every ten seconds
//! while it is on screen. The guides are the item site's, kept by the
//! daemon; a step the log cannot show (a walk, a camp, a wait) is ticked
//! by clicking its box (`/api/guides/tick`).

use crate::api::Api;
use crate::format::when_short;
use crate::parts::{band, card, dim, empty, hint};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable, h_flex, v_flex};
use serde::Deserialize;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(10);

/// `/api/guides`, as far as it is drawn.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GuideReport {
    #[serde(default)]
    pub guides: Vec<Guide>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Guide {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub series: String,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub done: usize,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub unseen: Vec<Unseen>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Step {
    pub id: String,
    #[serde(default)]
    pub part: String,
    #[serde(default, rename = "do")]
    pub action: String,
    #[serde(default)]
    pub zone: Option<String>,
    #[serde(default)]
    pub npc: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    pub state: String,
    #[serde(default)]
    pub at: Option<i64>,
    #[serde(default)]
    pub how: Option<String>,
    #[serde(default)]
    pub by_hand: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Unseen {
    pub id: String,
    pub what: String,
    pub name: String,
    #[serde(default)]
    pub log_says: Option<String>,
}

pub struct GuidesView {
    api: Option<Api>,
    report: Option<GuideReport>,
    /// The guide shown: the one furthest along when none is chosen.
    chosen: Option<String>,
    hide_done: bool,
    last_load: Option<Instant>,
    loading: Option<Task<()>>,
}

/// Emitted when a load finds whether there are guides at all, so the
/// Quest Tracker can offer the section only when there are.
pub struct GuidesLoaded;

impl EventEmitter<GuidesLoaded> for GuidesView {}

impl GuidesView {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        GuidesView {
            api: None,
            report: None,
            chosen: None,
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

    /// Whether the daemon has any guides for this game.
    pub fn any(&self) -> bool {
        self.report.as_ref().is_some_and(|r| !r.guides.is_empty())
    }

    pub fn on_snapshot(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.last_load.is_none()
            || visible && self.last_load.is_some_and(|t| t.elapsed() >= REFRESH)
        {
            self.load(cx);
        }
    }

    /// A failure is silent: the last draw stays. A daemon too old to have
    /// guides answers with an error, and reads as none.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        self.loading = Some(cx.spawn(async move |this, cx| {
            let got = api.get::<GuideReport>("/api/guides".to_string()).await;
            let _ = this.update(cx, |v, cx| {
                if let Ok(r) = got {
                    let had = v.any();
                    v.report = Some(r);
                    if had != v.any() {
                        cx.emit(GuidesLoaded);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn tick(&mut self, slug: String, id: String, on: bool, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        let body = serde_json::json!({ "slug": slug, "id": id, "on": on });
        cx.spawn(async move |this, cx| {
            let _ = api.post_json("/api/guides/tick".into(), body).await;
            let _ = this.update(cx, |v, cx| v.load(cx));
        })
        .detach();
    }

    /// The guide to show: the one chosen, else the one furthest along, else
    /// the first.
    fn shown<'a>(&self, r: &'a GuideReport) -> Option<&'a Guide> {
        self.chosen
            .as_deref()
            .and_then(|c| r.guides.iter().find(|g| g.slug == c))
            .or_else(|| {
                r.guides
                    .iter()
                    .filter(|g| g.done > 0)
                    .max_by_key(|g| (g.done * 1000) / g.total.max(1))
            })
            .or_else(|| r.guides.first())
    }

    fn render_step(&self, g: &Guide, s: &Step, cx: &mut Context<Self>) -> Div {
        // Implied is not done: the log skipped it, and so may the player.
        let done = matches!(s.state.as_str(), "seen" | "ticked");
        let current = g.current.as_deref() == Some(s.id.as_str());
        let colour = match s.state.as_str() {
            "seen" | "ticked" => OK,
            "implied" => MUTED,
            _ if current => WARN,
            _ => TEXT,
        };
        // Ticked by hand, or not yet done: the box can be clicked. What the
        // log saw stays.
        let clickable = matches!(s.state.as_str(), "todo" | "ticked" | "implied");
        let tick = {
            let (slug, id) = (g.slug.clone(), s.id.clone());
            let on = s.state != "ticked";
            cx.listener(move |v, _: &ClickEvent, _, cx| v.tick(slug.clone(), id.clone(), on, cx))
        };
        let mark = div()
            .id(SharedString::from(format!("gt-{}-{}", g.slug, s.id)))
            .w(px(16.))
            .h(px(16.))
            .flex_none()
            .rounded(px(3.))
            .border_1()
            .border_color(if done { hex(OK) } else { hex(BORDER) })
            .bg(match s.state.as_str() {
                "seen" => wash(OK, 0.45),
                "ticked" => wash(OK, 0.3),
                _ => hex(SUNKEN),
            })
            .text_xs()
            .flex()
            .items_center()
            .justify_center()
            .text_color(hex(OK))
            .child(if done { "✓" } else { "" })
            .when(clickable, |d| d.cursor_pointer().on_click(tick))
            .tooltip(|w, cx| {
                gpui_component::tooltip::Tooltip::new("Tick by hand, or take the tick off")
                    .build(w, cx)
            });

        let place: Vec<String> = [s.npc.clone(), s.zone.clone()]
            .into_iter()
            .flatten()
            .collect();
        let status = match s.state.as_str() {
            "seen" => Some(format!(
                "{}{}",
                s.how.clone().unwrap_or_else(|| "seen".into()),
                s.at.map(|t| format!(", {}", when_short(Some(t))))
                    .unwrap_or_default()
            )),
            "ticked" => Some("ticked by hand".to_string()),
            "implied" => {
                Some("not in the log, though a later step is: tick it if you did it".to_string())
            }
            _ if s.by_hand => Some("the log cannot show this: tick it by hand".to_string()),
            _ => None,
        };
        v_flex()
            .py(px(2.))
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(dim(s.id.clone()).text_xs().w(px(30.)).flex_none())
                    .child(mark)
                    .child(
                        div()
                            .text_color(hex(colour))
                            .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(s.action.clone()),
                    ),
            )
            .child(
                v_flex()
                    .pl(px(56.))
                    .children((!place.is_empty()).then(|| dim(place.join("  ·  ")).text_xs()))
                    .children(status.map(|t| {
                        div()
                            .text_xs()
                            .text_color(hex(if s.state == "seen" { OK } else { MUTED }))
                            .child(t)
                    }))
                    .children(s.note.clone().map(|n| hint(n).text_xs())),
            )
    }
}

impl Render for GuidesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(report) = self.report.clone() else {
            return div()
                .id("gd-scroll")
                .size_full()
                .child(card("Quest Tracker").child(band("Epics", "reading the log…")))
                .into_any_element();
        };
        let Some(g) = self.shown(&report).cloned() else {
            return div()
                .id("gd-scroll")
                .size_full()
                .child(card("Quest Tracker").child(band(
                    "Epics",
                    "no guides yet: they come from the item site once it publishes them",
                )))
                .into_any_element();
        };

        // Those under way first, then the rest by name.
        let mut order: Vec<&Guide> = report.guides.iter().collect();
        order.sort_by(|a, b| {
            (b.done > 0)
                .cmp(&(a.done > 0))
                .then_with(|| a.name.cmp(&b.name))
        });
        let picker = h_flex().gap_2().flex_wrap().children(order.iter().map(|o| {
            let on = o.slug == g.slug;
            let pick = o.slug.clone();
            let label = if o.done > 0 {
                format!("{} {}/{}", o.series, o.done, o.total)
            } else {
                o.series.clone()
            };
            Button::new(SharedString::from(format!("gd-{}", o.slug)))
                .label(if label.is_empty() {
                    o.name.clone()
                } else {
                    label
                })
                .small()
                .when(on, |b| b.primary())
                .when(!on, |b| b.ghost())
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.chosen = Some(pick.clone());
                    cx.notify();
                }))
        }));

        let hide = self.hide_done;
        let mut parts: Vec<(String, Vec<&Step>)> = Vec::new();
        for s in &g.steps {
            if hide && matches!(s.state.as_str(), "seen" | "ticked") {
                continue;
            }
            match parts.last_mut() {
                Some((p, v)) if *p == s.part => v.push(s),
                _ => parts.push((s.part.clone(), vec![s])),
            }
        }
        let steps = v_flex()
            .gap_2()
            .children(parts.into_iter().map(|(title, v)| {
                v_flex()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(MUTED))
                            .child(title),
                    )
                    .children(v.into_iter().map(|s| self.render_step(&g, s, cx)))
            }));

        let summary = match (&g.current, g.started_at) {
            (Some(c), Some(t)) => format!(
                "{} of {} steps · on {c} · started {}",
                g.done,
                g.total,
                when_short(Some(t))
            ),
            (Some(c), None) => format!("{} of {} steps · on {c}", g.done, g.total),
            (None, _) if g.done == g.total && g.total > 0 => "every step done".to_string(),
            _ => format!("not started · {} steps", g.total),
        };
        let unseen = (!g.unseen.is_empty()).then(|| {
            v_flex()
                .gap_1()
                .child(band(
                    "Names the log never showed",
                    "on steps done before what the log saw; the guide may spell them differently",
                ))
                .children(g.unseen.iter().map(|u| {
                    h_flex()
                        .gap_2()
                        .child(dim(u.id.clone()).text_xs().w(px(30.)).flex_none())
                        .child(dim(u.what.clone()).text_xs().w(px(60.)).flex_none())
                        .child(div().child(u.name.clone()))
                        .children(u.log_says.clone().map(|l| {
                            div()
                                .text_sm()
                                .text_color(hex(WARN))
                                .child(format!("log says: {l}"))
                        }))
                }))
        });

        let body = v_flex()
            .gap_3()
            .child(picker)
            .child(
                h_flex().gap_3().items_center().child(
                    Button::new("gd-hide")
                        .label(if hide {
                            "Show done steps"
                        } else {
                            "Hide done steps"
                        })
                        .small()
                        .ghost()
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.hide_done = !v.hide_done;
                            cx.notify();
                        })),
                ),
            )
            .child(hint(
                "Ticked from the log: hand-ins, loot, kills and what you say to the quest's NPCs. \
                 A walk, a camp or a wait cannot be seen; click its box. Steps before the first \
                 one the log shows are taken as done.",
            ))
            .child(if g.steps.is_empty() {
                empty("This guide has no steps yet.")
            } else {
                steps
            })
            .children(unseen);

        div()
            .id("gd-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                card("Quest Tracker")
                    .text_base()
                    .child(band(&g.name, &summary))
                    .child(body),
            )
            .into_any_element()
    }
}
