//! Classes: the snapshot's class evidence, redrawn on every push; it has no
//! loader of its own. Drawn as a section of the Character tab, which
//! scrolls; this view does not.

use crate::parts::{ROW, bar_row, card, dim, empty, figure, fill};
use crate::theme::px;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use norrlog_api::ClassInfo;

pub struct ClassesView {
    classes: Vec<ClassInfo>,
}

impl ClassesView {
    pub fn new() -> Self {
        ClassesView {
            classes: Vec::new(),
        }
    }

    /// A snapshot arrived. Only a change redraws: the evidence moves far less
    /// often than snapshots come.
    pub fn on_snapshot(&mut self, classes: Vec<ClassInfo>, cx: &mut Context<Self>) {
        let same = classes.len() == self.classes.len()
            && classes.iter().zip(&self.classes).all(|(a, b)| {
                a.name == b.name
                    && a.stated == b.stated
                    && pct(a.share) == pct(b.share)
                    && reasons(a) == reasons(b)
            });
        if !same {
            self.classes = classes;
            cx.notify();
        }
    }
}

impl Render for ClassesView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let rows = if self.classes.is_empty() {
            empty("No class evidence yet — set the game directory in Settings.")
        } else {
            v_flex().gap_1().children(self.classes.iter().map(|c| {
                bar_row(
                    c.share as f64,
                    fill(ROW),
                    h_flex()
                        .gap_1()
                        .child(c.name.clone())
                        .child(dim(format!("({})", c.abbrev))),
                    h_flex()
                        .gap_3()
                        // Long reasons give way to the share, on one line as the renderer keeps them.
                        .child(
                            dim(reasons(c))
                                .max_w(px(640.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                        )
                        // A class the game named is not a reading with a
                        // confidence, and a percentage beside it would invite
                        // reading it as one.
                        .child(figure(if c.stated {
                            "stated".into()
                        } else {
                            pct(c.share)
                        })),
                )
            }))
        };
        div().w_full().child(card("Detected classes").child(rows))
    }
}

/// Up to four reasons, comma-joined, or `—`. The rest are not shown.
fn reasons(c: &ClassInfo) -> String {
    let r: Vec<&str> = c.reasons.iter().take(4).map(String::as_str).collect();
    if r.is_empty() {
        "—".into()
    } else {
        r.join(", ")
    }
}

fn pct(share: f32) -> String {
    format!("{:.0}%", share * 100.)
}

#[cfg(test)]
mod tests {
    use super::{pct, reasons};
    use norrlog_api::ClassInfo;

    #[test]
    fn a_row_shows_four_reasons_at_most_and_a_rounded_share() {
        let mut c = ClassInfo {
            name: "Shaman".into(),
            abbrev: "SHM".into(),
            score: 1.,
            share: 0.179,
            reasons: vec![],
            stated: false,
        };
        assert_eq!(reasons(&c), "—");
        c.reasons = (1..=6).map(|n| format!("r{n}")).collect();
        assert_eq!(reasons(&c), "r1, r2, r3, r4");
        assert_eq!(pct(c.share), "18%");
    }
}
