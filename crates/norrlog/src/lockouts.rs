//! The Lockouts tab (Legends): each raid at each tier on its weekly and
//! daily lockout, and the week's void rewards against their caps. From
//! `/api/lockouts`, over every log of the character.

use crate::api::Api;
use crate::format::{now_log, when};
use crate::parts::{hint, note};
use crate::table::tag;
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex};
use norrlog_api::{LockoutCell, LockoutReport, Reincarnation, VoidCurrency};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Kills and rewards change on the scale of minutes.
const REFRESH: Duration = Duration::from_secs(30);

pub struct LockoutsView {
    api: Option<Api>,
    report: Option<LockoutReport>,
    note_open: bool,
    last_load: Option<Instant>,
    loading: Option<Task<()>>,
}

impl LockoutsView {
    pub fn new() -> Self {
        LockoutsView {
            api: None,
            report: None,
            note_open: false,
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
        self.loading = Some(cx.spawn(async move |this, cx| {
            let got = api.get::<LockoutReport>("/api/lockouts".to_string()).await;
            let _ = this.update(cx, |v, cx| {
                if let Ok(r) = got {
                    v.report = Some(r);
                }
                cx.notify();
            });
        }));
    }

    /// One era's raids: their grid, with the column for the reward they
    /// pay, then that reward against its cap.
    fn render_era(&self, d: &LockoutReport, era: Era) -> Div {
        let (label, reward_name, short, cur, color) = match era {
            Era::Classic => (
                "CLASSIC",
                "Void-Touched Potential",
                "VT",
                &d.void_currency,
                ACCENT,
            ),
            Era::Kunark => (
                "KUNARK",
                "Void Fragment of the Beyond",
                "VF",
                &d.void_fragment,
                HEAL,
            ),
        };
        let bosses: Vec<&String> = d
            .bosses
            .iter()
            .filter(|b| d.kunark.contains(b) == (era == Era::Kunark))
            .collect();
        let cells: HashMap<(&str, u8), &LockoutCell> = d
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
            .child(div().w(px(BOSS_W)).child("Raid"))
            .children(diffs.clone().map(|i| {
                div()
                    .w(px(CELL_W))
                    .flex()
                    .justify_center()
                    .child(format!("D{i}"))
            }))
            .child(
                div()
                    .id(SharedString::from(format!("lock-{short}-head")))
                    .w(px(40.))
                    .flex()
                    .justify_center()
                    .child(short)
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("{reward_name} earned from this raid this week"))
                            .build(window, cx)
                    }),
            );

        let rows = bosses.iter().enumerate().map(|(bi, b)| {
            let tds = diffs.clone().map(|i| {
                let c = cells.get(&(b.as_str(), i));
                let (w, dd) = c.map_or((false, false), |c| (c.weekly_done, c.daily_done));
                let title: SharedString =
                    match c.and_then(|c| c.last_kill.map(|t| (t, c.kills_this_week))) {
                        Some((t, n)) => format!(
                            "last killed {}{}",
                            when(Some(t)),
                            if n > 0 {
                                format!(" · {n} this week")
                            } else {
                                String::new()
                            }
                        ),
                        None => "not killed".into(),
                    }
                    .into();
                h_flex()
                    .id(SharedString::from(format!("lock-{short}-{bi}-{i}")))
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
            // The reward is per raid per week, so it sits on its row.
            let badge = cur
                .this_week
                .iter()
                .find(|g| g.boss.as_deref() == Some(b.as_str()))
                .map(|g| {
                    let title: SharedString =
                        format!("{reward_name} earned here {}", when(Some(g.at))).into();
                    div()
                        .id(SharedString::from(format!("lock-{short}-{bi}")))
                        .child(tag(short, color))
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
                        .child(b.to_string()),
                )
                .children(tds)
                .child(h_flex().w(px(40.)).justify_center().children(badge))
        });
        let weekly = bosses
            .iter()
            .flat_map(|b| diffs.clone().map(move |i| (b.as_str(), i)))
            .filter(|k| cells.get(k).is_some_and(|c| c.weekly_done))
            .count();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_baseline()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(MUTED))
                            .child(label),
                    )
                    .child(div().text_sm().text_color(hex(MUTED)).child(format!(
                        "{} raids · weekly {weekly}/{}",
                        bosses.len(),
                        bosses.len() * (usize::from(d.max_difficulty) + 1)
                    ))),
            )
            .child(
                div()
                    .id(SharedString::from(format!("lock-{short}-scroll")))
                    .overflow_x_scroll()
                    .child(v_flex().gap(px(5.)).child(head).children(rows)),
            )
            .child(reward(reward_name, cur, color))
    }
}

/// Which raids a section holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    Classic,
    Kunark,
}

impl Render for LockoutsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notes = note(
            "lock-note",
            self.note_open,
            "W = this week's lockout taken (full loot; resets Tuesday 10:00) · D = today's (a single item; \
             resets 10:00). The tier comes from the zone's name. Credit follows taking part, not the killing \
             blow: the game often credits a charmed pet. Void-Touched Potential (three a week, from the \
             classic raids) is counted from its \"You have been given\" line, tied to a raid by the task \
             that updates on the same second; Void Fragment of the Beyond (two a week, from the Kunark raids) \
             has no such line, so a raid's fragment task updating counts one, once a week however many of \
             its named it takes. Both caps are read off play, not stated by the game. Every log of the \
             character counts, aliases' included. Reincarnation tokens: five dungeon crawls a week in Guk, \
             Sol B, Permafrost, Kedge Keep, Fear, Hate, the Hole or Nektropos Castle (any tier), and five raids \
             a week of each era, each a different raid (a raid counts once a week, whatever its tier). The first crawl of the week assigns the \
             Dungeon Crawler's Reincarnation Token task, and its updates come two to a crawl, so the count is \
             Norrlog's own, from completed crawls and raid kills; the task's lines show when it was taken and \
             last updated. The tokens held come from the newest /outputfile inventory dump.",
            cx.listener(|v, _, _, cx| {
                v.note_open = !v.note_open;
                cx.notify();
            }),
        );
        let body = match &self.report {
            None => card_body()
                .child(title(None))
                .child(empty("Reading the logs for raid kills…")),
            Some(d) => {
                let now = now_log();
                card_body()
                    .child(title(Some(d)))
                    .child(self.render_era(d, Era::Classic))
                    .child(div().h(px(1.)).bg(hex(BORDER)))
                    .child(self.render_era(d, Era::Kunark))
                    .child(div().h(px(1.)).bg(hex(BORDER)))
                    .child(reincarnations(d))
                    .child(hint(format!(
                        "Weekly reset in {} ({}) · daily in {}",
                        until(d.week_end, now),
                        when(Some(d.week_end)),
                        until(d.day_end, now)
                    )))
            }
        };
        div()
            .id("lockouts-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(v_flex().p_3().gap_3().child(body.child(notes)))
    }
}

/// The card around everything.
fn card_body() -> Div {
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

/// The title and the week's counts.
fn title(d: Option<&LockoutReport>) -> Div {
    let t = div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hex(MUTED))
        .child("WEEKLY & DAILY LOCKOUTS");
    let Some(d) = d else {
        return h_flex().child(t);
    };
    h_flex()
        .gap_1()
        .items_baseline()
        .flex_wrap()
        .child(t)
        .child(div().text_sm().text_color(hex(MUTED)).child(period_line(d)))
}

/// ` — week of … · weekly n/N, daily n/N · k kills this week, j today`.
fn period_line(d: &LockoutReport) -> String {
    let week = when(Some(d.week_start));
    format!(
        " — week of {} · weekly {}/{}, daily {}/{} · {} kills this week, {} today{}",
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

/// A void reward this week against its cap, what paid each, and the
/// tasks taken but not yet paid.
fn reward(name: &'static str, v: &VoidCurrency, color: u32) -> Div {
    let left = if v.remaining > 0 {
        format!("{} left", v.remaining)
    } else {
        "capped".into()
    };
    let mut col = v_flex()
        .gap_1()
        .min_w(px(300.))
        .p_2()
        .rounded(px(6.))
        .bg(hex(PANEL_2))
        .child(
            h_flex()
                .gap_2()
                .items_baseline()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(hex(color))
                        .child(format!("{}/{}", v.earned_this_week, v.cap)),
                )
                .child(div().text_sm().text_color(hex(MUTED)).child(left)),
        );
    for g in &v.this_week {
        col = col.child(div().text_sm().child(format!(
            "{} — {}",
            when(Some(g.at)),
            g.boss.as_deref().unwrap_or("source unknown")
        )));
    }
    for o in &v.open_this_week {
        col = col.child(div().text_sm().text_color(hex(MUTED)).child(format!(
            "{} — taken {}, not yet paid",
            o.boss,
            when(Some(o.assigned))
        )));
    }
    if v.this_week.is_empty() && v.open_this_week.is_empty() {
        col = col.child(
            div()
                .text_sm()
                .text_color(hex(MUTED))
                .child("None this week"),
        );
    }
    col.child(
        div()
            .text_xs()
            .text_color(hex(MUTED))
            .child(format!("{} in all", v.all_time)),
    )
}

/// The week's way to each reincarnation token, side by side, and the
/// tokens held.
fn reincarnations(d: &LockoutReport) -> Div {
    // Classic and Kunark raids pay the same token: name it once.
    let mut held: Vec<String> = Vec::new();
    for r in &d.reincarnation {
        if let Some(n) = r.held {
            let line = format!("{n} {}", r.token);
            if !held.contains(&line) {
                held.push(line);
            }
        }
    }
    let held = if held.is_empty() {
        "/outputfile inventory in game shows the tokens held".to_string()
    } else {
        format!("held by the newest inventory dump: {}", held.join(", "))
    };
    v_flex()
        .gap_2()
        .child(
            h_flex()
                .gap_2()
                .items_baseline()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(MUTED))
                        .child("REINCARNATION TOKENS"),
                )
                .child(div().text_sm().text_color(hex(MUTED)).child(held)),
        )
        .child(
            h_flex()
                .gap_3()
                .flex_wrap()
                .items_start()
                .children(d.reincarnation.iter().map(reincarnation)),
        )
}

/// One kind's completions this week against its goal, and what counted.
fn reincarnation(r: &Reincarnation) -> Div {
    let (name, color) = match r.kind.as_str() {
        "dungeon" => ("Dungeon crawls", GOLD),
        "classic" => ("Classic raids", ACCENT),
        "kunark" => ("Kunark raids", HEAL),
        _ => ("Other", MUTED),
    };
    let earned = r.done >= r.goal;
    let left = if earned {
        "earned".to_string()
    } else {
        format!("{} to go", r.goal - r.done)
    };
    let mut col = v_flex()
        .gap_1()
        .min_w(px(260.))
        .p_2()
        .rounded(px(6.))
        .bg(hex(PANEL_2))
        .child(
            h_flex()
                .gap_2()
                .items_baseline()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(hex(color))
                        .child(format!("{}/{}", r.done.min(r.goal), r.goal)),
                )
                .child(div().text_sm().text_color(hex(MUTED)).child(left)),
        )
        .child(
            div()
                .text_xs()
                .text_color(hex(MUTED))
                .child(format!("pays a {}", r.token)),
        )
        .child(
            div()
                .text_xs()
                .text_color(hex(MUTED))
                .child(match (r.task_taken, r.task_updated) {
                    (None, None) => "task not seen this week".to_string(),
                    (taken, updated) => [
                        taken.map(|t| format!("task taken {}", when(Some(t)))),
                        updated.map(|t| format!("updated {}", when(Some(t)))),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · "),
                }),
        );
    for st in &r.steps {
        col = col.child(div().text_sm().child(format!(
            "{} — {} D{}",
            when(Some(st.at)),
            st.what,
            st.difficulty
        )));
    }
    if r.steps.is_empty() {
        col = col.child(
            div()
                .text_sm()
                .text_color(hex(MUTED))
                .child("None this week"),
        );
    }
    col
}

/// How long until `ts`, on the log's clock: "2d 4h", "3h 12m", "8m".
fn until(ts: i64, now: i64) -> String {
    let left = ts - now;
    if left <= 0 {
        return "due".into();
    }
    let (d, h, m) = (left / 86_400, left % 86_400 / 3600, left % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn until_reads_in_days_hours_and_minutes() {
        assert_eq!(super::until(100, 200), "due");
        assert_eq!(super::until(8 * 60, 0), "8m");
        assert_eq!(super::until(3 * 3600 + 12 * 60, 0), "3h 12m");
        assert_eq!(super::until(2 * 86_400 + 4 * 3600 + 59, 0), "2d 4h");
    }
}
