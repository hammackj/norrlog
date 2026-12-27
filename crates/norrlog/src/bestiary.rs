//! Bestiary: every creature the followed character has fought, per place
//! and tier, with your own drop rates off it.
//!
//! `/api/bestiary` is fetched when the tab opens and every thirty seconds
//! while it is on screen. It covers the followed log and the character's
//! other logs: a Legends alias's, a live persona's (the same log), an older
//! one. One creature in two places, or at two tiers, is two entries: they
//! drop different things.
//!
//! Each creature opens as a card that can be copied or saved as a picture.

use crate::api::Api;
use crate::bestiary_export::{self, Card, CardDrop};
use crate::format::{num, when};
use crate::loot::{stat, tier_label};
use crate::parts::{card, empty, hint};
use crate::table::{Col, col, head_dense, muted, row_dense, tag};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable, h_flex, v_flex};
use norrlog_api::{BestiaryReport, MeleeAgainst, Mode, NpcCast, NpcProfile};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(30);

/// Rows drawn in the list before it asks for a search.
const SHOWN: usize = 200;

/// The difficulty filter: everything, the open world, or one instance tier.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Tier {
    All,
    Open,
    D(u8),
}

impl Tier {
    fn of(n: &NpcProfile) -> Tier {
        if n.mode == Mode::Open && n.difficulty == 0 {
            Tier::Open
        } else {
            Tier::D(n.difficulty)
        }
    }

    fn label(self) -> String {
        match self {
            Tier::All => "All".into(),
            Tier::Open => "Open world".into(),
            Tier::D(d) => format!("D{d}"),
        }
    }

    #[cfg(test)]
    fn holds(self, n: &NpcProfile) -> bool {
        self == Tier::All || Tier::of(n) == self
    }
}

/// One creature in one zone: a profile per difficulty it was fought at, and
/// all of them folded together for the list and the All tab.
#[derive(Clone)]
struct Mob {
    key: String,
    /// Open world first, then D0 up.
    tiers: Vec<NpcProfile>,
    all: NpcProfile,
}

/// A report as the view keeps it: grouped and indexed once, off the UI
/// thread, when it arrives.
struct Loaded {
    stamp: String,
    mobs: Vec<Mob>,
    /// Each mob's [`hay`].
    hay: Vec<String>,
    /// Kills over every creature.
    kills: u64,
}

impl Loaded {
    fn of(r: BestiaryReport) -> Self {
        let kills = r.npcs.iter().map(|n| n.kills).sum();
        let mobs = mobs(&r.npcs);
        let hay = mobs.iter().map(|m| hay(&m.all)).collect();
        Loaded {
            stamp: r.stamp,
            mobs,
            hay,
            kills,
        }
    }
}

impl Mob {
    fn at(&self, t: Tier) -> Option<&NpcProfile> {
        match t {
            Tier::All => None,
            t => self.tiers.iter().find(|p| Tier::of(p) == t),
        }
    }

    /// The zone and the difficulties it was fought at: "Guk · D0 D2 D4".
    fn where_seen(&self) -> String {
        let zone = if self.all.zone.is_empty() {
            "Unknown zone"
        } else {
            self.all.zone.as_str()
        };
        let ds: Vec<String> = self
            .tiers
            .iter()
            .map(Tier::of)
            .filter(|t| *t != Tier::Open)
            .map(Tier::label)
            .collect();
        if ds.is_empty() {
            zone.to_string()
        } else {
            format!("{zone} · {}", ds.join(" "))
        }
    }
}

/// The creature and its zone, any difficulty: what makes one entry.
fn mob_key(n: &NpcProfile) -> String {
    format!("{}\u{1f}{}", n.identity().to_lowercase(), n.zone)
}

/// Every creature once per zone, its difficulties under it.
fn mobs(npcs: &[NpcProfile]) -> Vec<Mob> {
    let mut by: std::collections::BTreeMap<String, Vec<NpcProfile>> = Default::default();
    for n in npcs {
        by.entry(mob_key(n)).or_default().push(n.clone());
    }
    by.into_iter()
        .map(|(key, mut found)| {
            found.sort_by_key(Tier::of);
            // One tab per difficulty: the client files a tier played solo
            // and in a group apart, and both are that difficulty.
            let mut tiers: Vec<NpcProfile> = Vec::new();
            for chunk in found.chunk_by(|a, b| Tier::of(a) == Tier::of(b)) {
                let mut one = fold(chunk);
                one.mode = chunk[0].mode;
                one.difficulty = chunk[0].difficulty;
                tiers.push(one);
            }
            let all = fold(&tiers);
            Mob { key, tiers, all }
        })
        .collect()
}

/// Every difficulty of one creature as one profile. Counts add and records
/// take the extreme; melee and spells fold per pairing and per spell as the
/// daemon's merge does; drops fold per item over the summed kills. Health
/// cannot be folded (medians do not add), so the All profile carries the
/// lowest and highest difficulty's median with no median of its own.
fn fold(tiers: &[NpcProfile]) -> NpcProfile {
    let mut all = tiers[0].clone();
    if tiers.len() == 1 {
        return all;
    }
    all.mode = Mode::Open;
    all.difficulty = 0;
    all.melee.clear();
    all.casts.clear();
    all.drops.clear();
    all.kills = 0;
    all.deaths_to_it = 0;
    let measured: Vec<u64> = tiers
        .iter()
        .filter(|p| p.health_samples > 0)
        .map(|p| p.health_median)
        .collect();
    all.health_samples = tiers.iter().map(|p| p.health_samples).sum();
    all.health_min = measured.iter().copied().min().unwrap_or(0);
    all.health_max = measured.iter().copied().max().unwrap_or(0);
    all.health_median = 0;
    for p in tiers {
        all.kills += p.kills;
        all.deaths_to_it += p.deaths_to_it;
        all.max_hit = all.max_hit.max(p.max_hit);
        all.first_seen = all.first_seen.min(p.first_seen);
        all.last_seen = all.last_seen.max(p.last_seen);
        all.kind = all.kind.or(p.kind);
        all.rare |= p.rare;
        for m in &p.melee {
            match all
                .melee
                .iter_mut()
                .find(|e| e.character == m.character && e.level == m.level && e.stance == m.stance)
            {
                Some(e) => {
                    e.swings += m.swings;
                    e.hits += m.hits;
                    e.misses += m.misses;
                    e.avoided += m.avoided;
                    e.damage += m.damage;
                    e.max_hit = e.max_hit.max(m.max_hit);
                }
                None => all.melee.push(m.clone()),
            }
        }
        for c in &p.casts {
            match all.casts.iter_mut().find(|e| e.spell == c.spell) {
                Some(e) => {
                    e.damage_min = match (e.hits, c.hits) {
                        (0, _) => c.damage_min,
                        (_, 0) => e.damage_min,
                        _ => e.damage_min.min(c.damage_min),
                    };
                    e.casts += c.casts;
                    e.hits += c.hits;
                    e.damage_total += c.damage_total;
                    e.damage_max = e.damage_max.max(c.damage_max);
                    e.element = e.element.take().or(c.element.clone());
                    e.ticks += c.ticks;
                    e.tick_damage += c.tick_damage;
                }
                None => all.casts.push(c.clone()),
            }
        }
        for d in &p.drops {
            match all.drops.iter_mut().find(|e| e.item == d.item) {
                Some(e) => {
                    e.taken += d.taken;
                    e.left += d.left;
                    e.quantity += d.quantity;
                    e.last = e.last.max(d.last);
                }
                None => all.drops.push(d.clone()),
            }
        }
    }
    for d in &mut all.drops {
        d.rate = (all.kills > 0).then(|| (d.taken + d.left) as f64 / all.kills as f64);
    }
    all.drops.sort_by(|a, b| {
        (b.taken + b.left)
            .cmp(&(a.taken + a.left))
            .then_with(|| a.item.cmp(&b.item))
    });
    all
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Kills,
    Drops,
    Recent,
    Name,
}

const SORTS: &[(Sort, &str)] = &[
    (Sort::Kills, "Most killed"),
    (Sort::Drops, "Most drops seen"),
    (Sort::Recent, "Seen most recently"),
    (Sort::Name, "Name"),
];

pub struct BestiaryView {
    api: Option<Api>,
    /// The last report, grouped once when it arrived.
    loaded: Option<Loaded>,
    /// Indexes into the loaded mobs that the search leaves, in the chosen
    /// order: worked out when the search, the sort or the report changes,
    /// not on every frame.
    rows: Vec<usize>,
    search: Entity<InputState>,
    /// What is in the box, lowercased and trimmed.
    needle: String,
    sort: Sort,
    /// The open creature, by [`mob_key`], and the difficulty tab picked on
    /// its card. In memory only.
    open: Option<String>,
    tier: Tier,
    /// What the last Copy or Save image did.
    exported: Option<Result<&'static str, String>>,
    last_load: Option<Instant>,
    loading: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl BestiaryView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Creature, zone or item…"));
        let subs = vec![cx.subscribe_in(
            &search,
            window,
            |v: &mut Self, s, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    v.needle = s.read(cx).value().trim().to_lowercase();
                    v.refresh_rows();
                    cx.notify();
                }
            },
        )];
        BestiaryView {
            api: None,
            loaded: None,
            rows: Vec::new(),
            search,
            needle: String::new(),
            sort: Sort::Kills,
            open: None,
            tier: Tier::All,
            exported: None,
            last_load: None,
            loading: None,
            _subs: subs,
        }
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        if api.is_none() {
            self.loaded = None;
            self.rows.clear();
        }
        self.api = api;
        self.last_load = None;
        cx.notify();
    }

    pub fn on_snapshot(&mut self, visible: bool, cx: &mut Context<Self>) {
        if visible && self.last_load.is_none_or(|t| t.elapsed() >= REFRESH) {
            self.load(cx);
        }
    }

    /// A failure leaves the page as it was.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        // The daemon answers `unchanged`, with no rows, while nothing the
        // report is made from has moved, so a quiet refresh costs nothing.
        let since = self
            .loaded
            .as_ref()
            .map(|l| l.stamp.clone())
            .unwrap_or_default();
        self.loading = Some(cx.spawn(async move |this, cx| {
            let path = format!("/api/bestiary?since={since}");
            let Ok(r) = api.get::<BestiaryReport>(path).await else {
                return;
            };
            if r.unchanged {
                return;
            }
            let l = cx.background_spawn(async move { Loaded::of(r) }).await;
            let _ = this.update(cx, |v, cx| {
                v.loaded = Some(l);
                v.refresh_rows();
                cx.notify();
            });
        }));
    }

    fn select(&mut self, key: String, cx: &mut Context<Self>) {
        self.open = if self.open.as_deref() == Some(key.as_str()) {
            None
        } else {
            Some(key)
        };
        self.tier = Tier::All;
        self.exported = None;
        cx.notify();
    }

    /// Which entries the search leaves, in the chosen order.
    fn refresh_rows(&mut self) {
        let Some(l) = &self.loaded else {
            self.rows.clear();
            return;
        };
        let m = &l.mobs;
        let mut v: Vec<usize> = (0..m.len())
            .filter(|&i| self.needle.is_empty() || l.hay[i].contains(&self.needle))
            .collect();
        match self.sort {
            Sort::Kills => v.sort_by(|&a, &b| {
                let (a, b) = (&m[a].all, &m[b].all);
                b.kills.cmp(&a.kills).then(a.name.cmp(&b.name))
            }),
            Sort::Drops => v.sort_by(|&a, &b| {
                let (a, b) = (&m[a].all, &m[b].all);
                seen(b)
                    .cmp(&seen(a))
                    .then(b.kills.cmp(&a.kills))
                    .then(a.name.cmp(&b.name))
            }),
            Sort::Recent => v.sort_by_key(|&i| std::cmp::Reverse(m[i].all.last_seen)),
            Sort::Name => v.sort_by_cached_key(|&i| {
                (m[i].all.identity().to_lowercase(), m[i].all.zone.clone())
            }),
        }
        self.rows = v;
    }
}

impl Render for BestiaryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Looked for among every creature, not only the ones the search
        // leaves, so a card stays open while the search changes.
        let open = self.open.as_deref().and_then(|k| {
            self.loaded
                .as_ref()
                .and_then(|l| l.mobs.iter().find(|m| m.key == k))
        });
        let summary = match &self.loaded {
            Some(l) => summary(l, self.rows.len(), &self.needle),
            None => "Loading…".into(),
        };
        let list = self.render_list(cx);
        let toolbar = self.render_toolbar(summary, cx);
        let profile = match &open {
            Some(m) => self.render_profile(m, cx),
            None => hint("Choose a creature to see its card."),
        };
        // The list and the card scroll apart, so a creature picked far down
        // the list opens beside it rather than off the top of the page.
        v_flex()
            .size_full()
            .gap_3()
            .child(card("Bestiary").flex_none().child(toolbar))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .id("bestiary-list")
                            .w(px(440.))
                            .flex_none()
                            .max_h_full()
                            .overflow_y_scrollbar()
                            .child(card("Creatures").child(list)),
                    )
                    .child(
                        div()
                            .id("bestiary-profile")
                            .flex_1()
                            .min_w_0()
                            .max_h_full()
                            .overflow_y_scrollbar()
                            .child(card("Card").child(profile)),
                    ),
            )
    }
}

impl BestiaryView {
    fn render_toolbar(&self, summary: String, cx: &mut Context<Self>) -> Div {
        let sort = self.sort;
        let label = SORTS.iter().find(|s| s.0 == sort).map_or("", |s| s.1);
        let w = cx.entity().downgrade();
        let sorter = Button::new("bestiary-sort")
            .label(format!("Sort: {label}"))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for &(s, label) in SORTS {
                    let w = w.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(sort == s).on_click(
                        move |_, _, cx| {
                            let _ = w.update(cx, |v, cx| {
                                v.sort = s;
                                v.refresh_rows();
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });
        v_flex().gap_2().child(
            h_flex()
                .gap_3()
                .flex_wrap()
                .items_center()
                .child(
                    div()
                        .w(px(260.))
                        .child(Input::new(&self.search).small().cleanable(true)),
                )
                .child(sorter)
                .child(hint(summary)),
        )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let all: &[Mob] = self.loaded.as_ref().map_or(&[], |l| &l.mobs);
        if self.rows.is_empty() {
            return empty(if !all.is_empty() {
                "Nothing matches"
            } else {
                "No creature has been fought yet"
            });
        }
        v_flex()
            .gap_1()
            .children(self.rows.iter().take(SHOWN).enumerate().map(|(i, &at)| {
                let m = &all[at];
                let n = &m.all;
                let key = m.key.clone();
                let on = self.open.as_deref() == Some(key.as_str());
                let drops = n.drops.len();
                h_flex()
                    .id(SharedString::from(format!("bestiary-row-{i}")))
                    .gap_3()
                    .px(px(9.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .bg(hex(PANEL_2))
                    .cursor_pointer()
                    .border_1()
                    .border_color(hex(if on { ACCENT } else { PANEL_2 }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(n.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(hex(MUTED))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(m.where_seen()),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_none()
                            .items_end()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(kills(n.kills)),
                            )
                            .child(div().text_xs().text_color(hex(MUTED)).child(if drops == 0 {
                                "no drops seen".to_string()
                            } else {
                                format!("{drops} item{}", if drops == 1 { "" } else { "s" })
                            })),
                    )
                    .on_click(cx.listener(move |v, _, _, cx| v.select(key.clone(), cx)))
            }))
            .when(self.rows.len() > SHOWN, |d| {
                d.child(hint(format!(
                    "{} more; search to narrow the list.",
                    self.rows.len() - SHOWN
                )))
            })
    }

    fn render_profile(&self, m: &Mob, cx: &mut Context<Self>) -> Div {
        let tier = if self.tier == Tier::All || m.at(self.tier).is_some() {
            self.tier
        } else {
            Tier::All
        };
        let n = m.at(tier).unwrap_or(&m.all);
        let c = card_of(n, tier == Tier::All && m.tiers.len() > 1);
        let tiles = h_flex().gap_2().flex_wrap().items_stretch().children(
            c.stats
                .iter()
                .map(|(l, f, u)| stat(l, f.clone(), Some(u.clone()))),
        );
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xl()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(n.name.clone()),
                                    )
                                    .when_some(n.kind, |d, k| d.child(tag(k.as_str(), ACCENT)))
                                    .when(n.rare, |d| d.child(tag("rare", GOLD))),
                            )
                            .child(hint(c.place.clone()))
                            .child(hint(c.footer.clone())),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .items_center()
                            .children(self.render_export(c.clone(), cx)),
                    ),
            )
            .children(self.render_tier_tabs(m, tier, cx))
            .child(tiles)
            .child(section("Drops", drop_table(n)))
            .child(section("Its spells", cast_table(&n.casts)))
            .child(section("Its melee", melee_table(&n.melee)))
    }

    /// All, and D0 to D4 under the creature's name, each with its kills; a
    /// tier it was never fought at is shown dim and does nothing. None for a
    /// creature of the open world alone.
    fn render_tier_tabs(&self, m: &Mob, picked: Tier, cx: &mut Context<Self>) -> Option<Div> {
        if m.tiers.iter().all(|p| Tier::of(p) == Tier::Open) {
            return None;
        }
        let mut tabs: Vec<Tier> = vec![Tier::All];
        if m.at(Tier::Open).is_some() {
            tabs.push(Tier::Open);
        }
        let mut ds: Vec<u8> = (0..=norrlog_api::MAX_TIER).collect();
        for p in &m.tiers {
            if let Tier::D(d) = Tier::of(p)
                && !ds.contains(&d)
            {
                ds.push(d);
            }
        }
        ds.sort_unstable();
        tabs.extend(ds.into_iter().map(Tier::D));
        Some(
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(tabs.into_iter().map(|t| {
                    let kills = match t {
                        Tier::All => Some(m.all.kills),
                        t => m.at(t).map(|p| p.kills),
                    };
                    let on = picked == t;
                    let there = kills.is_some();
                    h_flex()
                        .id(SharedString::from(format!("bestiary-tab-{}", t.label())))
                        .gap_1()
                        .px_3()
                        .py_1()
                        .rounded(px(5.))
                        .when(on, |d| d.bg(hex(PANEL_2)).text_color(hex(ACCENT)))
                        .when(!on && there, |d| {
                            d.cursor_pointer()
                                .text_color(hex(MUTED))
                                .hover(|st| st.text_color(hex(TEXT)))
                        })
                        .when(!there, |d| d.text_color(hex(MUTED)).opacity(0.4))
                        .child(t.label())
                        .child(
                            div()
                                .text_xs()
                                .text_color(hex(MUTED))
                                .child(kills.map_or("—".to_string(), |k| k.to_string())),
                        )
                        .when(there, |d| {
                            d.on_click(cx.listener(move |v, _, _, cx| {
                                v.tier = t;
                                v.exported = None;
                                cx.notify();
                            }))
                        })
                })),
        )
    }

    /// Copy image and Save image… for the open creature's card, and what the
    /// last of them did.
    fn render_export(&self, c: Card, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let done = |what: &str| matches!(&self.exported, Some(Ok(w)) if *w == what);
        let mut out = Vec::new();
        if let Some(Err(e)) = &self.exported {
            out.push(
                div()
                    .text_xs()
                    .text_color(hex(ENEMY))
                    .child(e.clone())
                    .into_any_element(),
            );
        }
        let file = format!("{}.png", slug(&c.name));
        for (id, label, save) in [
            ("bestiary-copy-image", "Copy image", false),
            ("bestiary-save-image", "Save image…", true),
        ] {
            let c = c.clone();
            let file = file.clone();
            let shown = if done(if save { "saved" } else { "image" }) {
                if save { "Saved" } else { "Copied" }
            } else {
                label
            };
            out.push(
                Button::new(id)
                    .label(shown)
                    .small()
                    .ghost()
                    .tooltip(if save {
                        "Save this creature's card as a PNG"
                    } else {
                        "Copy this creature's card as a picture to paste into chat"
                    })
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let c = c.clone();
                        let path = save.then(|| {
                            let dir = std::env::var_os("HOME")
                                .or_else(|| std::env::var_os("USERPROFILE"))
                                .map(std::path::PathBuf::from)
                                .unwrap_or_else(|| ".".into());
                            cx.prompt_for_new_path(&dir, Some(&file))
                        });
                        // Detached: a save dialog can stay open as long as
                        // the user likes, and a dropped task would cancel it.
                        cx.spawn_in(window, async move |this, cx| {
                            let path = match path {
                                Some(rx) => match rx.await {
                                    Ok(Ok(Some(p))) => Some(p),
                                    _ => return,
                                },
                                None => None,
                            };
                            let made = cx
                                .background_spawn(async move {
                                    let png = bestiary_export::png(&c)?;
                                    if let Some(p) = &path {
                                        std::fs::write(p, &png).map_err(|e| e.to_string())?;
                                        return Ok(None);
                                    }
                                    match crate::meter_export::copy_png_natively(&png) {
                                        Some(done) => done.map(|()| None),
                                        None => Ok(Some(png)),
                                    }
                                })
                                .await;
                            let _ = this.update(cx, |v, cx| {
                                v.exported = Some(match made {
                                    Ok(_) if save => Ok("saved"),
                                    Ok(Some(png)) => {
                                        cx.write_to_clipboard(ClipboardItem::new_image(
                                            &Image::from_bytes(ImageFormat::Png, png),
                                        ));
                                        Ok("image")
                                    }
                                    Ok(None) => Ok("image"),
                                    Err(e) => Err(e),
                                });
                                cx.notify();
                            });
                        })
                        .detach();
                    }))
                    .into_any_element(),
            );
        }
        out
    }
}

fn section(title: &str, body: impl IntoElement) -> Div {
    v_flex()
        .gap_1()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_string()),
        )
        .child(body)
}

/// Everything the card shows, worded once for the tab and the picture.
fn card_of(n: &NpcProfile, folded: bool) -> Card {
    let (level, level_note) = level_figure(n);
    let mut tags = Vec::new();
    if let Some(k) = n.kind {
        tags.push(k.as_str().to_string());
    }
    if n.rare {
        tags.push("rare".into());
    }
    let best = n.drops.iter().filter_map(|d| d.rate).fold(0f64, f64::max);
    Card {
        name: n.name.clone(),
        place: if folded {
            let zone = if n.zone.is_empty() {
                "Unknown zone"
            } else {
                n.zone.as_str()
            };
            format!("{zone} · every difficulty")
        } else {
            place(n)
        },
        tags,
        stats: vec![
            ("Level".into(), level, level_note),
            (
                "Kills".into(),
                num(Some(n.kills as f64)),
                format!("killed you {}", n.deaths_to_it),
            ),
            ("Health".into(), health_figure(n), health_spread(n)),
            (
                "Largest hit".into(),
                if n.max_hit == 0 {
                    "—".into()
                } else {
                    num(Some(n.max_hit as f64))
                },
                "on anyone".into(),
            ),
        ],
        drops: n
            .drops
            .iter()
            .map(|d| CardDrop {
                item: d.item.clone(),
                seen: format!("{} of {}", d.taken + d.left, n.kills),
                rate: d.rate.map_or("—".into(), rate),
                ratio: match d.rate {
                    Some(r) if best > 0. => (r / best.max(1.)) as f32,
                    _ => 0.,
                },
            })
            .collect(),
        spells: top_casts(&n.casts)
            .into_iter()
            .map(|c| (c.spell.clone(), cast_summary(c)))
            .collect(),
        footer: format!(
            "Seen {} to {} · your own kills and loot",
            when(Some(n.first_seen)),
            when(Some(n.last_seen))
        ),
        ..Default::default()
    }
}

/// A rate as a percentage; one over 100% is a creature that drops more than
/// one of something, and says so.
fn rate(r: f64) -> String {
    if (0.995..1.005).contains(&r) {
        "100%".into()
    } else if r < 0.01 {
        format!("{:.1}%", r * 100.)
    } else {
        format!("{:.0}%", r * 100.)
    }
}

const DROP_COLS: &[Col] = &[
    col("Item", None, false),
    col("Rate", Some(56.), true),
    col("Seen", Some(80.), true),
    col("Taken", Some(52.), true),
    col("Left", Some(44.), true),
    col("Last", Some(120.), false),
];

/// One row per item seen on its corpse at this place and tier.
fn drop_table(n: &NpcProfile) -> Div {
    if n.drops.is_empty() {
        return hint("Nothing seen on its corpse yet.");
    }
    let texts: Vec<Vec<String>> = n
        .drops
        .iter()
        .map(|d| {
            vec![
                d.item.clone(),
                d.rate.map_or("—".into(), rate),
                format!("{} of {}", d.taken + d.left, n.kills),
                d.taken.to_string(),
                d.left.to_string(),
                when(Some(d.last)),
            ]
        })
        .collect();
    let cols = crate::table::fit(DROP_COLS, &texts);
    v_flex()
        .child(head_dense(&cols))
        .children(texts.into_iter().enumerate().map(|(i, t)| {
            let cells = t
                .into_iter()
                .enumerate()
                .map(|(c, s)| match c {
                    1 => div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(YOU))
                        .child(s)
                        .into_any_element(),
                    5 => muted(s).into_any_element(),
                    _ => div().child(s).into_any_element(),
                })
                .collect();
            row_dense(
                SharedString::from(format!("bestiary-drop-{i}")),
                &cols,
                cells,
            )
        }))
}

const MELEE_COLS: &[Col] = &[
    col("Against", None, false),
    col("Level", Some(44.), true),
    col("Stance", Some(92.), false),
    col("Swings", Some(56.), true),
    col("Hit", Some(44.), true),
    col("Missed", Some(56.), true),
    col("Avoided", Some(62.), true),
    col("Avg", Some(44.), true),
    col("Max", Some(44.), true),
];

/// One row per (character, level, stance), as observed. Never summed: a hit
/// rate is as much your armour and stance as the creature's accuracy.
fn melee_table(rows: &[MeleeAgainst]) -> Div {
    if rows.is_empty() {
        return hint("It has not swung at you in a log on file.");
    }
    let mut rows: Vec<&MeleeAgainst> = rows.iter().collect();
    rows.sort_by(|a, b| {
        a.character
            .cmp(&b.character)
            .then(a.level.cmp(&b.level))
            .then(a.stance.cmp(&b.stance))
    });
    let texts: Vec<Vec<String>> = rows.iter().map(|m| melee_cells(m)).collect();
    let cols = crate::table::fit(MELEE_COLS, &texts);
    v_flex()
        .child(head_dense(&cols))
        .children(texts.into_iter().enumerate().map(|(i, t)| {
            let cells = t
                .into_iter()
                .enumerate()
                .map(|(c, s)| {
                    if c == 1 && s == "?" || c == 2 && s == "unknown" {
                        muted(s).into_any_element()
                    } else {
                        div().child(s).into_any_element()
                    }
                })
                .collect();
            row_dense(
                SharedString::from(format!("bestiary-melee-{i}")),
                &cols,
                cells,
            )
        }))
}

fn melee_cells(m: &MeleeAgainst) -> Vec<String> {
    vec![
        m.character.clone(),
        if m.level == 0 {
            "?".into()
        } else {
            m.level.to_string()
        },
        if m.stance.is_empty() {
            "unknown".into()
        } else {
            m.stance.clone()
        },
        m.swings.to_string(),
        percent(m.hits, m.swings),
        m.misses.to_string(),
        m.avoided.to_string(),
        if m.hits == 0 {
            "—".into()
        } else {
            format!("{:.0}", m.damage as f64 / m.hits as f64)
        },
        if m.max_hit == 0 {
            "—".into()
        } else {
            m.max_hit.to_string()
        },
    ]
}

const CAST_COLS: &[Col] = &[
    col("Spell", None, false),
    col("Cast", Some(44.), true),
    col("Landed", Some(56.), true),
    col("Damage", Some(84.), true),
    col("Element", Some(84.), false),
    col("Ticks", Some(48.), true),
];

fn top_casts(rows: &[NpcCast]) -> Vec<&NpcCast> {
    let mut rows: Vec<&NpcCast> = rows.iter().collect();
    rows.sort_by(|a, b| {
        (b.casts + b.hits + b.ticks)
            .cmp(&(a.casts + a.hits + a.ticks))
            .then(a.spell.cmp(&b.spell))
    });
    rows
}

/// "cast 14 · landed 9 for 420–600 fire", for the picture.
fn cast_summary(c: &NpcCast) -> String {
    let mut parts = Vec::new();
    if c.casts > 0 {
        parts.push(format!("cast {}", c.casts));
    }
    if c.hits > 0 {
        let dmg = if c.damage_min == c.damage_max {
            num(Some(c.damage_max as f64))
        } else {
            format!(
                "{}–{}",
                num(Some(c.damage_min as f64)),
                num(Some(c.damage_max as f64))
            )
        };
        let element = c
            .element
            .as_deref()
            .map(|e| format!(" {e}"))
            .unwrap_or_default();
        parts.push(format!("landed {} for {dmg}{element}", c.hits));
    }
    if c.ticks > 0 {
        parts.push(format!("{} ticks", c.ticks));
    }
    parts.join(" · ")
}

/// One row per spell. The three counts are different events: a cast
/// announced, a spell landing, a damage-over-time tick.
fn cast_table(rows: &[NpcCast]) -> Div {
    if rows.is_empty() {
        return hint("No casts recorded.");
    }
    let texts: Vec<Vec<String>> = top_casts(rows).into_iter().map(cast_cells).collect();
    let cols = crate::table::fit(CAST_COLS, &texts);
    v_flex()
        .child(head_dense(&cols))
        .children(texts.into_iter().enumerate().map(|(i, t)| {
            let cells = t
                .into_iter()
                .map(|s| {
                    if s == "—" {
                        muted(s).into_any_element()
                    } else {
                        div().child(s).into_any_element()
                    }
                })
                .collect();
            row_dense(
                SharedString::from(format!("bestiary-cast-{i}")),
                &cols,
                cells,
            )
        }))
}

fn cast_cells(c: &NpcCast) -> Vec<String> {
    let n = |v: u64| {
        if v == 0 {
            "—".to_string()
        } else {
            v.to_string()
        }
    };
    vec![
        c.spell.clone(),
        n(c.casts),
        n(c.hits),
        if c.hits == 0 {
            "—".into()
        } else if c.damage_min == c.damage_max {
            num(Some(c.damage_max as f64))
        } else {
            format!(
                "{}–{}",
                num(Some(c.damage_min as f64)),
                num(Some(c.damage_max as f64))
            )
        },
        c.element.clone().unwrap_or_else(|| "—".into()),
        n(c.ticks),
    ]
}

/// The zone, and for an instance its tier and mode: "Nagafen's Lair · D4 ·
/// Solo, Refined". The world zone is just its name.
fn place(n: &NpcProfile) -> String {
    let zone = if n.zone.is_empty() {
        "Unknown zone"
    } else {
        n.zone.as_str()
    };
    match (Tier::of(n), tier_label(n.mode.as_str(), n.difficulty)) {
        (Tier::Open, _) => zone.to_string(),
        (t, Some(words)) => format!("{zone} · {} · {words}", t.label()),
        (t, None) => format!("{zone} · {}", t.label()),
    }
}

/// A creature's name, its zone, or an item seen on it.
/// What a search looks in: the name, the zone and every item seen on it,
/// lowercased, apart so a search cannot run from one into the next.
fn hay(n: &NpcProfile) -> String {
    let mut h = format!("{}\u{1f}{}", n.name, n.zone);
    for d in &n.drops {
        h.push('\u{1f}');
        h.push_str(&d.item);
    }
    h.to_lowercase()
}

#[cfg(test)]
fn matches(n: &NpcProfile, needle: &str) -> bool {
    needle.is_empty() || hay(n).contains(needle)
}

/// Corpses anything was seen on, summed over items.
fn seen(n: &NpcProfile) -> u64 {
    n.drops.iter().map(|d| d.taken + d.left).sum()
}

fn kills(k: u64) -> String {
    format!("{k} kill{}", if k == 1 { "" } else { "s" })
}

/// The median, or `—` when no death was measured.
fn health_figure(n: &NpcProfile) -> String {
    if n.health_samples == 0 {
        "—".into()
    } else if n.health_median == 0 && n.health_max > 0 {
        // Every difficulty folded: the medians' range, lowest to highest.
        if n.health_min == n.health_max {
            num(Some(n.health_max as f64))
        } else {
            format!(
                "{}–{}",
                num(Some(n.health_min as f64)),
                num(Some(n.health_max as f64))
            )
        }
    } else {
        num(Some(n.health_median as f64))
    }
}

/// The spread and its denominator, under the figure.
fn health_spread(n: &NpcProfile) -> String {
    let s = n.health_samples;
    if s == 0 {
        return "no death measured".into();
    }
    let from = format!("from {s} death{}", if s == 1 { "" } else { "s" });
    if n.health_median == 0 && n.health_max > 0 {
        return format!("range of medians, {from}");
    }
    if n.health_min == n.health_max {
        from
    } else {
        format!(
            "{}–{}, {from}",
            num(Some(n.health_min as f64)),
            num(Some(n.health_max as f64))
        )
    }
}

/// The level a consider showed, as a range when it showed more than one.
fn level_figure(n: &NpcProfile) -> (String, String) {
    let (Some(lo), Some(hi)) = (n.considered.first(), n.considered.last()) else {
        return ("—".into(), "never considered".into());
    };
    let times: u64 = n.considered.iter().map(|c| c.times).sum();
    let figure = if lo.level == hi.level {
        lo.level.to_string()
    } else {
        format!("{}–{}", lo.level, hi.level)
    };
    let considers = if times == 1 {
        "1 consider".to_string()
    } else {
        format!("{times} considers")
    };
    (figure, considers)
}

fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        "—".into()
    } else {
        format!("{:.0}%", part as f64 / whole as f64 * 100.)
    }
}

/// A file name from a creature's name.
fn slug(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let s = s
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if s.is_empty() { "creature".into() } else { s }
}

fn summary(l: &Loaded, matched: usize, needle: &str) -> String {
    if l.mobs.is_empty() {
        return "No creature has been fought yet.".into();
    }
    let total = l.mobs.len();
    let s = |n: usize| if n == 1 { "" } else { "s" };
    if needle.is_empty() {
        let kills = l.kills;
        format!(
            "{total} creature{}, {} kill{} · this character and its other names",
            s(total),
            num(Some(kills as f64)),
            s(kills as usize)
        )
    } else {
        format!("{matched} of {total} match")
    }
}

#[cfg(test)]
mod tests {
    use super::{Tier, card_of, fold, matches, mob_key, mobs, place, rate, slug};
    use norrlog_api::{Game, Mode, NpcDrop, NpcProfile};

    fn npc(zone: &str, mode: Mode, difficulty: u8) -> NpcProfile {
        NpcProfile {
            name: "a fire goblin".into(),
            key: "fire goblin".into(),
            zone: zone.into(),
            mode,
            difficulty,
            game: Game::default(),
            kind: None,
            kills: 4,
            deaths_to_it: 0,
            health_samples: 0,
            health_min: 0,
            health_median: 0,
            health_max: 0,
            max_hit: 0,
            melee: vec![],
            casts: vec![],
            considered: vec![],
            rare: false,
            first_seen: 0,
            last_seen: 0,
            drops: vec![],
        }
    }

    #[test]
    fn a_zone_variant_names_its_tier() {
        assert_eq!(place(&npc("Befallen", Mode::Open, 0)), "Befallen");
        assert_eq!(
            place(&npc("Nagafen's Lair", Mode::Solo, 4)),
            "Nagafen's Lair · D4 · Solo, Refined"
        );
        assert_eq!(place(&npc("Guk", Mode::Instance, 0)), "Guk · D0 · Instance");
    }

    #[test]
    fn the_tier_filter_keeps_one_difficulty() {
        let open = npc("Befallen", Mode::Open, 0);
        let d0 = npc("Guk", Mode::Solo, 0);
        let d2 = npc("Guk", Mode::Solo, 2);
        assert!(Tier::All.holds(&open) && Tier::All.holds(&d2));
        assert!(Tier::Open.holds(&open) && !Tier::Open.holds(&d0));
        assert!(Tier::D(0).holds(&d0) && !Tier::D(0).holds(&d2));
        assert_eq!(mob_key(&d0), mob_key(&d2), "one creature, two tabs");
    }

    #[test]
    fn a_search_finds_a_creature_by_what_it_drops() {
        let mut n = npc("Guk", Mode::Solo, 2);
        n.drops = vec![NpcDrop {
            item: "Froglok Fishing Pole".into(),
            taken: 1,
            left: 0,
            quantity: 1,
            rate: Some(0.25),
            last: 0,
        }];
        assert!(matches(&n, "fishing"));
        assert!(matches(&n, "goblin"));
        assert!(!matches(&n, "orc"));
        let c = card_of(&n, false);
        assert_eq!(c.drops[0].rate, "25%");
        assert_eq!(c.drops[0].seen, "1 of 4");
    }

    #[test]
    fn rates_read_as_percentages() {
        assert_eq!(rate(1.0), "100%");
        assert_eq!(rate(0.333), "33%");
        assert_eq!(rate(0.004), "0.4%");
        assert_eq!(rate(2.0), "200%");
    }

    #[test]
    fn a_card_file_is_named_for_the_creature() {
        assert_eq!(slug("a fire goblin"), "a-fire-goblin");
        assert_eq!(slug("Lord Nagafen's Avatar"), "lord-nagafen-s-avatar");
    }

    #[test]
    fn one_entry_per_creature_with_its_difficulties_folded() {
        let mut d0 = npc("Guk", Mode::Solo, 0);
        d0.kills = 6;
        d0.health_samples = 6;
        d0.health_median = 900;
        d0.drops = vec![NpcDrop {
            item: "Froglok Eye".into(),
            taken: 3,
            left: 0,
            quantity: 3,
            rate: Some(0.5),
            last: 10,
        }];
        let mut d4 = npc("Guk", Mode::Solo, 4);
        let mut d4_group = npc("Guk", Mode::Group, 4);
        d4_group.kills = 1;
        d4.kills = 2;
        d4.health_samples = 2;
        d4.health_median = 5000;
        d4.drops = vec![NpcDrop {
            item: "Froglok Eye".into(),
            taken: 1,
            left: 1,
            quantity: 1,
            rate: Some(1.0),
            last: 20,
        }];
        let elsewhere = npc("Befallen", Mode::Open, 0);
        let ms = mobs(&[d0.clone(), d4.clone(), d4_group, elsewhere]);
        assert_eq!(ms.len(), 2, "one per creature and zone");
        let guk = ms.iter().find(|m| m.all.zone == "Guk").unwrap();
        assert_eq!(guk.tiers.len(), 2);
        assert_eq!(guk.where_seen(), "Guk · D0 D4");
        assert_eq!(
            guk.at(Tier::D(4)).unwrap().kills,
            3,
            "solo and group at D4 are one tab"
        );
        let all = fold(&[d0, d4]);
        assert_eq!(all.kills, 8);
        assert_eq!(all.drops[0].taken + all.drops[0].left, 5);
        assert_eq!(all.drops[0].rate, Some(5.0 / 8.0));
        let c = card_of(&all, true);
        assert_eq!(c.place, "Guk · every difficulty");
        assert_eq!(c.stats[2].1, "900–5,000");
    }
}
