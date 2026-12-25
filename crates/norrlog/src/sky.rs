//! The Quests tab: the Plane of Sky quests, Legends only, and off when the
//! player turns it off in Settings.
//!
//! `/api/sky` is fetched when the tab opens and every ten seconds while it is
//! on screen.

use crate::api::Api;
use crate::format::when_short;
use crate::parts::{ROW, ROW_YOU, band, bar_row, card, dim, empty, figure, fill, hint};
use crate::table::tag;
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::Button;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Sizable, h_flex, v_flex};
use norrlog_api::{IslandProgress, SkyItemProgress, SkyQuestProgress, SkyReply};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(10);

/// The Show filter. `complete` is holding everything; `completed` is having
/// handed it in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    All,
    Ready,
    Progress,
    Completed,
    Never,
    Untouched,
}

const STATUSES: &[(Status, &str)] = &[
    (Status::All, "Everything"),
    (Status::Ready, "Ready to turn in"),
    (Status::Progress, "Started, not ready"),
    (Status::Completed, "Turned in before"),
    (Status::Never, "Never turned in"),
    (Status::Untouched, "Not started"),
];

pub struct SkyView {
    api: Option<Api>,
    reply: Option<SkyReply>,
    /// `mine`, `touched`, `all` or a class name. In memory only.
    scope: String,
    status: Status,
    /// The island whose drops are open.
    island: Option<String>,
    /// Quests whose giver text is open, by name: kept across redraws.
    open_quests: HashSet<String>,
    /// The search box: an item's name (or a quest's or reward's) finds the
    /// quests that ask for it, in every class.
    search: Entity<InputState>,
    /// What is in the box, lowercased and trimmed.
    query: String,
    last_load: Option<Instant>,
    loading: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl SkyView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find the quests for an item…"));
        let subs = vec![cx.subscribe_in(
            &search,
            window,
            |v: &mut Self, s, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    v.query = s.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
            },
        )];
        SkyView {
            api: None,
            reply: None,
            scope: "mine".into(),
            status: Status::All,
            island: None,
            open_quests: HashSet::new(),
            search,
            query: String::new(),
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
        if visible
            && crate::features::sky_tracked()
            && self.last_load.is_none_or(|t| t.elapsed() >= REFRESH)
        {
            self.load(cx);
        }
    }

    /// A failure is silent: the last draw stays.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        if !crate::features::sky_tracked() {
            return;
        }
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        self.loading = Some(cx.spawn(async move |this, cx| {
            let got = api.get::<SkyReply>("/api/sky".to_string()).await;
            let _ = this.update(cx, |v, cx| {
                if let Ok(r) = got {
                    v.reply = Some(r);
                }
                cx.notify();
            });
        }));
    }

    /// The quests the class and Show filters leave. A search looks in every
    /// class instead: an item one class does not want may be another's.
    fn rows(&self) -> Vec<&SkyQuestProgress> {
        let Some(r) = &self.reply else {
            return Vec::new();
        };
        r.report
            .quests
            .iter()
            .filter(|q| self.query.is_empty() || wants(q, &self.query))
            .filter(|q| {
                !self.query.is_empty()
                    || match self.scope.as_str() {
                        "mine" => q.current_class,
                        "touched" => q.relevant,
                        "all" => true,
                        c => q.class == c,
                    }
            })
            .filter(|q| match self.status {
                Status::All => true,
                Status::Ready => q.complete,
                Status::Completed => q.completed > 0,
                Status::Never => q.completed == 0,
                Status::Progress => q.have_count > 0 && !q.complete,
                Status::Untouched => q.have_count == 0 && q.completed == 0,
            })
            .collect()
    }
}

const OFF_HINT: &str = "Turned off in Settings, under Quests. Nothing is asked of the daemon for them while \
    it is off. The daemon still reads the lines, so turning it back on shows everything, including what happened \
    while it was off.";

impl Render for SkyView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !crate::features::sky_wanted() {
            return div()
                .id("sky-scroll")
                .size_full()
                .child(
                    card("Quests")
                        .child(empty("Plane of Sky quests are not being tracked"))
                        .child(hint(OFF_HINT)),
                )
                .into_any_element();
        }
        let Some(reply) = self.reply.clone() else {
            return div()
                .id("sky-scroll")
                .size_full()
                .child(card("Quests").child(band("Plane of Sky", "reading the log for turn-ins…")))
                .into_any_element();
        };
        let d = &reply.report;
        let rows = self.rows();

        let ready = rows.iter().filter(|q| q.complete).count();
        let turn_ins: u32 = rows.iter().map(|q| q.completed).sum();
        let mut summary = if self.query.is_empty() {
            format!("{ready} of {} ready", rows.len())
        } else {
            format!(
                "{} quest{} found, all classes · {ready} ready",
                rows.len(),
                if rows.len() == 1 { "" } else { "s" }
            )
        };
        if turn_ins > 0 {
            summary += &format!(
                " · {turn_ins} turn-in{} recorded",
                if turn_ins == 1 { "" } else { "s" }
            );
        }

        let island = self
            .island
            .clone()
            .and_then(|c| d.islands.iter().find(|i| i.code == c).cloned());
        let panel = island.map(|i| self.render_island(&i, &rows));

        let body = v_flex()
            .gap_3()
            .child(self.render_toolbar(d.unmatched_runes.len(), cx))
            .child(inventory_line(reply.inventory.as_ref()))
            .child(self.render_islands(&d.islands, &rows, cx))
            .children(panel)
            .child(if rows.is_empty() && !self.query.is_empty() {
                empty("No quest asks for that")
            } else if rows.is_empty() {
                empty("Nothing matches this filter")
            } else {
                v_flex().gap_4().children(
                    rows.iter()
                        .enumerate()
                        .map(|(i, q)| self.render_quest(i, q, cx)),
                )
            });
        div()
            .id("sky-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                card("Quests")
                    .text_base()
                    .child(band("Plane of Sky", &summary))
                    .child(body),
            )
            .into_any_element()
    }
}

impl SkyView {
    fn render_toolbar(&self, unmatched: usize, cx: &mut Context<Self>) -> Div {
        let Some(r) = &self.reply else { return div() };
        let qs = &r.report.quests;
        let classes: BTreeSet<&str> = qs.iter().map(|q| q.class.as_str()).collect();
        let mut options: Vec<(String, String)> = vec![
            (
                "mine".into(),
                format!(
                    "My classes ({})",
                    qs.iter().filter(|q| q.current_class).count()
                ),
            ),
            (
                "touched".into(),
                format!("Mine, past & started ({})", r.report.relevant_count),
            ),
            ("all".into(), format!("All classes ({})", qs.len())),
        ];
        options.extend(classes.iter().map(|c| {
            (
                c.to_string(),
                format!("{c} ({})", qs.iter().filter(|q| q.class == *c).count()),
            )
        }));
        let current = options
            .iter()
            .find(|o| o.0 == self.scope)
            .map(|o| o.1.clone())
            .unwrap_or_default();
        let this = cx.entity().downgrade();
        let scope = self.scope.clone();
        let w = this.clone();
        // A search covers every class, so the class pick waits for it.
        let class = Button::new("sky-class")
            .label(format!("Class: {current}"))
            .small()
            .disabled(!self.query.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for (value, label) in &options {
                    let (w, value) = (w.clone(), value.clone());
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(scope == value)
                            .on_click(move |_, _, cx| {
                                let _ = w.update(cx, |v, cx| {
                                    v.scope = value.clone();
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            });
        let status = self.status;
        let label = STATUSES.iter().find(|s| s.0 == status).map_or("", |s| s.1);
        let w = this.clone();
        let show = Button::new("sky-status")
            .label(format!("Show: {label}"))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for &(s, label) in STATUSES {
                    let w = w.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(status == s).on_click(
                        move |_, _, cx| {
                            let _ = w.update(cx, |v, cx| {
                                v.status = s;
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });
        h_flex()
            .gap_2()
            .flex_wrap()
            .text_sm()
            .child(
                div()
                    .w(px(260.))
                    .child(Input::new(&self.search).small().cleanable(true)),
            )
            .child(class)
            .child(show)
            .when(unmatched > 0, |d| {
                d.child(dim(format!("{unmatched} unrecognised rune(s) looted")))
            })
    }

    /// The islands as the game lays them out, with what each still owes the
    /// quests on screen.
    fn render_islands(
        &self,
        islands: &[IslandProgress],
        rows: &[&SkyQuestProgress],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut wanted: HashMap<&str, usize> = HashMap::new();
        for q in rows.iter().filter(|q| !q.complete) {
            for it in q.items.iter().filter(|i| !i.have) {
                if let Some(c) = &it.island {
                    *wanted.entry(c.as_str()).or_default() += 1;
                }
            }
        }
        h_flex()
            .flex_wrap()
            .gap(px(6.))
            .children(islands.iter().map(|i| {
                let n = wanted.get(i.code.as_str()).copied().unwrap_or(0);
                let mut title = i
                    .bosses
                    .iter()
                    .map(|b| {
                        if b.kills > 0 {
                            format!("{} ×{}", b.boss, b.kills)
                        } else {
                            format!("{}: never", b.boss)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if n > 0 {
                    title += &format!(
                        "\n\n{n} item{} still needed here, across the {} quest{} listed below.",
                        if n == 1 { "" } else { "s" },
                        rows.len(),
                        if rows.len() == 1 { "" } else { "s" }
                    );
                }
                let title = SharedString::from(title);
                let picked = self.island.as_deref() == Some(i.code.as_str());
                let code = i.code.clone();
                h_flex()
                    .id(SharedString::from(format!("island-{}", i.code)))
                    .items_baseline()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(4.))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if picked {
                        wash(ACCENT, 0.5)
                    } else if i.kills > 0 {
                        hex(HEAL)
                    } else {
                        hex(BORDER)
                    })
                    .bg(if picked {
                        wash(ACCENT, 0.08)
                    } else {
                        hex(PANEL_2)
                    })
                    .when(i.kills == 0, |d| d.opacity(0.5))
                    .child(div().text_sm().text_color(hex(MUTED)).child(i.code.clone()))
                    .child(div().text_lg().child(i.name.clone()))
                    .child(div().font_weight(FontWeight::BOLD).child(if i.kills > 0 {
                        i.kills.to_string()
                    } else {
                        "—".into()
                    }))
                    .when(n > 0, |d| {
                        d.child(tag(format!("{n} wanted"), ACCENT).text_sm())
                    })
                    .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.island = if v.island.as_deref() == Some(code.as_str()) {
                            None
                        } else {
                            Some(code.clone())
                        };
                        cx.notify();
                    }))
            }))
    }

    /// What drops on the picked island, from the quests on screen.
    fn render_island(&self, island: &IslandProgress, rows: &[&SkyQuestProgress]) -> Div {
        struct Seen {
            name: String,
            have: bool,
            held: u32,
            quests: Vec<String>,
        }
        let mut seen: Vec<Seen> = Vec::new();
        for q in rows {
            for it in q
                .items
                .iter()
                .filter(|i| i.island.as_deref() == Some(island.code.as_str()))
            {
                let k = it.name.to_lowercase();
                let e = match seen.iter().position(|s| s.name.to_lowercase() == k) {
                    Some(p) => &mut seen[p],
                    None => {
                        seen.push(Seen {
                            name: it.name.clone(),
                            have: it.have,
                            held: it.held,
                            quests: Vec::new(),
                        });
                        seen.last_mut().unwrap()
                    }
                };
                e.have |= it.have;
                e.held = e.held.max(it.held);
                e.quests
                    .push(format!("{}: {}", q.class, strip_first_word(&q.name)));
            }
        }
        seen.sort_by(|a, b| a.have.cmp(&b.have).then_with(|| a.name.cmp(&b.name)));

        let bosses = island
            .bosses
            .iter()
            .map(|b| {
                if b.kills > 0 {
                    format!("{} ×{}", b.boss, b.kills)
                } else {
                    b.boss.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let title = h_flex()
            .gap_1()
            .items_baseline()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(MUTED))
                    .child(island.name.to_uppercase()),
            )
            .child(dim(island.code.clone()).text_xs())
            .child(dim(format!(" — {bosses}")).text_sm());
        let mut panel = v_flex()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(hex(BORDER))
            .bg(hex(PANEL))
            .child(title);
        panel = if seen.is_empty() {
            panel.child(empty("Nothing the quests on screen want drops here"))
        } else {
            panel.child(
                v_flex()
                    .gap(px(2.))
                    .children(seen.iter().enumerate().map(|(i, s)| {
                        let more = if s.quests.len() > 2 {
                            format!(" +{}", s.quests.len() - 2)
                        } else {
                            String::new()
                        };
                        let src = format!(
                            "{}{more}",
                            s.quests
                                .iter()
                                .take(2)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(" · ")
                        );
                        item_row(
                            SharedString::from(format!("isl-{i}")),
                            &s.name,
                            Some(s.have),
                            Some(src),
                            (s.held > 1).then(|| format!("×{}", s.held)),
                        )
                    })),
            )
        };

        panel
    }

    fn render_quest(&self, qi: usize, q: &SkyQuestProgress, cx: &mut Context<Self>) -> Div {
        let line = if q.complete {
            format!("say \"{}\" to {}", q.phrase, q.giver)
        } else {
            format!("{} to go", q.need_count)
        };
        let last = if q.completed > 0 {
            format!("last {} · ", when_short(q.last_completed))
        } else {
            String::new()
        };
        let mut name = h_flex()
            .gap_1()
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(q.name.clone()),
            )
            .child(tag(q.class.clone(), ACCENT).flex_none());
        if q.completed > 0 {
            name = name
                .child(tag("done", HEAL).flex_none())
                .child(tag(format!("{}× turned in", q.completed), HEAL).flex_none());
        }
        let share = if q.items.is_empty() {
            0.
        } else {
            q.have_count as f64 / q.items.len() as f64
        };
        let header = bar_row(
            share,
            fill(if q.complete { ROW_YOU } else { ROW }),
            name,
            h_flex()
                .gap_3()
                .child(dim(format!("{last}{line}")))
                .child(figure(format!("{}/{}", q.have_count, q.items.len()))),
        );
        let items = v_flex().gap(px(2.)).children(
            q.items
                .iter()
                .enumerate()
                .map(|(ii, it)| self.quest_item(qi, ii, it)),
        );
        let earned = if q.completed > 0 {
            let last = q
                .last_completed
                .map(|t| format!(", last {}", when_short(Some(t))))
                .unwrap_or_default();
            div()
                .text_color(hex(YOU))
                .child(format!("earned {}×{last}", q.completed))
        } else {
            dim("not yet earned")
        };
        let reward = h_flex()
            .gap_1()
            .px(px(10.))
            .py(px(3.))
            .border_l_2()
            .border_color(hex(BORDER))
            .text_color(hex(MUTED))
            .child("Reward:")
            .child(
                div()
                    .whitespace_nowrap()
                    .text_color(hex(ACCENT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(q.reward.clone()),
            )
            .child(earned);
        v_flex()
            .gap_1()
            .rounded(px(5.))
            .when(q.complete, |d| d.bg(wash(HEAL, 0.09)))
            .when(!q.current_class && !q.complete, |d| d.opacity(0.55))
            .child(header)
            .child(items)
            .child(reward)
            .children(self.giver_text(qi, q, cx))
    }

    fn quest_item(&self, qi: usize, ii: usize, it: &SkyItemProgress) -> Stateful<Div> {
        let mut tail = Vec::new();
        if it.held > 1 {
            tail.push(format!("×{}", it.held));
        }
        if it.turned_in > 0 {
            tail.push(format!("{} handed in", it.turned_in));
        }
        let hit = !self.query.is_empty() && it.name.to_lowercase().contains(&self.query);
        item_row(
            SharedString::from(format!("it-{qi}-{ii}")),
            &it.name,
            Some(it.have),
            it.source.clone(),
            (!tail.is_empty()).then(|| tail.join("  ")),
        )
        .when(hit, |d| d.bg(wash(ACCENT, 0.16)).text_color(hex(TEXT)))
    }

    /// What the giver has said to this character. Open state survives
    /// redraws.
    fn giver_text(&self, qi: usize, q: &SkyQuestProgress, cx: &mut Context<Self>) -> Option<Div> {
        let mine = &q.giver_text;
        if mine.is_empty() {
            return None;
        }
        let n = mine.len();
        let open = self.open_quests.contains(&q.name);
        let key = q.name.clone();
        let summary = h_flex()
            .id(SharedString::from(format!("gt-{qi}")))
            .gap_1()
            .cursor_pointer()
            .text_sm()
            .text_color(hex(MUTED))
            .hover(|d| d.text_color(hex(TEXT)))
            .child(if open { "▾" } else { "▸" })
            .child(format!(
                "{n} line{} from {}",
                if n == 1 { "" } else { "s" },
                q.giver
            ))
            .on_click(cx.listener(move |v, _, _, cx| {
                if !v.open_quests.remove(&key) {
                    v.open_quests.insert(key.clone());
                }
                cx.notify();
            }));
        let mut out = v_flex().gap_1().child(summary);
        if open {
            out = out
                .child(qsrc("Heard by this character".into()))
                .children(mine.iter().map(|l| {
                    // The chips under the text rather than after it: a flex
                    // row would stop the text wrapping.
                    qline()
                        .child(l.text.clone())
                        .when(!l.keywords.is_empty(), |d| {
                            d.child(h_flex().flex_wrap().gap_1().mt_1().children(
                                l.keywords.iter().map(|k| {
                                    div()
                                        .px(px(4.))
                                        .rounded(px(3.))
                                        .bg(wash(YOU, 0.18))
                                        .text_color(hex(YOU))
                                        .text_sm()
                                        .child(k.clone())
                                }),
                            ))
                        })
                }));
        }
        Some(out)
    }
}

/// Whether a quest asks for an item whose name holds `needle` (lowercase),
/// or is itself named for it or rewards it.
fn wants(q: &SkyQuestProgress, needle: &str) -> bool {
    let has = |s: &str| s.to_lowercase().contains(needle);
    q.items.iter().any(|i| has(&i.name)) || has(&q.name) || has(&q.reward)
}

fn qline() -> Div {
    div()
        .my(px(2.))
        .px(px(10.))
        .py(px(3.))
        .border_l_2()
        .border_color(hex(BORDER))
        .text_color(hex(MUTED))
}

fn qsrc(text: String) -> Div {
    div()
        .mt_2()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hex(MUTED))
        .child(text.to_uppercase())
}

/// An item: name, where it comes from, and a tail.
fn item_row(
    id: SharedString,
    name: &str,
    have: Option<bool>,
    source: Option<String>,
    tail: Option<String>,
) -> Stateful<Div> {
    let src = source.map(|s| {
        div()
            .px(px(5.))
            .rounded(px(3.))
            .bg(wash(TEXT, 0.05))
            .text_sm()
            .text_color(hex(MUTED))
            .child(s)
    });
    h_flex()
        .id(id)
        .gap_2()
        .px(px(8.))
        .py(px(4.))
        .border_l_2()
        .border_color(hex(match have {
            Some(true) => HEAL,
            Some(false) => ENEMY,
            None => BORDER,
        }))
        .rounded_r(px(3.))
        .text_lg()
        .when(have == Some(false), |d| d.text_color(hex(MUTED)))
        .child(
            div()
                .whitespace_nowrap()
                .flex_none()
                .child(name.to_string()),
        )
        .children(src)
        .child(div().flex_1())
        .when_some(tail, |d, t| d.child(dim(t).whitespace_nowrap()))
}

/// Which inventory dump topped up the held counts, and how old it is.
fn inventory_line(inv: Option<&norrlog_api::SkyInventory>) -> Div {
    let line = div().text_sm().text_color(hex(MUTED));
    let Some(inv) = inv else {
        return line.child(
            "Held counts are from this log alone. Type /outputfile inventory in game to add what you \
             already carry.",
        );
    };
    let age = match inv.age_seconds {
        Some(s) if s < 120 => "just written".to_string(),
        Some(s) if s < 7200 => format!("written {}m ago", s / 60),
        Some(s) if s < 2 * 86_400 => format!("written {}h ago", s / 3600),
        Some(s) => format!("written {}d ago", s / 86_400),
        None => "of unknown age".to_string(),
    };
    let added = match inv.added {
        0 => "it adds nothing the log did not already account for".to_string(),
        n => format!(
            "it adds {n} item{} the log never saw",
            if n == 1 { "" } else { "s" }
        ),
    };
    line.child(format!(
        "Held counts include {} ({age}); {added}.",
        inv.file
    ))
}

/// A quest's name without its first word (the class): `/^\w+ /`.
fn strip_first_word(name: &str) -> &str {
    match name.split_once(' ') {
        Some((first, rest))
            if !first.is_empty() && first.chars().all(|c| c.is_alphanumeric() || c == '_') =>
        {
            rest
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::{strip_first_word, wants};
    use norrlog_api::{SkyItemProgress, SkyQuestProgress};

    fn quest(name: &str, reward: &str, items: &[&str]) -> SkyQuestProgress {
        SkyQuestProgress {
            name: name.into(),
            class: "Bard".into(),
            giver: String::new(),
            phrase: String::new(),
            reward: reward.into(),
            items: items
                .iter()
                .map(|n| SkyItemProgress {
                    name: n.to_string(),
                    source: None,
                    island: None,
                    looted: 0,
                    turned_in: 0,
                    held: 0,
                    have: false,
                })
                .collect(),
            have_count: 0,
            need_count: items.len(),
            complete: false,
            last_started: None,
            relevant: false,
            current_class: false,
            completed: 0,
            last_completed: None,
            giver_text: Vec::new(),
        }
    }

    #[test]
    fn a_search_finds_the_quests_that_ask_for_an_item() {
        let q = quest(
            "Bard Test of Brass",
            "Lute of Brass",
            &["Ruined Brass Bell", "Silver Mesh"],
        );
        assert!(wants(&q, "brass bell"));
        assert!(wants(&q, "mesh"));
        // The quest's own name and its reward are found too.
        assert!(wants(&q, "test of brass"));
        assert!(wants(&q, "lute"));
        assert!(!wants(&q, "griffon"));
    }

    #[test]
    fn quest_names_are_trimmed_of_their_class() {
        assert_eq!(strip_first_word("Bard Test of Brass"), "Test of Brass");
        assert_eq!(
            strip_first_word("Shadow Knight Test of Hate"),
            "Knight Test of Hate"
        );
        assert_eq!(strip_first_word("Solo"), "Solo");
    }
}
