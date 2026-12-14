//! Spell hover cards, and the cache behind them.
//!
//! What a card shows comes from the game's spell file, through the daemon:
//! the spell's name and which classes cast it at what level.
//!
//! Each name is asked about once per run. The answer is kept, "nothing
//! known" included, so a name the daemon cannot place is not asked again
//! and draws no card. A request that failed is not an answer: the next
//! hover after [`RETRY_AFTER`] asks again. The card itself is a GPUI tooltip whose view
//! watches the cache, so a card shown before its answer arrives fills in when
//! it does; until then it draws nothing, as the renderer draws nothing while
//! it waits.

use crate::api::{Api, query};
use crate::theme::px;
use crate::theme::*;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use norrlog_api::{CLASS_CANNOT_CAST, Class, SpellLookup};
use std::collections::HashMap;

/// One thing asked of the daemon.
pub(crate) enum Slot<T> {
    Pending(#[allow(dead_code)] Task<()>),
    /// Answered: `None` is an answer too, "nothing known".
    Done(Option<T>),
    /// The asking failed (the daemon unreachable, an error status, a reply
    /// that would not decode), at this moment. Not an answer: asked again
    /// once [`RETRY_AFTER`] has passed, by whatever wants it next.
    Failed(std::time::Instant),
}

/// How long a failed request waits before it is made again. Long enough
/// that a daemon that is down is not asked once a frame; short enough that
/// a hover after it is back gets its card.
pub(crate) const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

impl<T> Slot<T> {
    /// What a request's result leaves behind.
    pub(crate) fn settled(got: Result<T, String>, now: std::time::Instant) -> Slot<T> {
        match got {
            Ok(v) => Slot::Done(Some(v)),
            Err(_) => Slot::Failed(now),
        }
    }
}

/// Whether to ask (again): never asked, or failed long enough ago.
pub(crate) fn wants_asking<T>(slot: Option<&Slot<T>>, now: std::time::Instant) -> bool {
    match slot {
        None => true,
        Some(Slot::Failed(at)) => now.saturating_duration_since(*at) >= RETRY_AFTER,
        Some(Slot::Pending(_) | Slot::Done(_)) => false,
    }
}

/// Boxed: a lookup is far larger than a task handle.
type Lookup = Slot<Box<SpellLookup>>;

pub struct SpellCards {
    api: Option<Api>,
    known: HashMap<String, Lookup>,
}

impl SpellCards {
    pub fn new() -> Self {
        SpellCards {
            api: None,
            known: HashMap::new(),
        }
    }

    /// A different daemon may know different spells: start over.
    pub fn set_api(&mut self, api: Option<Api>) {
        self.api = api;
        self.known.clear();
    }

    fn ensure(&mut self, name: &str, cx: &mut Context<Self>) {
        if !wants_asking(self.known.get(name), std::time::Instant::now()) {
            return;
        }
        let Some(api) = self.api.clone() else { return };
        let key = name.to_string();
        let path = format!("/api/spell?{}", query(&[("name", key.clone())]));
        let task = cx.spawn(async move |this, cx| {
            let got = api.get::<SpellLookup>(path).await.map(Box::new);
            let _ = this.update(cx, |c, cx| {
                c.known
                    .insert(key, Slot::settled(got, std::time::Instant::now()));
                cx.notify();
            });
        });
        self.known.insert(name.to_string(), Slot::Pending(task));
    }

    fn get(&self, name: &str) -> Option<&SpellLookup> {
        match self.known.get(name) {
            Some(Slot::Done(Some(d))) => Some(&**d),
            _ => None,
        }
    }
}

/// Hang a spell card on an element, keyed by the ability's name.
pub fn spell_tip<E: StatefulInteractiveElement>(
    el: E,
    cards: &Entity<SpellCards>,
    name: &str,
) -> E {
    let cards = cards.clone();
    let name = name.to_string();
    el.tooltip(move |_, cx| {
        let (cards, name) = (cards.clone(), name.clone());
        cx.new(|cx| SpellTip::new(cards, name, cx)).into()
    })
}

struct SpellTip {
    cards: Entity<SpellCards>,
    name: String,
    _watch: Subscription,
}

impl SpellTip {
    fn new(cards: Entity<SpellCards>, name: String, cx: &mut Context<Self>) -> Self {
        cards.update(cx, |c, cx| c.ensure(&name, cx));
        let _watch = cx.observe(&cards, |_, _, cx| cx.notify());
        SpellTip {
            cards,
            name,
            _watch,
        }
    }
}

impl Render for SpellTip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if crate::parts::cards_hidden() {
            return div();
        }
        let Some(c) = self.cards.read(cx).get(&self.name).and_then(card) else {
            return div();
        };
        let mut out = v_flex()
            .max_w(px(340.))
            .gap_1()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(hex(BORDER))
            .bg(hex(PANEL_2))
            .shadow_lg()
            .text_sm()
            .text_color(hex(TEXT))
            .child(
                h_flex()
                    .gap_2()
                    .mb_1()
                    .child(div().font_weight(FontWeight::BOLD).child(c.title))
                    .child(
                        div()
                            .ml_auto()
                            .text_xs()
                            .whitespace_nowrap()
                            .text_color(hex(MUTED))
                            .child("local spell file"),
                    ),
            );
        if let Some(classes) = c.classes {
            out = out.child(
                h_flex()
                    .gap_1()
                    .child(div().text_color(hex(MUTED)).child("Classes"))
                    .child(classes),
            );
        }
        out
    }
}

/// What a card shows, decided apart from drawing it.
#[derive(Debug, PartialEq)]
struct Card {
    title: String,
    classes: Option<String>,
}

fn card(d: &SpellLookup) -> Option<Card> {
    let loc = d.local.as_ref()?;
    let title = if loc.name.is_empty() {
        d.name.clone()
    } else {
        loc.name.clone()
    };
    let mut cls: Vec<String> = loc
        .classes
        .iter()
        .enumerate()
        .filter(|(_, lv)| **lv != CLASS_CANNOT_CAST)
        .filter_map(|(i, lv)| Class::from_index(i).map(|c| format!("{} {lv}", c.name())))
        .collect();
    cls.truncate(6);
    Some(Card {
        title,
        classes: (!cls.is_empty()).then(|| cls.join(", ")),
    })
}

#[cfg(test)]
mod tests {
    use super::{RETRY_AFTER, Slot, card, wants_asking};
    use norrlog_api::SpellLookup;
    use std::collections::HashMap;

    /// The daemon's reply for a rank, trimmed from a real one.
    const BOLT: &str = r#"{"local":{"classes":[255,255,255,255,255,255,255,255,255,49,50,255,255,255,255,255],
        "id":436,"is_charm":false,"name":"Envenomed Bolt"},"name":"Envenomed Bolt X","source":"local"}"#;

    #[test]
    fn the_spell_file_makes_a_card() {
        let d: SpellLookup = serde_json::from_str(BOLT).unwrap();
        let c = card(&d).unwrap();
        assert_eq!(c.title, "Envenomed Bolt");
        assert_eq!(c.classes.as_deref(), Some("Shaman 49, Necromancer 50"));
    }

    #[test]
    fn an_unknown_name_draws_no_card() {
        let d: SpellLookup =
            serde_json::from_str(r#"{"name":"slash","source":"unknown"}"#).unwrap();
        assert_eq!(card(&d), None);
    }

    /// Two hovers: the first request fails, the second succeeds. The
    /// failure is not kept as "nothing known"; it holds off a retry for a
    /// while, then the next hover asks, and its answer is kept for good.
    #[test]
    fn a_failed_lookup_is_asked_again_and_an_answer_is_not() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut known: HashMap<String, Slot<u32>> = HashMap::new();
        assert!(wants_asking(known.get("Rat Meat"), t0), "never asked");

        known.insert("Rat Meat".into(), Slot::settled(Err("refused".into()), t0));
        assert!(!wants_asking(
            known.get("Rat Meat"),
            t0 + Duration::from_secs(1)
        ));
        let later = t0 + RETRY_AFTER;
        assert!(
            wants_asking(known.get("Rat Meat"), later),
            "the second hover asks"
        );

        known.insert("Rat Meat".into(), Slot::settled(Ok(7), later));
        assert!(matches!(known.get("Rat Meat"), Some(Slot::Done(Some(7)))));
        assert!(!wants_asking(
            known.get("Rat Meat"),
            later + RETRY_AFTER * 100
        ));
        // "Nothing known" is an answer too, and is not asked again either.
        known.insert("Mystery".into(), Slot::Done(None));
        assert!(!wants_asking(
            known.get("Mystery"),
            later + RETRY_AFTER * 100
        ));
    }
}
