//! The Dashboard's rare spawns box (EverQuest Legends): the rares killed
//! in the instance you are in, and how long until each should be back.
//!
//! The daemon times them (9 minutes in classic zones, 22 in
//! Kunark's); this counts down between snapshots on the player's clock.

use crate::live_crawl::clock;
use crate::theme::px;
use crate::theme::*;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use norrlog_api::RareTimer;

/// How a timer reads at `now` (log time): the time left, or how long it
/// should have been up; and how far through its wait it is, 0 to 1.
pub fn reading(t: &RareTimer, now: i64) -> (String, f32) {
    let wait = (t.respawn - t.killed).max(1);
    let left = t.respawn - now;
    if left > 0 {
        (
            format!("back in {}", clock(left)),
            ((now - t.killed).max(0) as f32 / wait as f32).min(1.0),
        )
    } else {
        (format!("should be up · {} ago", clock(-left)), 1.0)
    }
}

/// The box as a card to share: each rare with its wait so far as a bar.
pub fn card(timers: &[RareTimer], now: i64) -> crate::bestiary_export::Card {
    let zone = timers.first().map_or(String::new(), |t| t.zone.clone());
    crate::bestiary_export::Card {
        name: "Rare spawns".into(),
        place: zone,
        drops: timers
            .iter()
            .map(|t| {
                let (_, done) = reading(t, now);
                let mins = (t.respawn - t.killed) / 60;
                let left = t.respawn - now;
                let rate = if left > 0 {
                    format!("{} left", clock(left))
                } else {
                    format!("up {}", clock(-left))
                };
                let seen = format!("{mins}m respawn");
                crate::bestiary_export::CardDrop {
                    item: t.name.clone(),
                    seen,
                    rate,
                    ratio: done,
                }
            })
            .collect(),
        drops_title: "RARE · RESPAWN".into(),
        drops_empty: "No rares killed here".into(),
        footer: "Your own instance · rares a /con called rare".into(),
        wide_figures: true,
        ..Default::default()
    }
}

pub fn render(timers: &[RareTimer], now: i64, buttons: Vec<AnyElement>) -> Div {
    v_flex()
        .gap_2()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .child(h_flex().justify_end().gap_2().children(buttons))
        .children(timers.iter().map(|t| {
            let (text, done) = reading(t, now);
            let up = t.respawn <= now;
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .w(px(260.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(8.))
                        .rounded(px(4.))
                        .bg(hex(PANEL_2))
                        .child(
                            div()
                                .h_full()
                                .rounded(px(4.))
                                .bg(hex(if up { OK } else { GOLD }))
                                .w(relative(done)),
                        ),
                )
                .child(
                    div()
                        .w(px(200.))
                        .text_right()
                        .text_color(hex(if up { OK } else { TEXT }))
                        .child(text),
                )
                .child(
                    div()
                        .w(px(120.))
                        .text_xs()
                        .text_right()
                        .text_color(hex(MUTED))
                        .child(format!("{} min respawn", (t.respawn - t.killed) / 60)),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::{RareTimer, card, reading};

    #[test]
    fn a_timer_counts_down_then_says_it_should_be_up() {
        let t = RareTimer {
            name: "a drolvarg captain".into(),
            zone: "Karnor's Castle - Solo".into(),
            killed: 1000,
            respawn: 1000 + 22 * 60,
        };
        assert_eq!(reading(&t, 1000 + 660), ("back in 11:00".into(), 0.5));
        assert_eq!(
            reading(&t, 1000 + 22 * 60 + 75),
            ("should be up · 1:15 ago".into(), 1.0)
        );
        let c = card(std::slice::from_ref(&t), 1000 + 660);
        assert_eq!(c.place, "Karnor's Castle - Solo");
        assert_eq!(
            (c.drops[0].rate.as_str(), c.drops[0].seen.as_str()),
            ("11:00 left", "22m respawn")
        );
        let c = card(std::slice::from_ref(&t), 1000 + 22 * 60 + 837);
        assert_eq!(
            (c.drops[0].rate.as_str(), c.drops[0].seen.as_str()),
            ("up 13:57", "22m respawn")
        );
        assert!(crate::bestiary_export::png(&c).is_ok());
        if let Ok(dir) = std::env::var("NORRLOG_PREVIEW_DIR") {
            let timers = [
                ("blood of chottal", -837),
                ("Emperor Chottal", -783),
                ("crypt caretaker", 564),
                ("sebilite guardian", 728),
            ]
            .map(|(name, left)| RareTimer {
                name: name.into(),
                zone: "The Ruins of Sebilis 1 (Awakened)".into(),
                killed: 5000 + left - 22 * 60,
                respawn: 5000 + left,
            });
            let png = crate::bestiary_export::png(&card(&timers, 5000)).unwrap();
            std::fs::write(format!("{dir}/rares.png"), png).unwrap();
        }
    }
}
