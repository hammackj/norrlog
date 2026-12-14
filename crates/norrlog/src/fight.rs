//! One fight opened up: the Encounters detail, and the panels it draws
//! with.
//!
//! Fetched once when opened and never refreshed: a closed fight does not
//! change. The two charts are in `charts.rs`.

mod cards;
mod export;
mod marks;

pub(crate) use self::{cards::*, export::*, marks::*};

use crate::encounters::EncountersView;
use crate::format::{dur, num, when};
use crate::parts::BarAnim;
use crate::spell_tip::{SpellCards, spell_tip};
use crate::table::{self, Col, col, muted, tag};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable as _, h_flex, v_flex};
use norrlog_api::{AbilityGroup, AbilityStats, ActorStats, EncounterDetail, MeterRow};
use std::collections::{HashMap, HashSet};

/// What the detail remembers while it is open. Nothing persists past it.
#[derive(Default)]
pub struct FightUi {
    /// The Incoming subtab rather than Outgoing.
    pub incoming: bool,
    /// Meter rows whose ability breakdown is open, by actor key.
    pub open: HashSet<String>,
    /// The parse was copied for chat since this fight was opened.
    pub parse_copied: bool,
    /// Which meter export was last done ("text", "image", "saved"), or what
    /// went wrong with it.
    pub exported: Option<Result<&'static str, String>>,
}

const GROUP_COLS: &[Col] = &[
    col("Ability", None, false),
    col("Damage", Some(50.), true),
    col("DPS", Some(34.), true),
    col("% of group", Some(68.), true),
    col("Casts", Some(36.), true),
    col("Hits", Some(30.), true),
    col("Avg", Some(34.), true),
    col("Max", Some(34.), true),
    col("Crit", Some(32.), true),
];
const FLAT_COLS: &[Col] = &[
    col("Ability", None, false),
    col("Damage", Some(64.), true),
    col("%", Some(48.), true),
    col("Hits", Some(40.), true),
    col("Avg", Some(44.), true),
    col("Max", Some(44.), true),
    col("Crit", Some(40.), true),
];
const CRIT_COLS: &[Col] = &[
    col("Type", None, false),
    col("Hits", Some(60.), true),
    col("Crits", Some(60.), true),
    col("Rate", Some(60.), true),
];
const LEDGER_COLS: &[Col] = &[
    col("", None, false),
    col("", Some(60.), true),
    col("", Some(56.), true),
];
const HEAL_COLS: &[Col] = &[
    col("Heal spell", None, false),
    col("Healed", Some(64.), true),
    col("%", Some(48.), true),
    col("Casts", Some(44.), true),
    col("Ticks", Some(44.), true),
    col("Avg", Some(44.), true),
    col("Max", Some(44.), true),
];
const MOB_COLS: &[Col] = &[
    col("Creature", None, false),
    col("Killed", Some(56.), true),
    col("Damage into it", Some(110.), true),
    col("Its output", Some(80.), true),
    col("Loot", Some(44.), true),
    col("Resists", Some(56.), true),
];
const RESIST_COLS: &[Col] = &[
    col("Spell", None, false),
    col("Resisted", Some(70.), true),
    col("Landed", Some(60.), true),
    col("Rate", Some(50.), true),
];
const DEATH_COLS: &[Col] = &[
    col("Victim", None, false),
    col("Killed by", None, false),
    col("When", Some(130.), false),
];
const BLOW_COLS: &[Col] = &[
    col("When", Some(44.), true),
    col("From", None, false),
    col("Attack", None, false),
    col("Damage", Some(64.), true),
];
const LOOT_COLS: &[Col] = &[
    col("Item", None, false),
    col("Qty", Some(40.), true),
    col("From", None, false),
];

const NAME_SHARED: &str = "At least two creatures in this fight answered to this name — the log gives no id, so \
                           their damage, healing and deaths are pooled here and cannot be separated.";

impl EncountersView {
    pub(crate) fn render_fight(&self, d: &EncounterDetail, cx: &mut Context<Self>) -> Div {
        let s = &d.summary;
        let e = &d.encounter;
        let you = e.actors.get("you");

        let session = self
            .session_open
            .filter(|_| s.id == crate::encounters::SESSION);
        let mut sub = h_flex().gap_2().text_color(hex(MUTED));
        if let Some((fights, combat, began)) = session {
            // A session spans zones and builds; what it is made of is the
            // fights and the time spent in them, which every rate is over.
            sub = sub.child(format!(
                "{fights} fight{} since {} · {} in combat · rates are per second of combat",
                if fights == 1 { "" } else { "s" },
                when(Some(began)),
                dur(combat as f64)
            ));
        } else {
            sub = sub.child(s.zone.clone().unwrap_or_else(|| "unknown zone".into()));
            if s.difficulty > 0 {
                sub = sub.child(tag(format!("d{}", s.difficulty), PET));
            }
            sub = sub.child(format!(
                "· {} · {}",
                when(Some(s.start)),
                dur(s.duration as f64)
            ));
            if !s.build.is_empty() {
                sub = sub.child("·").child(tag(s.build.clone(), ACCENT));
            }
        }

        let mut meter_card = card("Damage meter").child(self.meter(&s.meter, &e.actors, cx));
        if let Some(note) = self.mark_note.text() {
            meter_card = meter_card.child(MarkNote::line(note));
        }
        if let Some(line) = pet_line(d) {
            meter_card = meter_card.child(hint(line));
        }
        meter_card = meter_card.child(crit_breakdown(&s.meter, s.duration));

        let healing = {
            let mut c = card("Healing").child(metric(
                &s.meter,
                Metric::Healing,
                "No healing in this fight",
                None,
            ));
            if let Some(t) = you.and_then(heal_spells) {
                c = c.child(div().mt_2().child(t));
            }
            c
        };

        let mut out = v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::BOLD)
                                    .child(s.title.clone()),
                            )
                            .child({
                                let line = parse_line(&s.title, s.duration, &s.meter);
                                Button::new("fight-copy-parse")
                                    .label(if self.fight.parse_copied {
                                        "Copied"
                                    } else {
                                        "Copy parse"
                                    })
                                    .small()
                                    .ghost()
                                    .tooltip(line.clone())
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            line.clone(),
                                        ));
                                        v.fight.parse_copied = true;
                                        cx.notify();
                                    }))
                            })
                            .child(self.export_buttons(d, cx)),
                    )
                    .child(sub)
                    .children(match &self.fight.exported {
                        Some(Err(e)) => Some(hint(format!("Could not export the meter: {e}"))),
                        _ => None,
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_3()
                    .child(stat("Your DPS", num(Some(s.your_dps)), None))
                    .child(stat("Your damage", num(Some(s.your_damage as f64)), None))
                    .child(stat(
                        "Damage to enemy",
                        num(Some(s.damage_to_enemies as f64)),
                        Some(format!("{} both sides", num(Some(s.total_damage as f64)))),
                    ))
                    .child(stat(
                        "Your healing",
                        num(Some(s.your_healing as f64)),
                        Some(format!("{} hps", num(Some(s.your_hps)))),
                    ))
                    .child(stat(
                        "Damage taken",
                        num(Some(s.your_damage_taken as f64)),
                        None,
                    )),
            )
            .children(crate::charts::dps_card(e, s))
            .child(split(
                meter_card,
                self.damage_panes(you, &s.outgoing_groups, cx),
            ))
            .child(split(
                healing,
                card("Damage taken").child(metric(
                    &s.meter,
                    Metric::Taken,
                    "Nobody took damage",
                    None,
                )),
            ))
            // A merged session keeps no timeline: each span belongs to the
            // fight it was cast in.
            .children(
                session
                    .is_none()
                    .then(|| crate::charts::timeline_card(e, s)),
            );

        if s.mobs.len() >= 2 {
            out = out.child(mobs_card(&s.mobs));
        }
        if !s.resists.is_empty() {
            out = out.child(resists_card(&s.resists));
        }
        out.child(split(deaths_card(&e.deaths), loot_card(e)))
    }

    /// The meter as a text table or a picture, ranked, your side only: see
    /// [`crate::meter_export`].
    fn export_buttons(&self, d: &EncounterDetail, cx: &mut Context<Self>) -> Div {
        let s = &d.summary;
        let heading = crate::meter_export::heading(&s.title, s.zone.as_deref(), s.duration);
        let done = |what: &str| matches!(&self.fight.exported, Some(Ok(w)) if *w == what);
        let text = {
            let t = crate::meter_export::text(&heading, s.duration, &s.meter);
            Button::new("fight-copy-text")
                .label(if done("text") {
                    "Copied"
                } else {
                    "Copy as text"
                })
                .small()
                .ghost()
                .tooltip("The ranked meter as a table, for a code block in Discord")
                .on_click(cx.listener(move |v, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(t.clone()));
                    v.fight.exported = Some(Ok("text"));
                    cx.notify();
                }))
        };
        let image = |id: &'static str, label: &'static str, save: bool| {
            let (heading, duration, meter) = (heading.clone(), s.duration, s.meter.clone());
            let file = format!("{}.png", file_stem(&s.title));
            Button::new(id)
                .label(if done(if save { "saved" } else { "image" }) {
                    if save { "Saved" } else { "Copied" }
                } else {
                    label
                })
                .small()
                .ghost()
                .tooltip(if save {
                    "Save the ranked meter as a PNG"
                } else {
                    "Copy the ranked meter as a picture, to paste into chat"
                })
                .on_click(cx.listener(move |_, _, window, cx| {
                    let (heading, meter, file) = (heading.clone(), meter.clone(), file.clone());
                    let path = save.then(|| {
                        let dir = std::env::var_os("HOME")
                            .or_else(|| std::env::var_os("USERPROFILE"))
                            .map(std::path::PathBuf::from)
                            .unwrap_or_else(|| ".".into());
                        cx.prompt_for_new_path(&dir, Some(&file))
                    });
                    // Detached: a save dialog can be held open as long as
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
                                let png = crate::meter_export::png(&heading, duration, &meter)?;
                                if let Some(p) = &path {
                                    std::fs::write(p, &png).map_err(|e| e.to_string())?;
                                    return Ok(None);
                                }
                                // Copied by the system's tool where GPUI
                                // cannot hold a picture; else left to GPUI.
                                match crate::meter_export::copy_png_natively(&png) {
                                    Some(done) => done.map(|()| None),
                                    None => Ok(Some(png)),
                                }
                            })
                            .await;
                        let _ = this.update(cx, |v, cx| {
                            v.fight.exported = Some(match made {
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
        };
        h_flex()
            .gap_1()
            .child(text)
            .child(image("fight-copy-image", "Copy image", false))
            .child(image("fight-save-image", "Save image…", true))
    }

    /// One row per actor that dealt damage. A row whose actor has abilities
    /// opens to their breakdown, as the renderer's `wireDrilldown`.
    fn meter(
        &self,
        meter: &[MeterRow],
        actors: &HashMap<String, ActorStats>,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = ranked(meter);
        if rows.is_empty() {
            return empty("No damage recorded");
        }
        let mut out = v_flex().gap_1();
        let on = self.on_mark(cx);
        for (r, folded, rank) in rows {
            let abilities = actors
                .get(&r.key)
                .filter(|_| !r.key.is_empty())
                .and_then(|st| ability_rows(st, r.damage, &r.key, &self.spells));
            let open = self.fight.open.contains(&r.key);
            let mut name = h_flex()
                .gap_1()
                .min_w_0()
                .overflow_hidden()
                .font_weight(FontWeight::MEDIUM)
                .child(rank_cell(rank));
            if abilities.is_some() {
                name = name.child(div().text_color(hex(MUTED)).child(if open {
                    "▾"
                } else {
                    "▸"
                }));
            }
            name = name.child(
                div()
                    .text_color(hex(side_name(&r)))
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(r.name.clone()),
            );
            name = name.children(class_tag(&r));
            if let Some((label, color)) = pet_tag(&r, folded) {
                name = name.child(tag(label, color));
            }
            if r.name_shared {
                name = name.child(
                    div()
                        .id(SharedString::from(format!("shared-{}", r.key)))
                        .child(tag("2+", MUTED))
                        .tooltip(|window, cx| Tooltip::new(NAME_SHARED).build(window, cx)),
                );
            }
            // Not on a creature you fought: nothing there to say.
            let target = MarkTarget::of(&r, meter);
            if let Some(t) = &target {
                name = name.child(mark_menu(t.clone(), on.clone()));
            }
            let nums = h_flex()
                .gap_3()
                .flex_none()
                .child(muted(format!("{:.0}% crit", r.crit_rate * 100.)))
                .child(muted(num(Some(r.damage as f64))))
                .child(
                    div()
                        .min_w(px(52.))
                        .flex()
                        .justify_end()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(num(Some(r.dps))),
                );
            let mut row = bar(r.share, side_bar(&r))
                .id(SharedString::from(format!("meter-{}", r.key)))
                .child(name)
                .child(nums);
            if abilities.is_some() {
                let key = r.key.clone();
                row = row
                    .cursor_pointer()
                    .tooltip(|window, cx| {
                        Tooltip::new("Click for the ability breakdown").build(window, cx)
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if !v.fight.open.remove(&key) {
                            v.fight.open.insert(key.clone());
                        }
                        cx.notify();
                    }));
            }
            out = match target {
                Some(t) => {
                    let on = on.clone();
                    out.child(
                        row.context_menu(move |menu, window, cx| t.menu(menu, &on, window, cx)),
                    )
                }
                None => out.child(row),
            };
            if let (true, Some(list)) = (open, abilities) {
                out = out.child(list);
            }
        }
        out
    }

    /// Marks from this view go to the daemon, then the fight is fetched again
    /// so the meter shows them.
    fn on_mark(&self, cx: &mut Context<Self>) -> OnMark {
        let view = cx.entity().downgrade();
        std::rc::Rc::new(move |name, ask, cx| {
            let _ = view.update(cx, |v, cx| v.mark(name, ask, cx));
        })
    }

    /// Outgoing and Incoming, two panes of one card: the same question from
    /// opposite directions.
    fn damage_panes(
        &self,
        you: Option<&ActorStats>,
        groups: &[AbilityGroup],
        cx: &mut Context<Self>,
    ) -> Div {
        let incoming = self.fight.incoming;
        let subtab =
            |id: &'static str, label: &'static str, count: u64, active: bool, to_in: bool| {
                div()
                    .id(id)
                    .flex()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(hex(BG)).text_color(hex(ACCENT)))
                    .when(!active, |d| {
                        d.text_color(hex(MUTED))
                            .hover(|s| s.bg(wash(TEXT, 0.05)).text_color(hex(TEXT)))
                    })
                    .child(label)
                    .child(div().text_color(hex(MUTED)).child(num(Some(count as f64))))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.fight.incoming = to_in;
                        cx.notify();
                    }))
            };
        let tabs = h_flex()
            .gap_1()
            .p(px(3.))
            .rounded(px(7.))
            .bg(hex(PANEL_2))
            .child(subtab(
                "pane-out",
                "Outgoing",
                you.map_or(0, |y| y.damage_done),
                !incoming,
                false,
            ))
            .child(subtab(
                "pane-in",
                "Incoming",
                you.map_or(0, |y| y.damage_taken),
                incoming,
                true,
            ));
        let body = if incoming {
            incoming_pane(you)
        } else {
            outgoing_pane(you, groups, &self.spells)
        };
        panel().child(div().flex().child(tabs)).child(body)
    }
}

// ---------------------------------------------------------------------------
// Building blocks.

fn panel() -> Div {
    v_flex()
        .gap_2()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .min_w_0()
}

fn card(title: &str) -> Div {
    panel().child(heading(title))
}

fn heading(title: &str) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hex(MUTED))
        .child(title.to_uppercase())
}

fn sub_heading(title: impl Into<SharedString>) -> Div {
    div()
        .mt_2()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hex(MUTED))
        .child(title.into())
}

fn empty(text: &'static str) -> Div {
    div().py_2().text_color(hex(MUTED)).child(text)
}

/// A muted note. `**x**` marks a figure the renderer sets in bold.
fn hint(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    let (plain, bold) = bold_runs(&text);
    let d = div().text_sm().text_color(hex(MUTED));
    if bold.is_empty() {
        return d.child(text);
    }
    let style = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        color: Some(hex(TEXT)),
        ..Default::default()
    };
    d.child(StyledText::new(plain).with_highlights(bold.into_iter().map(|r| (r, style))))
}

/// `**`-delimited runs: the text without the markers, and where each run
/// landed in it. An unpaired marker is left as it was.
fn bold_runs(s: &str) -> (String, Vec<std::ops::Range<usize>>) {
    let mut out = String::with_capacity(s.len());
    let mut runs = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find("**") {
        let Some(j) = rest[i + 2..].find("**") else {
            break;
        };
        out.push_str(&rest[..i]);
        let start = out.len();
        out.push_str(&rest[i + 2..i + 2 + j]);
        runs.push(start..out.len());
        rest = &rest[i + 2 + j + 2..];
    }
    out.push_str(rest);
    (out, runs)
}

/// Two cards side by side, wrapping to one column when the window is narrow.
fn split(a: Div, b: Div) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_3()
        .items_start()
        .child(a.flex_1().min_w(px(420.)))
        .child(b.flex_1().min_w(px(420.)))
}

fn stat(label: &'static str, value: String, note: Option<String>) -> Div {
    let mut c = v_flex()
        .gap_1()
        .p_3()
        .min_w(px(150.))
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .child(
            div()
                .text_xs()
                .text_color(hex(MUTED))
                .child(label.to_uppercase()),
        )
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        );
    if let Some(note) = note {
        c = c.child(div().text_xs().text_color(hex(MUTED)).child(note));
    }
    c
}

/// A meter row: a bar `share` wide behind a name and its numbers, the
/// renderer's `.row` with its `::before`.
fn bar(share: f64, color: Hsla) -> Div {
    bar_with(
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(relative(share.clamp(0., 1.) as f32))
            .bg(color)
            .into_any_element(),
    )
}

/// A bar row around a fill already built, such as `BarAnim`'s eased one.
fn bar_with(fill: AnyElement) -> Div {
    h_flex()
        .relative()
        .justify_between()
        .gap_3()
        .px(px(9.))
        .py(px(5.))
        .rounded(px(5.))
        .bg(hex(PANEL_2))
        .overflow_hidden()
        .child(fill)
}

/// The fill for a row: eased by `anim` when given one, else drawn at its width.
fn fill_for(anim: &mut Option<&mut BarAnim>, key: String, share: f64, color: Hsla) -> AnyElement {
    match anim {
        Some(a) => a.fill(key, share.clamp(0., 1.) as f32, color),
        None => div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(relative(share.clamp(0., 1.) as f32))
            .bg(color)
            .into_any_element(),
    }
}

/// A table row with the ability-table bar behind it, `share` of the whole.
fn bar_row(
    id: impl Into<ElementId>,
    cols: &[Col],
    cells: Vec<AnyElement>,
    share: f64,
) -> Stateful<Div> {
    table::row_dense(id, cols, cells).relative().child(
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(relative(share.clamp(0., 1.) as f32))
            .bg(wash(YOU, 0.22)),
    )
}

fn table_box(cols: &[Col], rows: Vec<AnyElement>) -> Div {
    v_flex()
        .rounded(px(6.))
        .border_1()
        .border_color(hex(BORDER))
        .overflow_hidden()
        .child(table::head_dense(cols))
        .children(rows)
}

/// An ability's name, carrying its spell card. A swing or a damage shield
/// is named by its verb ("slash", "flames"), and the spell that happens to
/// share the word is not what was done, so those carry none.
fn spell_name(id: SharedString, name: &str, kind: &str, spells: &Entity<SpellCards>) -> AnyElement {
    let el = div().id(id).child(name.to_string());
    if matches!(kind, "melee" | "damage shield") {
        el.into_any_element()
    } else {
        spell_tip(el, spells, name).into_any_element()
    }
}

fn cell(s: impl Into<SharedString>) -> AnyElement {
    div().child(s.into()).into_any_element()
}

fn dim(s: impl Into<SharedString>) -> AnyElement {
    muted(s).into_any_element()
}

fn side_name(r: &MeterRow) -> u32 {
    if r.is_you {
        YOU
    } else if r.is_pet {
        PET
    } else {
        TEXT
    }
}

fn side_bar(r: &MeterRow) -> Hsla {
    if r.is_you {
        wash(YOU, 0.3)
    } else if r.is_pet {
        wash(PET, 0.28)
    } else if r.is_enemy {
        wash(ENEMY, 0.22)
    } else {
        wash(TEXT, 0.1)
    }
}

// ---------------------------------------------------------------------------
// Panels.

pub(crate) enum Metric {
    Healing,
    Taken,
}

/// The dashboard's damage meter: `meterHtml(enc.meter)` with no actor map,
/// so no drill-down and no hover on the rows, but the same pet folding and
/// the same `2+` tag as the Encounters detail.
pub(crate) fn plain_meter(
    meter: &[MeterRow],
    empty_text: &'static str,
    mut anim: Option<&mut BarAnim>,
    on_mark: Option<OnMark>,
) -> Div {
    let rows = ranked(meter);
    if rows.is_empty() {
        return empty(empty_text);
    }
    v_flex().gap_1().children(
        rows.into_iter()
            .map(|(r, folded, rank)| {
                let mut name = h_flex()
                    .gap_1()
                    .min_w_0()
                    .overflow_hidden()
                    .font_weight(FontWeight::MEDIUM)
                    .child(rank_cell(rank));
                name = name.child(
                    div()
                        .text_color(hex(side_name(&r)))
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(r.name.clone()),
                );
                name = name.children(class_tag(&r));
                if let Some((label, color)) = pet_tag(&r, folded) {
                    name = name.child(tag(label, color));
                }
                if r.name_shared {
                    name = name.child(
                        div()
                            .id(SharedString::from(format!("dash-shared-{}", r.key)))
                            .child(tag("2+", MUTED))
                            .tooltip(|window, cx| Tooltip::new(NAME_SHARED).build(window, cx)),
                    );
                }
                let nums = h_flex()
                    .gap_3()
                    .flex_none()
                    .child(muted(format!("{:.0}% crit", r.crit_rate * 100.)))
                    .child(muted(num(Some(r.damage as f64))))
                    .child(
                        div()
                            .min_w(px(52.))
                            .flex()
                            .justify_end()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(num(Some(r.dps))),
                    );
                let row = bar_with(fill_for(
                    &mut anim,
                    format!("dmg-{}", r.key),
                    r.share,
                    side_bar(&r),
                ))
                .id(SharedString::from(format!("dash-meter-{}", r.key)))
                .child(name)
                .child(nums);
                // Right-click to say what someone is, as on a fight's meter.
                match (MarkTarget::of(&r, meter), on_mark.clone()) {
                    (Some(t), Some(on)) => row
                        .context_menu(move |menu, window, cx| t.menu(menu, &on, window, cx))
                        .into_any_element(),
                    _ => row.into_any_element(),
                }
            })
            .collect::<Vec<_>>(),
    )
}

/// `metricHtml`: one row set, filtered and sorted per metric.
pub(crate) fn metric(
    meter: &[MeterRow],
    m: Metric,
    empty_text: &'static str,
    mut anim: Option<&mut BarAnim>,
) -> Div {
    let value = |r: &MeterRow| match m {
        Metric::Healing => r.healing,
        Metric::Taken => r.damage_taken,
    };
    let mut rows: Vec<&MeterRow> = meter.iter().filter(|r| value(r) > 0).collect();
    rows.sort_by_key(|r| std::cmp::Reverse(value(r)));
    if rows.is_empty() {
        return empty(empty_text);
    }
    v_flex().gap_1().children(
        rows.into_iter()
            .map(|r| {
                let (share, rate) = match m {
                    Metric::Healing => (r.heal_share, Some(r.hps)),
                    Metric::Taken => (r.taken_share, None),
                };
                let mut nums = h_flex()
                    .gap_3()
                    .flex_none()
                    .child(muted(num(Some(value(r) as f64))));
                if let Some(rate) = rate {
                    nums = nums.child(
                        h_flex()
                            .gap_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(num(Some(rate)))
                            .child(muted("hps")),
                    );
                }
                let pane = if matches!(m, Metric::Healing) {
                    "heal"
                } else {
                    "taken"
                };
                bar_with(fill_for(
                    &mut anim,
                    format!("{pane}-{}", r.key),
                    share,
                    side_bar(r),
                ))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hex(side_name(r)))
                        .child(r.name.clone()),
                )
                .child(nums)
            })
            .collect::<Vec<_>>(),
    )
}

/// What one row took in from others when the meter was folded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Folded {
    pub pets: usize,
}

impl Folded {
    fn any(self) -> bool {
        self.pets > 0
    }
}

/// The meter's rows: pets folded into their owners, biggest first, and the
/// players on your side numbered. Enemies and mercenaries are on the meter
/// too, unranked: "3rd" means third among the people you fought with.
pub(crate) fn ranked(meter: &[MeterRow]) -> Vec<(MeterRow, Folded, Option<usize>)> {
    let mut rows = fold_pets(meter.iter().filter(|r| r.damage > 0).cloned().collect());
    // Folding moves damage onto owners, so the order is only right after it.
    rows.sort_by_key(|(r, _)| std::cmp::Reverse(r.damage));
    let mut n = 0;
    rows.into_iter()
        .map(|(r, folded)| {
            let rank = ((!r.is_enemy || r.is_pet) && !is_merc(&r)).then(|| {
                n += 1;
                n
            });
            (r, folded, rank)
        })
        .collect()
}

pub(crate) fn is_merc(r: &MeterRow) -> bool {
    r.pet_kind.as_deref() == Some("mercenary") || r.role.as_deref() == Some("mercenary")
}

/// The rank in front of a meter row's name, in a fixed width so the names
/// line up whether there are nine rows or ninety.
fn rank_cell(rank: Option<usize>) -> Div {
    div()
        .w(px(22.))
        .flex_none()
        .flex()
        .justify_end()
        .text_color(hex(MUTED))
        .font_weight(FontWeight::NORMAL)
        .children(rank.map(|n| format!("{n}.")))
}

/// Fold each summoned pet into its owner, as `foldPets`: never your own
/// pets, never a charm, and only into an owner that is on the meter.
/// Mercenaries never fold: a player's damage is the player's own, and a
/// mercenary keeps its row, tagged with its job and whose it is.
fn fold_pets(rows: Vec<MeterRow>) -> Vec<(MeterRow, Folded)> {
    let mut out: Vec<(MeterRow, Folded)> =
        rows.into_iter().map(|r| (r, Folded::default())).collect();
    let mut absorbed = vec![false; out.len()];
    for i in 0..out.len() {
        let r = &out[i].0;
        if r.pet_kind.as_deref() != Some("summoned") {
            continue;
        }
        if r.is_you || r.is_pet {
            continue;
        }
        let Some(owner) = r.pet_owner.as_deref() else {
            continue;
        };
        let Some(o) = out.iter().position(|(x, _)| x.name == owner) else {
            continue;
        };
        if o == i {
            continue;
        }
        if absorbed[o] {
            continue;
        }
        let (damage, dps, share) = (r.damage, r.dps, r.share);
        let (row, n) = &mut out[o];
        row.damage += damage;
        row.dps += dps;
        row.share += share;
        n.pets += 1;
        absorbed[i] = true;
    }
    out.into_iter()
        .zip(absorbed)
        .filter(|(_, gone)| !gone)
        .map(|(r, _)| r)
        .collect()
}

/// `petTag`: what kind of pet a row is, and whose; or what it took in.
pub(crate) fn pet_tag(r: &MeterRow, folded: Folded) -> Option<(String, u32)> {
    if folded.any() {
        return Some((
            format!("+{} pet{}", folded.pets, plural(folded.pets as u64)),
            MUTED,
        ));
    }
    let kind = r.pet_kind.as_deref()?;
    let merc;
    let label = match kind {
        "charmed" => "charmed",
        "mercenary" => {
            // "healer merc", or "merc" when nobody said its job.
            merc = match r
                .merc_type
                .as_deref()
                .and_then(|t| norrlog_api::MERC_TYPES.iter().find(|(v, ..)| *v == t))
            {
                Some((.., tag)) => format!("{tag} merc"),
                None => "merc".into(),
            };
            merc.as_str()
        }
        _ => "pet",
    };
    if r.is_pet {
        return Some((label.to_string(), PET));
    }
    Some((
        r.pet_owner
            .as_ref()
            // "healer merc · Garrow": the job and the owner, told apart.
            .map_or_else(
                || label.to_string(),
                |o| {
                    let sep = if kind == "mercenary" { " · " } else { " " };
                    format!("{label}{sep}{o}")
                },
            ),
        MUTED,
    ))
}

/// The sentence under the meter about what your pets added.
fn pet_line(d: &EncounterDetail) -> Option<String> {
    let pets = if d.your_pets.is_empty() {
        &d.charmed_pets
    } else {
        &d.your_pets
    };
    if pets.is_empty() {
        return None;
    }
    let s = &d.summary;
    let own = d.encounter.actors.get("you").map_or(0, |y| y.damage_done);
    Some(pet_sentence(
        pets.len(),
        d.charmed_pets.len(),
        own,
        d.your_damage_with_pets,
        s.duration,
        s.charm_uptime,
        s.charm_breaks,
    ))
}

/// `pets` you had, `charmed` of them charmed; `own` your damage alone, `with`
/// it plus the pets'.
fn pet_sentence(
    pets: usize,
    charmed: usize,
    own: u64,
    with: u64,
    duration: i64,
    uptime: f64,
    breaks: u32,
) -> String {
    // Only "charmed" when every one of them was: a magician's pet and a
    // bard's charm can share a meter.
    let all_charmed = charmed == pets && charmed > 0;
    let word = match (all_charmed, charmed == 1, pets == 1) {
        (true, true, _) => "Your charmed pet",
        (true, false, _) => "Charmed pets",
        (false, _, true) => "Your pet",
        (false, _, false) => "Your pets",
    };
    let mut line = format!(
        "{word} contributed **{}** damage — your total including pets is **{}** ({} dps).",
        num(Some(with.saturating_sub(own) as f64)),
        num(Some(with as f64)),
        num(Some(if duration > 0 {
            with as f64 / duration as f64
        } else {
            0.
        })),
    );
    if charmed > 0 {
        line.push_str(&format!(
            " Charm held **{}** of the fight",
            charm_pct(uptime, breaks)
        ));
        if breaks > 0 {
            line.push_str(&format!(
                ", breaking {} time{}.",
                breaks,
                plural(breaks as u64)
            ));
        } else {
            line.push_str(" without breaking.");
        }
    }
    line
}

/// A broken charm did not hold all of the fight, however the rounding falls.
fn charm_pct(uptime: f64, breaks: u32) -> String {
    let pct = uptime.min(1.) * 100.;
    if breaks > 0 && pct > 99. {
        ">99%".into()
    } else {
        format!("{pct:.0}%")
    }
}

/// Swings at you and the share you avoided, as the Incoming pane's head.
fn avoidance(you: &ActorStats) -> (u64, f64) {
    let hits: u64 = you.damage_taken_by_ability.values().map(|a| a.hits).sum();
    let avoided = you.attacks_missed + you.avoided;
    let swings = hits + avoided;
    (
        swings,
        if swings > 0 {
            avoided as f64 / swings as f64 * 100.
        } else {
            0.
        },
    )
}

/// The cause, extra-attack and stun lines under the crit table.
fn crit_hints(you: &MeterRow, duration: i64) -> Vec<String> {
    let mut out = Vec::new();
    let causes: Vec<_> = you.crit_by_flag.iter().filter(|c| c.1 > 0).collect();
    if causes.len() > 1 {
        out.push(format!(
            "From {}. A slay is a critical against undead and only fires there, so it moves the melee rate on an \
             undead pull and not elsewhere.",
            causes.iter().map(|(f, n)| format!("**{f}** {}×", int(*n))).collect::<Vec<_>>().join(" · ")
        ));
    }
    if !you.finishers.is_empty() {
        out.push(format!(
            "Finishers: {}.",
            you.finishers
                .iter()
                .map(|(f, n, d)| {
                    let share = if you.damage > 0 {
                        format!(
                            ", {:.0}% of your damage",
                            *d as f64 / you.damage as f64 * 100.
                        )
                    } else {
                        String::new()
                    };
                    format!("**{f}** {}× for {}{share}", int(*n), num(Some(*d as f64)))
                })
                .collect::<Vec<_>>()
                .join(" · ")
        ));
    }
    let extras: Vec<_> = you.swings_by_flag.iter().filter(|c| c.1 > 0).collect();
    if !extras.is_empty() {
        let swings = you.melee_swings;
        out.push(format!(
            "Extra attacks: {}. Counted on hits and misses alike — a flurry that missed still fired.",
            extras
                .iter()
                .map(|(f, n)| {
                    let rate =
                        if swings > 0 { format!(" ({:.1}% of swings)", *n as f64 / swings as f64 * 100.) } else { String::new() };
                    format!("**{f}** {}×{rate}", int(*n))
                })
                .collect::<Vec<_>>()
                .join(" · ")
        ));
    }
    if you.stunned_seconds > 0 || you.stuns > 0 {
        let of = if duration > 0 {
            format!(
                " of {} ({:.0}% of the fight)",
                dur(duration as f64),
                you.stunned_seconds as f64 / duration as f64 * 100.
            )
        } else {
            String::new()
        };
        let more = if you.stuns_avoided > 0 {
            format!(", shrugging off {} more", you.stuns_avoided)
        } else {
            String::new()
        };
        out.push(format!(
            "Stunned for **{}**{of}, across {} stun{}{more}.",
            dur(you.stunned_seconds as f64),
            you.stuns,
            plural(you.stuns as u64)
        ));
    }
    out
}

/// Overhealing, over the heals that stated it: a floor, with its denominator.
fn overheal_line(you: &MeterRow) -> Option<String> {
    if you.over_heal_measured == 0 {
        return None;
    }
    Some(format!(
        "Overhealed **{}** of {} attempted ({:.0}%), measured on {} of {} heals — the client states the pre-cap figure \
         on some lines and not others, so the real waste is at least this much.",
        num(Some(you.over_healing as f64)),
        num(Some(you.healing_attempted as f64)),
        you.over_healing as f64 / you.healing_attempted.max(1) as f64 * 100.,
        int(you.over_heal_measured),
        int(you.heals)
    ))
}

/// `dps()`: one decimal under 10, where a dot at 8.4 and a proc at 8.9 are
/// different rows; a dash when there is no figure.
fn dps_text(v: Option<f64>) -> String {
    match v {
        None => "—".into(),
        Some(v) if v < 10. => format!("{v:.1}"),
        Some(v) => num(Some(v)),
    }
}

fn resist_rate(resisted: u64, landed: u64) -> String {
    let attempts = resisted + landed;
    if attempts == 0 {
        "—".into()
    } else {
        format!("{:.0}%", resisted as f64 / attempts as f64 * 100.)
    }
}

fn coin_pp(copper: u64) -> String {
    format!("{:.2} pp", copper as f64 / 1000.)
}

fn crit_pct(crits: u64, hits: u64) -> f64 {
    if hits > 0 {
        crits as f64 / hits as f64 * 100.
    } else {
        0.
    }
}

/// `toLocaleString()` for a count: grouped, no decimals.
fn int(n: u64) -> String {
    num(Some(n as f64))
}

fn blank(n: u64) -> String {
    if n == 0 { String::new() } else { n.to_string() }
}

fn plural(n: u64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests;
