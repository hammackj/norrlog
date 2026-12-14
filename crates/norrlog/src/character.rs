//! Character: the lifetime totals from the snapshot, and the classes the
//! character is detected or stated to have (the Classes view, which was a
//! tab of its own).

use crate::api::Api;
use crate::format::{num, pp};
use crate::parts::band;
use crate::theme::px;
use crate::theme::*;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{h_flex, v_flex};
use norrlog_api::Totals;

pub struct CharacterView {
    api: Option<Api>,
    /// The class evidence, drawn as a section of this page.
    classes: Entity<crate::classes::ClassesView>,
    totals: Option<Totals>,
}

impl CharacterView {
    pub fn new(classes: Entity<crate::classes::ClassesView>) -> Self {
        CharacterView {
            api: None,
            classes,
            totals: None,
        }
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        self.api = api;
        cx.notify();
    }

    /// A snapshot arrived: take its totals.
    pub fn on_snapshot(&mut self, totals: Option<Totals>, cx: &mut Context<Self>) {
        if totals.as_ref().map(totals_key) != self.totals.as_ref().map(totals_key) {
            self.totals = totals;
            cx.notify();
        }
    }

    fn render_totals(&self) -> Div {
        let t = self.totals.as_ref();
        let n = |f: fn(&Totals) -> f64| num(t.map(f));
        let big = |label: &str, value: String| {
            totals_card(
                label,
                div().text_2xl().font_weight(FontWeight::BOLD).child(value),
            )
        };
        let small = |label: &str, value: String| {
            totals_card(
                label,
                div().text_xl().font_weight(FontWeight::BOLD).child(value),
            )
        };
        let coin = match t {
            Some(t) => h_flex()
                .items_baseline()
                .gap(px(5.))
                .text_xl()
                .font_weight(FontWeight::BOLD)
                .child(pp(t.coin_total_copper))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(hex(MUTED))
                        .child(format!(
                            "{} looted · {} sold",
                            pp(t.coin_copper),
                            pp(t.coin_from_sales_copper)
                        )),
                ),
            None => h_flex().text_xl().font_weight(FontWeight::BOLD).child("—"),
        };
        // app.css' `.grid`: as many 13 rem columns as fit, sharing the rest.
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_3()
            .child(big("Your damage", n(|t| t.your_damage as f64)))
            .child(big("Kills", n(|t| t.kills as f64)))
            .child(big("Deaths", n(|t| t.deaths as f64)))
            .child(big("Encounters", n(|t| t.encounters as f64)))
            .child(small("Healing done", n(|t| t.your_healing as f64)))
            .child(small("Damage taken", n(|t| t.your_damage_taken as f64)))
            .child(totals_card("Platinum earned", coin))
    }
}

impl Render for CharacterView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let page = v_flex()
            .gap_3()
            .child(band("Totals", "everything this log has recorded"))
            .child(self.render_totals())
            .child(band("Classes", "what the log and the game say you play"))
            .child(self.classes.clone());
        div()
            .id("character-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(page)
    }
}

/// A totals card: the title over its figure.
fn totals_card(label: &str, value: impl IntoElement) -> Div {
    v_flex()
        .min_w(px(208.))
        .flex_1()
        .gap_1()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hex(MUTED))
                .child(label.to_uppercase()),
        )
        .child(value)
}

/// The totals that are drawn, to tell whether a snapshot changed any.
fn totals_key(t: &Totals) -> [u64; 9] {
    [
        t.your_damage,
        t.kills as u64,
        t.deaths,
        t.encounters as u64,
        t.your_healing,
        t.your_damage_taken,
        t.coin_total_copper,
        t.coin_copper,
        t.coin_from_sales_copper,
    ]
}
