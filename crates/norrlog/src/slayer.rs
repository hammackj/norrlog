//! The Slayer tab: the character's slayer achievements, closest to done
//! first, and what each still wants killed. From `/api/slayer`, which reads
//! the client's `/outputfile achievements` dumps (every alias's, in
//! Legends).

use crate::api::Api;
use crate::format::grouped;
use crate::parts::{ROW, bar_row, dim, empty, figure, fill, hint};
use crate::table::tag;
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{h_flex, v_flex};
use norrlog_api::{DumpFile, Objective, SlayerEntry, SlayerReply};
use std::time::{Duration, Instant};

/// A dump changes only when the player types the command again.
const REFRESH: Duration = Duration::from_secs(60);

/// The subtabs: unfinished of every kind, each kind, and the finished.
const KINDS: &[(&str, &str)] = &[
    ("closest", "Closest"),
    ("Conquest", "Conquest"),
    ("Special", "Special"),
    ("Skill", "Skill"),
    ("General", "General"),
    ("done", "Done"),
];

/// How many of an achievement's leftovers one row names before "+N more".
const SHOWN_LEFT: usize = 6;

pub struct SlayerView {
    api: Option<Api>,
    reply: Option<SlayerReply>,
    tab: &'static str,
    last_load: Option<Instant>,
    loading: Option<Task<()>>,
}

impl SlayerView {
    pub fn new() -> Self {
        SlayerView {
            api: None,
            reply: None,
            tab: "closest",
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
            let got = api.get::<SlayerReply>("/api/slayer".to_string()).await;
            let _ = this.update(cx, |v, cx| {
                if let Ok(r) = got {
                    v.reply = Some(r);
                }
                cx.notify();
            });
        }));
    }
}

/// Whether an entry belongs under a subtab.
fn shown(e: &SlayerEntry, tab: &str) -> bool {
    match tab {
        "closest" => !e.done,
        "done" => e.done,
        kind => !e.done && e.kind == kind,
    }
}

/// Which dumps were read and how old the newest is.
fn files_line(files: &[DumpFile]) -> String {
    let age = |s: Option<u64>| match s {
        Some(s) if s < 120 => "just written".to_string(),
        Some(s) if s < 7200 => format!("written {}m ago", s / 60),
        Some(s) if s < 2 * 86_400 => format!("written {}h ago", s / 3600),
        Some(s) => format!("written {}d ago", s / 86_400),
        None => "of unknown age".to_string(),
    };
    let names: Vec<String> = files
        .iter()
        .map(|f| format!("{} ({})", f.file, age(f.age_seconds)))
        .collect();
    format!(
        "From {}. Type /outputfile achievements in game to bring it up to date.",
        names.join(", ")
    )
}

/// The headline figure on the right: kills left, or needed steps done.
fn left_figure(e: &SlayerEntry) -> String {
    if e.done {
        "done".into()
    } else if e.kills_left > 0 {
        format!("{} left", grouped(i64::from(e.kills_left)))
    } else if e.needed > 1 {
        format!("{} of {}", e.needed_done, e.needed)
    } else {
        "to do".into()
    }
}

/// One leftover, as the row's second line lists it.
fn leftover(o: &Objective) -> String {
    let what = o.requires.as_deref().unwrap_or(&o.text);
    let what = what.trim_end_matches('.');
    match (o.have, o.need) {
        (Some(h), Some(n)) => format!(
            "{what}: {} left ({}/{})",
            grouped(i64::from(n.saturating_sub(h))),
            grouped(i64::from(h)),
            grouped(i64::from(n))
        ),
        _ => what.to_string(),
    }
}

/// What is left of an achievement, needed then optional, in a line each.
fn leftovers(e: &SlayerEntry) -> Vec<String> {
    let mut out = Vec::new();
    for optional in [false, true] {
        let mine: Vec<&Objective> = e.left.iter().filter(|o| o.optional == optional).collect();
        if mine.is_empty() {
            continue;
        }
        let mut parts: Vec<String> = mine.iter().take(SHOWN_LEFT).map(|o| leftover(o)).collect();
        if mine.len() > SHOWN_LEFT {
            parts.push(format!("+{} more", mine.len() - SHOWN_LEFT));
        }
        let lead = match (optional, mine[0].requires.is_some()) {
            (true, _) => "Optional: ",
            (false, true) => "Still to complete: ",
            (false, false) => "",
        };
        out.push(format!("{lead}{}", parts.join(" · ")));
    }
    out
}

fn row(e: &SlayerEntry) -> Div {
    let color = match e.kind.as_str() {
        "Conquest" => GOLD,
        "Special" => ACCENT,
        "Skill" => HEAL,
        _ => MUTED,
    };
    v_flex()
        .gap(px(3.))
        .child(bar_row(
            e.progress,
            fill(ROW),
            h_flex()
                .gap_2()
                .items_center()
                .child(e.name.clone())
                .child(tag(e.kind.clone(), color)),
            h_flex()
                .gap_3()
                .child(dim(left_figure(e)))
                .child(figure(format!("{:.0}%", (e.progress * 100.).floor()))),
        ))
        .children(
            leftovers(e)
                .into_iter()
                .map(|l| div().pl(px(9.)).text_xs().text_color(hex(MUTED)).child(l)),
        )
}

impl Render for SlayerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = v_flex().gap_3();
        let body = match self.reply.as_ref() {
            None => body.child(empty("Reading the achievements dumps…")),
            Some(r) if r.files.is_empty() => body.child(empty(
                "No achievements dump for this character yet. Type /outputfile achievements in \
                 game: the client writes <Name>_<server>-Achievements.txt into the game folder, \
                 and this tab reads it.",
            )),
            Some(r) => {
                let count = |tab: &str| r.entries.iter().filter(|e| shown(e, tab)).count();
                let tabs = crate::dashboard::subtabs().children(KINDS.iter().map(|(id, label)| {
                    let n = count(id);
                    crate::dashboard::subtab(
                        id,
                        label,
                        (n > 0).then(|| n.to_string()),
                        self.tab == *id,
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.tab = id;
                        cx.notify();
                    }))
                }));
                let rows: Vec<&SlayerEntry> =
                    r.entries.iter().filter(|e| shown(e, self.tab)).collect();
                body.child(hint(files_line(&r.files)))
                    .child(tabs)
                    .when(rows.is_empty(), |d| d.child(empty("Nothing here.")))
                    .children(rows.into_iter().map(row))
            }
        };
        div()
            .id("slayer-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::{left_figure, leftovers};
    use norrlog_api::{Objective, SlayerEntry};

    fn obj(text: &str, have: Option<u32>, need: Option<u32>) -> Objective {
        Objective {
            text: text.into(),
            have,
            need,
            ..Default::default()
        }
    }

    /// A row says what to kill and how many, then the optional.
    #[test]
    fn a_row_names_what_is_left_to_kill() {
        let mut e = SlayerEntry {
            kind: "Special".into(),
            name: "I'm a People Person!".into(),
            kills_left: 15,
            needed: 4,
            needed_done: 2,
            left: vec![
                obj("Wood Elves", Some(1), Some(10)),
                obj("Halflings", Some(4), Some(10)),
            ],
            ..Default::default()
        };
        assert_eq!(left_figure(&e), "15 left");
        assert_eq!(
            leftovers(&e),
            ["Wood Elves: 9 left (1/10) · Halflings: 6 left (4/10)"]
        );
        e.kills_left = 0;
        e.left = vec![
            Objective {
                requires: Some("Orc Stomp!".into()),
                ..obj("Complete the achievement \"Orc Stomp!\"", None, None)
            },
            Objective {
                requires: Some("Bunnyslayer".into()),
                optional: true,
                ..obj("Complete the achievement \"Bunnyslayer\"", None, None)
            },
        ];
        assert_eq!(left_figure(&e), "2 of 4");
        assert_eq!(
            leftovers(&e),
            ["Still to complete: Orc Stomp!", "Optional: Bunnyslayer"]
        );
    }
}
