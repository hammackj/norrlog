//! One fight opened up: the Encounters detail, and the panels it draws
//! with.
//!
//! Fetched once when opened and never refreshed: a closed fight does not
//! change. The two charts are in `charts.rs`.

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
        out.child(split(deaths_card(&e.deaths), loot_card(e, &self.items)))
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

/// `outgoingPaneHtml`: your damage grouped by mechanism, or the flat list
/// for a fight parsed before abilities carried a kind.
fn outgoing_pane(
    you: Option<&ActorStats>,
    groups: &[AbilityGroup],
    spells: &Entity<SpellCards>,
) -> Div {
    let Some(you) = you.filter(|y| y.damage_done > 0) else {
        return empty("No damage dealt");
    };
    let total = you.damage_done as f64;
    if groups.is_empty() {
        let mut list: Vec<(&String, &AbilityStats)> = you.by_ability.iter().collect();
        list.sort_by(|a, b| b.1.total.cmp(&a.1.total).then_with(|| a.0.cmp(b.0)));
        list.truncate(16);
        let texts: Vec<Vec<String>> = list
            .iter()
            .map(|(name, a)| {
                vec![
                    (*name).clone(),
                    num(Some(a.total as f64)),
                    format!("{:.1}%", a.total as f64 / total * 100.),
                    a.hits.to_string(),
                    format!(
                        "{:.0}",
                        if a.hits > 0 {
                            a.total as f64 / a.hits as f64
                        } else {
                            0.
                        }
                    ),
                    a.max.to_string(),
                    format!("{:.0}%", crit_pct(a.crits, a.hits)),
                ]
            })
            .collect();
        let cols = table::fit(FLAT_COLS, &texts);
        let rows = list
            .into_iter()
            .zip(texts)
            .map(|((name, a), t)| {
                let mut t = t.into_iter();
                let mut next = || t.next().unwrap_or_default();
                bar_row(
                    SharedString::from(format!("flat-{name}")),
                    &cols,
                    vec![
                        cell(next()),
                        cell(next()),
                        dim(next()),
                        dim(next()),
                        cell(next()),
                        cell(next()),
                        dim(next()),
                    ],
                    a.total as f64 / total,
                )
                .into_any_element()
            })
            .collect();
        return v_flex().child(table_box(&cols, rows));
    }
    // The numbers as text first, so every group's table takes the same
    // fitted widths and the groups line up with one another.
    let texts: Vec<Vec<Vec<String>>> = groups
        .iter()
        .map(|g| {
            g.abilities
                .iter()
                .map(|a| {
                    vec![
                        a.name.clone(),
                        num(Some(a.damage as f64)),
                        dps_text(Some(a.dps)),
                        format!("{:.1}%", a.share * 100.),
                        if a.casts > 0 {
                            num(Some(a.casts as f64))
                        } else {
                            "—".into()
                        },
                        a.hits.to_string(),
                        format!("{:.0}", a.average),
                        a.max.to_string(),
                        format!("{:.0}%", crit_pct(a.crits, a.hits)),
                    ]
                })
                .collect()
        })
        .collect();
    let cols = table::fit(
        GROUP_COLS,
        &texts.iter().flatten().cloned().collect::<Vec<_>>(),
    );
    let mut out = v_flex().gap_1();
    for (g, texts) in groups.iter().zip(texts) {
        out = out.child(
            h_flex()
                .mt_2()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(g.group.to_uppercase()),
                )
                .child(div().text_xs().text_color(hex(MUTED)).child(format!(
                    "{} · {} dps · {:.0}% of your damage",
                    num(Some(g.damage as f64)),
                    dps_text(Some(g.dps)),
                    g.share * 100.
                ))),
        );
        let rows = g
            .abilities
            .iter()
            .zip(texts)
            .map(|(a, t)| {
                let mut t = t.into_iter().skip(1);
                let mut next = || t.next().unwrap_or_default();
                bar_row(
                    SharedString::from(format!("og-{}-{}", g.group, a.name)),
                    &cols,
                    vec![
                        spell_name(
                            SharedString::from(format!("sp-og-{}-{}", g.group, a.name)),
                            &a.name,
                            you.by_ability.get(&a.name).map_or("", |s| s.kind.as_str()),
                            spells,
                        ),
                        cell(next()),
                        cell(next()),
                        dim(next()),
                        dim(next()),
                        dim(next()),
                        cell(next()),
                        cell(next()),
                        dim(next()),
                    ],
                    a.damage as f64 / total,
                )
                .into_any_element()
            })
            .collect();
        out = out.child(table_box(&cols, rows));
    }
    out
}

/// `incomingPaneHtml`: what hit you, three ways.
fn incoming_pane(you: Option<&ActorStats>) -> Div {
    let Some(you) = you.filter(|y| y.damage_taken > 0) else {
        return empty("You took no damage");
    };
    let total = you.damage_taken as f64;
    let section = |title: &'static str, list: Vec<(String, u64, u64, u64)>| {
        let mut list: Vec<_> = list.into_iter().filter(|x| x.1 > 0).collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        list.truncate(12);
        let body = if list.is_empty() {
            empty("None")
        } else {
            v_flex()
                .gap_1()
                .children(list.into_iter().map(|(name, t, hits, max)| {
                    let mut nums = h_flex().gap_3().flex_none();
                    if hits > 0 {
                        nums = nums.child(muted(format!(
                            "{} hits · max {}",
                            num(Some(hits as f64)),
                            num(Some(max as f64))
                        )));
                    }
                    bar(t as f64 / total, wash(ENEMY, 0.22))
                        .child(div().font_weight(FontWeight::MEDIUM).child(name))
                        .child(
                            nums.child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(num(Some(t as f64))),
                            ),
                        )
                }))
        };
        v_flex()
            .gap_1()
            .child(sub_heading(title.to_uppercase()))
            .child(body)
    };
    let (swings, avoid) = avoidance(you);
    v_flex()
        .gap_1()
        .child(hint(format!(
            "Took {} · avoided {:.0}% of {} attacks · {}",
            num(Some(total)),
            avoid,
            num(Some(swings as f64)),
            if you.deaths > 0 {
                format!("died {}×", you.deaths)
            } else {
                "survived".into()
            }
        )))
        .child(section(
            "By type",
            you.damage_taken_by_kind
                .iter()
                .map(|(k, v)| (k.clone(), *v, 0, 0))
                .collect(),
        ))
        .child(section(
            "By attacker",
            you.damage_taken_by_source
                .iter()
                .map(|(k, v)| (k.clone(), *v, 0, 0))
                .collect(),
        ))
        .child(section(
            "By attack",
            you.damage_taken_by_ability
                .iter()
                .map(|(k, a)| (k.clone(), a.total, a.hits, a.max))
                .collect(),
        ))
}

/// `critBreakdownHtml`: crit rate per mechanism, the swing ledgers, and the
/// lines that explain a fight's numbers (stuns, extra attacks, overhealing).
fn crit_breakdown(meter: &[MeterRow], duration: i64) -> Div {
    let Some(you) = meter.iter().find(|r| r.is_you) else {
        return div();
    };
    if you.crit_by_kind.is_empty() && you.heals == 0 {
        return div();
    }
    let mut rows: Vec<AnyElement> = you
        .crit_by_kind
        .iter()
        .map(|(kind, hits, crits, rate)| {
            table::row_dense(
                SharedString::from(format!("crit-{kind}")),
                CRIT_COLS,
                vec![
                    cell(kind.clone()),
                    cell(int(*hits)),
                    cell(int(*crits)),
                    cell(format!("{:.1}%", rate * 100.)),
                ],
            )
            .into_any_element()
        })
        .collect();
    if you.heals > 0 {
        rows.push(
            table::row_dense(
                "crit-healing",
                CRIT_COLS,
                vec![
                    div()
                        .text_color(hex(YOU))
                        .child("healing")
                        .into_any_element(),
                    cell(int(you.heals)),
                    cell(int(you.heal_crits)),
                    cell(format!("{:.1}%", you.heal_crit_rate * 100.)),
                ],
            )
            .border_t_1()
            .border_color(hex(BORDER))
            .into_any_element(),
        );
    }
    let mut out = v_flex()
        .gap_2()
        .child(sub_heading("YOUR CRIT RATE BY TYPE"))
        .child(table_box(CRIT_COLS, rows));
    for line in crit_hints(you, duration) {
        out = out.child(hint(line));
    }
    let ledgers = [
        ledger(
            &you.offence_outcomes,
            "Your swings",
            "Missed is you not connecting; the rest is the target stopping you.",
        ),
        ledger(
            &you.defence_outcomes,
            "Swings at you",
            "Everything below landed is avoidance — the part you can gear for.",
        ),
    ];
    if ledgers.iter().any(Option::is_some) {
        out = out.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_3()
                .children(ledgers.into_iter().flatten()),
        );
    }
    if let Some(line) = overheal_line(you) {
        out = out.child(hint(line));
    }
    out
}

/// What became of the swings one way: each outcome over the total.
fn ledger(rows: &[(String, u64)], title: &str, note: &'static str) -> Option<Div> {
    let total: u64 = rows.iter().map(|r| r.1).sum();
    if total == 0 {
        return None;
    }
    let mut sorted = rows.to_vec();
    sorted.sort_by_key(|r| std::cmp::Reverse(r.1));
    let body = sorted
        .into_iter()
        .map(|(what, n)| {
            let share = n as f64 / total as f64;
            bar_row(
                SharedString::from(format!("ledger-{title}-{what}")),
                LEDGER_COLS,
                vec![
                    cell(what),
                    cell(int(n)),
                    dim(format!("{:.1}%", share * 100.)),
                ],
                share,
            )
            .into_any_element()
        })
        .collect::<Vec<_>>();
    Some(
        v_flex()
            .flex_1()
            .min_w(px(200.))
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.to_string()),
                    )
                    .child(muted(format!("{} swings", int(total)))),
            )
            .child(
                v_flex()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(hex(BORDER))
                    .overflow_hidden()
                    .children(body),
            )
            .child(hint(note)),
    )
}

/// The heal-spell table under the healing meter: top 12.
fn heal_spells(you: &ActorStats) -> Option<Div> {
    let mut list: Vec<(&String, &AbilityStats)> = you.healing_by_spell.iter().collect();
    if list.is_empty() {
        return None;
    }
    list.sort_by(|a, b| b.1.total.cmp(&a.1.total).then_with(|| a.0.cmp(b.0)));
    let rows = list
        .into_iter()
        .take(12)
        .map(|(name, a)| {
            let share = if you.healing_done > 0 {
                a.total as f64 / you.healing_done as f64 * 100.
            } else {
                0.
            };
            let mut n = h_flex().gap_1().child(name.clone());
            if a.kind == "hot" {
                n = n.child(tag("hot", PET));
            }
            table::row_dense(
                SharedString::from(format!("heal-{name}")),
                HEAL_COLS,
                vec![
                    n.into_any_element(),
                    cell(num(Some(a.total as f64))),
                    dim(format!("{share:.1}%")),
                    // A dash where the cast was never seen: a zero would
                    // claim it was never cast.
                    dim(if a.casts > 0 {
                        num(Some(a.casts as f64))
                    } else {
                        "—".into()
                    }),
                    dim(a.hits.to_string()),
                    cell(format!(
                        "{:.0}",
                        if a.hits > 0 {
                            a.total as f64 / a.hits as f64
                        } else {
                            0.
                        }
                    )),
                    cell(a.max.to_string()),
                ],
            )
            .into_any_element()
        })
        .collect();
    Some(table_box(HEAL_COLS, rows))
}

fn mobs_card(mobs: &[norrlog_api::MobBreakdown]) -> Div {
    let rows = mobs
        .iter()
        .map(|m| {
            table::row_dense(
                SharedString::from(format!("fought-{}", m.name)),
                MOB_COLS,
                vec![
                    cell(m.name.clone()),
                    cell(blank(m.kills as u64)),
                    cell(num(Some(m.damage_done_to_it as f64))),
                    dim(num(Some(m.damage_it_did as f64))),
                    dim(blank(m.loot as u64)),
                    dim(blank(m.resists)),
                ],
            )
            .into_any_element()
        })
        .collect();
    card("What was fought").child(table_box(MOB_COLS, rows)).child(hint(
        "A fight is bounded by a lull in combat, so a pull that ran straight into the next one is a single \
         encounter. This splits it back out by creature without pretending they were separate fights.",
    ))
}

fn resists_card(resists: &[norrlog_api::ResistTally]) -> Div {
    card("Resisted").child(resists_table(resists))
}

/// The most resistant targets to name under a spell; a session's worth of
/// them would otherwise run on for lines.
const RESIST_TARGETS_SHOWN: usize = 5;

/// What was resisted, per spell, with who resisted it and the rate where the
/// spell also landed. Shared by a fight and the dashboard's session and zone.
pub(crate) fn resists_table(resists: &[norrlog_api::ResistTally]) -> Div {
    let rows = resists
        .iter()
        .map(|r| {
            let mut who = r
                .targets
                .iter()
                .take(RESIST_TARGETS_SHOWN)
                .map(|(t, n)| {
                    if *n > 1 {
                        format!("{t} ×{n}")
                    } else {
                        t.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            if r.targets.len() > RESIST_TARGETS_SHOWN {
                who.push_str(&format!(
                    " and {} more",
                    r.targets.len() - RESIST_TARGETS_SHOWN
                ));
            }
            table::row_dense(
                SharedString::from(format!("resist-{}", r.spell)),
                RESIST_COLS,
                vec![
                    v_flex()
                        .child(r.spell.clone())
                        .child(muted(who).text_sm())
                        .into_any_element(),
                    cell(r.resisted.to_string()),
                    dim(r.landed.to_string()),
                    cell(resist_rate(r.resisted, r.landed)),
                ],
            )
            .into_any_element()
        })
        .collect();
    v_flex().child(table_box(RESIST_COLS, rows)).child(hint(
        "Landed counts come from your own ability breakdown, so a spell that sometimes worked carries a real \
         rate rather than a bare failure count. A spell that never landed shows no rate.",
    ))
}

fn deaths_card(deaths: &[norrlog_api::DeathRecord]) -> Div {
    let c = card("Deaths");
    if deaths.is_empty() {
        return c.child(empty("Nothing died"));
    }
    let rows = deaths
        .iter()
        .enumerate()
        .map(|(i, x)| {
            table::row_dense(
                SharedString::from(format!("death-{i}")),
                DEATH_COLS,
                vec![
                    cell(x.victim.clone()),
                    dim(x.killer.clone().unwrap_or_else(|| "—".into())),
                    dim(when(Some(x.timestamp))),
                ],
            )
            .into_any_element()
        })
        .collect();
    let mut c = c.child(table_box(DEATH_COLS, rows));
    for (i, x) in deaths
        .iter()
        .enumerate()
        .filter(|(_, x)| !x.final_blows.is_empty())
    {
        c = c.child(
            v_flex()
                .mt_2()
                .gap_1()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Before {} died", x.victim)),
                )
                .child(hint(death_window_line(x))),
        );
        // Oldest first, so it reads toward the death; the record keeps them
        // newest first.
        let rows = x
            .final_blows
            .iter()
            .rev()
            .enumerate()
            .map(|(j, h)| {
                table::row_dense(
                    SharedString::from(format!("death-{i}-hit-{j}")),
                    BLOW_COLS,
                    vec![
                        dim(seconds_before(x.timestamp, h.at)),
                        cell(h.source.clone()),
                        dim(h.ability.clone()),
                        cell(num(Some(h.amount as f64))),
                    ],
                )
                .into_any_element()
            })
            .collect();
        c = c.child(table_box(BLOW_COLS, rows));
    }
    c
}

/// How long before a death a hit landed: `-3s`, or `0s` on the same second.
/// The log's clock is whole seconds, so nothing finer is claimed.
fn seconds_before(death: i64, hit: i64) -> String {
    match death - hit {
        d if d <= 0 => "0s".into(),
        d => format!("-{d}s"),
    }
}

/// What the table under a death adds up to, and over how long.
///
/// The record keeps only the last few hits but totals the whole window, so
/// when the two differ the line says how much of the total the table shows,
/// rather than letting the rows pass for every hit there was.
fn death_window_line(x: &norrlog_api::DeathRecord) -> String {
    let shown: u64 = x.final_blows.iter().map(|h| h.amount).sum();
    let n = x.final_blows.len();
    let hits = if n == 1 { "hit" } else { "hits" };
    let total = num(Some(x.damage_in_window as f64));
    let window = norrlog_api::DEATH_WINDOW;
    if shown >= x.damage_in_window {
        format!("{total} damage taken in the last {window}s, {n} {hits}")
    } else {
        format!(
            "{total} damage taken in the last {window}s; the last {n} {hits}, {} of it, are below",
            num(Some(shown as f64))
        )
    }
}

/// With the item card on each name, which the renderer's table lacks.
fn loot_card(e: &norrlog_api::Encounter, items: &Entity<crate::item_tip::ItemCards>) -> Div {
    let c = card("Loot & coin");
    if e.loot.is_empty() && e.coin_copper == 0 {
        return c.child(empty("No loot"));
    }
    let mut c = c;
    if e.coin_copper > 0 {
        c = c.child(hint(format!("Coin: {}", coin_pp(e.coin_copper))));
    }
    let rows = e
        .loot
        .iter()
        .enumerate()
        .map(|(i, l)| {
            table::row_dense(
                SharedString::from(format!("loot-{i}")),
                LOOT_COLS,
                vec![
                    crate::item_tip::item_tip(
                        div()
                            .id(SharedString::from(format!("loot-item-{i}")))
                            .child(l.item.clone()),
                        items,
                        &l.item,
                    )
                    .into_any_element(),
                    cell(l.quantity.to_string()),
                    dim(l.source.clone().unwrap_or_else(|| "—".into())),
                ],
            )
            .into_any_element()
        })
        .collect();
    c.child(table_box(LOOT_COLS, rows))
}

// ---------------------------------------------------------------------------
// The arithmetic and wording, kept apart from drawing so it can be tested.

/// An actor's own abilities, biggest first, as the renderer's drill list.
/// Shares are of that actor's damage: the question inside a row is where
/// *its* damage came from.
fn ability_rows(
    st: &ActorStats,
    total: u64,
    key: &str,
    spells: &Entity<SpellCards>,
) -> Option<Div> {
    let mut rows: Vec<(&String, &AbilityStats)> =
        st.by_ability.iter().filter(|(_, a)| a.total > 0).collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by(|a, b| b.1.total.cmp(&a.1.total).then_with(|| a.0.cmp(b.0)));
    let sum = if total > 0 {
        total
    } else {
        rows.iter().map(|r| r.1.total).sum::<u64>().max(1)
    } as f64;
    Some(
        v_flex()
            .gap(px(2.))
            .pl_4()
            .children(rows.into_iter().map(|(name, a)| {
                bar(a.total as f64 / sum, wash(YOU, 0.18))
                    .py(px(3.))
                    .child(
                        h_flex()
                            .gap_1()
                            .min_w_0()
                            // The name gives way to the numbers, not the kind tag.
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(spell_name(
                                        SharedString::from(format!("sp-dr-{key}-{name}")),
                                        name,
                                        &a.kind,
                                        spells,
                                    )),
                            )
                            .child(
                                tag(
                                    if a.kind.is_empty() {
                                        "?".into()
                                    } else {
                                        a.kind.clone()
                                    },
                                    ACCENT,
                                )
                                .flex_none(),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .flex_none()
                            .child(muted(drill_counts(a)))
                            .child(muted(format!(
                                "avg {} · max {}",
                                num(Some(if a.hits > 0 {
                                    (a.total as f64 / a.hits as f64).round()
                                } else {
                                    0.
                                })),
                                num(Some(a.max as f64))
                            )))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(num(Some(a.total as f64))),
                            ),
                    )
            }))
            .children(also_cast(st).map(|line| div().pt_1().child(hint(line)))),
    )
}

/// What an actor cast in the fight that did no damage — heals, buffs, a
/// creature's debuffs — most cast first: `Also cast: Complete Heal ×2`.
fn also_cast(st: &ActorStats) -> Option<String> {
    let mut casts: Vec<(&String, u64)> = st
        .by_ability
        .iter()
        .filter(|(_, a)| a.total == 0 && a.casts > 0)
        .map(|(n, a)| (n, a.casts))
        .collect();
    if casts.is_empty() {
        return None;
    }
    casts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    // A cast the client did not name ("begins to cast a spell") is still a
    // cast, and says so rather than printing as a bare count.
    let list: Vec<String> = casts
        .iter()
        .map(|(n, c)| {
            let n = if n.is_empty() {
                "unnamed spell"
            } else {
                n.as_str()
            };
            format!("{n} ×{c}")
        })
        .collect();
    Some(format!("Also cast: {}", list.join(", ")))
}

/// `{n} casts · {n} hits · {c}% crit`, casts only where they were recorded.
fn drill_counts(a: &AbilityStats) -> String {
    let casts = if a.casts > 0 {
        format!("{} cast{} · ", a.casts, plural(a.casts))
    } else {
        String::new()
    };
    format!(
        "{casts}{} hit{} · {:.0}% crit",
        a.hits,
        plural(a.hits),
        crit_pct(a.crits, a.hits)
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

/// What a mark menu asks for: what a name is and whose, or its class.
#[derive(Clone)]
pub(crate) enum MarkAsk {
    /// "player", "mercenary" or "pet", the owner, and a mercenary's job;
    /// a role of `None` takes the mark back.
    Role(Option<&'static str>, Option<String>, Option<String>),
    /// A class's full name; `None` takes it back.
    Class(Option<String>),
}

impl MarkAsk {
    /// The body `/api/actor-marks` or `/api/actor-classes` takes, and which.
    pub(crate) fn request(&self, name: &str) -> (&'static str, serde_json::Value) {
        match self {
            MarkAsk::Role(role, owner, merc_type) => (
                "/api/actor-marks",
                serde_json::json!({
                    "name": name, "role": role, "owner": owner, "merc_type": merc_type,
                }),
            ),
            MarkAsk::Class(class) => (
                "/api/actor-classes",
                serde_json::json!({ "name": name, "class": class }),
            ),
        }
    }
}

/// Who acts on a mark: the Encounters view refetches the fight, the
/// dashboard waits for the snapshot the daemon republishes.
pub(crate) type OnMark = std::rc::Rc<dyn Fn(String, MarkAsk, &mut App)>;

/// A meter row that can be marked, with what the menu needs to know about
/// it. You, your pets and creatures you fought cannot be.
#[derive(Clone)]
pub(crate) struct MarkTarget {
    name: String,
    role: Option<String>,
    owner: Option<String>,
    marked: bool,
    class: Option<String>,
    merc_type: Option<String>,
    /// The fight's players, as owners to offer.
    owners: Vec<String>,
}

impl MarkTarget {
    pub(crate) fn of(r: &MeterRow, meter: &[MeterRow]) -> Option<Self> {
        if r.is_you || r.is_pet || r.is_enemy {
            return None;
        }
        Some(Self {
            name: r.name.clone(),
            role: r.role.clone(),
            owner: r.pet_owner.clone(),
            marked: r.role_marked,
            class: r.class.clone(),
            merc_type: r.merc_type.clone(),
            owners: meter
                .iter()
                .filter(|o| o.name != r.name && !o.is_enemy && o.pet_kind.is_none() && !is_merc(o))
                .map(|o| o.name.clone())
                .collect(),
        })
    }

    /// The menu, the same from the "⋯" button and from a right click.
    pub(crate) fn menu(
        &self,
        mut menu: gpui_component::menu::PopupMenu,
        on: &OnMark,
        window: &mut Window,
        cx: &mut Context<gpui_component::menu::PopupMenu>,
    ) -> gpui_component::menu::PopupMenu {
        use gpui_component::menu::PopupMenuItem;
        let item =
            |menu: gpui_component::menu::PopupMenu, label: String, checked: bool, ask: MarkAsk| {
                let (on, name) = (on.clone(), self.name.clone());
                menu.item(
                    PopupMenuItem::new(label)
                        .checked(checked)
                        .on_click(move |_, _, cx| on(name.clone(), ask.clone(), cx)),
                )
            };
        let is = |k: &str, o: Option<&str>| {
            self.marked && self.role.as_deref() == Some(k) && self.owner.as_deref() == o
        };
        // Choosing whose mercenary it is keeps the job already given.
        let merc = |o: Option<String>| MarkAsk::Role(Some("mercenary"), o, self.merc_type.clone());
        menu = menu.label(self.name.clone());
        menu = item(
            menu,
            "Player".into(),
            is("player", None),
            MarkAsk::Role(Some("player"), None, None),
        );
        for o in &self.owners {
            menu = item(
                menu,
                format!("{o}'s mercenary"),
                is("mercenary", Some(o)),
                merc(Some(o.clone())),
            );
        }
        menu = item(
            menu,
            "A mercenary, owner unknown".into(),
            is("mercenary", None),
            merc(None),
        );
        for o in &self.owners {
            menu = item(
                menu,
                format!("{o}'s pet"),
                is("pet", Some(o)),
                MarkAsk::Role(Some("pet"), Some(o.clone()), None),
            );
        }
        menu = menu.separator();
        {
            // The job: choosing one makes it a mercenary, keeping the owner
            // if it already was one.
            let (on, name, current) = (on.clone(), self.name.clone(), self.merc_type.clone());
            let owner = (self.marked && self.role.as_deref() == Some("mercenary"))
                .then(|| self.owner.clone())
                .flatten();
            let label = match current
                .as_deref()
                .and_then(|t| norrlog_api::MERC_TYPES.iter().find(|(v, ..)| *v == t))
            {
                Some((_, l, _)) => format!("Mercenary type: {l}"),
                None => "Mercenary type".into(),
            };
            menu = menu.submenu(label, window, cx, move |mut sub, _, _| {
                for (v, l, _) in norrlog_api::MERC_TYPES {
                    let (on, name, owner) = (on.clone(), name.clone(), owner.clone());
                    sub = sub.item(
                        PopupMenuItem::new(l)
                            .checked(current.as_deref() == Some(v))
                            .on_click(move |_, _, cx| {
                                on(
                                    name.clone(),
                                    MarkAsk::Role(
                                        Some("mercenary"),
                                        owner.clone(),
                                        Some(v.to_string()),
                                    ),
                                    cx,
                                )
                            }),
                    );
                }
                sub
            });
        }
        let (on, name, class) = (on.clone(), self.name.clone(), self.class.clone());
        menu = menu.submenu(
            match &class {
                Some(c) => format!("Class: {c}"),
                None => "Class".into(),
            },
            window,
            cx,
            move |mut sub, _, _| {
                for (c, _) in norrlog_api::CLASSES {
                    let (on, name) = (on.clone(), name.clone());
                    sub = sub.item(
                        PopupMenuItem::new(c)
                            .checked(class.as_deref() == Some(c))
                            .on_click(move |_, _, cx| {
                                on(name.clone(), MarkAsk::Class(Some(c.to_string())), cx)
                            }),
                    );
                }
                if class.is_some() {
                    let (on, name) = (on.clone(), name.clone());
                    sub = sub.separator().item(
                        PopupMenuItem::new("Not known")
                            .on_click(move |_, _, cx| on(name.clone(), MarkAsk::Class(None), cx)),
                    );
                }
                sub
            },
        );
        if self.marked {
            menu = menu.separator();
            menu = item(
                menu,
                "Take the mark back".into(),
                false,
                MarkAsk::Role(None, None, None),
            );
        }
        menu
    }
}

/// The class beside a name, "ROG", when anybody said it.
pub(crate) fn class_tag(r: &MeterRow) -> Option<AnyElement> {
    let abbrev = norrlog_api::class_abbrev(r.class.as_deref()?)?;
    Some(tag(abbrev, MUTED).into_any_element())
}

/// The "⋯" beside a name: the mark menu, for anyone who does not know to
/// right-click the row.
fn mark_menu(t: MarkTarget, on: OnMark) -> AnyElement {
    use gpui_component::menu::DropdownMenu as _;
    let button = Button::new(SharedString::from(format!("mark-{}", t.name)))
        .label("⋯")
        .ghost()
        .xsmall()
        .tooltip(if t.marked {
            "Marked by you. Change what this is, or take the mark back. Right-click the row does the same"
        } else {
            "Say what this is: a player, or whose mercenary or pet, and its class. Right-click the row does the same"
        })
        .dropdown_menu(move |menu, window, cx| t.menu(menu, &on, window, cx));
    // The row itself opens the ability breakdown on a click; the menu's
    // click is not that.
    div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(button)
        .into_any_element()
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

/// The longest line the client accepts in chat, with room left for the
/// `/gsay ` in front of it.
const CHAT_MAX: usize = 500;

/// The fight as one line to paste into EverQuest chat: the title, how long
/// it took and the side's total, then everyone who did damage on your side,
/// most first, with their DPS and share of the side's damage.
///
/// Your side only, since nobody pastes the creature's numbers into /gsay, and
/// the shares are of that side's damage, not of both sides'. Pets are folded
/// into their owners, yours included. Rates are per second of
/// the fight. Entries that would carry the line past what chat accepts are
/// dropped whole, from the bottom, and the line says how many.
pub(crate) fn parse_line(title: &str, duration: i64, meter: &[MeterRow]) -> String {
    let ours: Vec<MeterRow> = meter
        .iter()
        // Mercenaries are not players, and their damage is not their owner's.
        .filter(|r| r.damage > 0 && (!r.is_enemy || r.is_pet) && !is_merc(r))
        .cloned()
        .collect();
    let mut rows: Vec<MeterRow> = fold_pets(ours).into_iter().map(|(r, _)| r).collect();
    // Your own pets too, which the meter keeps apart so you can see what they
    // did. In chat the custom is one line per player, marked `+Pet`.
    let mut i = 0;
    while i < rows.len() {
        let owner = rows[i]
            .pet_owner
            .clone()
            .filter(|_| rows[i].is_pet)
            .and_then(|o| rows.iter().position(|x| x.name == o && !x.is_pet));
        match owner {
            Some(o) => {
                let pet = rows.remove(i);
                let o = if o > i { o - 1 } else { o };
                rows[o].damage += pet.damage;
                if !rows[o].name.ends_with(" +Pet") {
                    rows[o].name.push_str(" +Pet");
                }
            }
            None => i += 1,
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.damage));
    let total: u64 = rows.iter().map(|r| r.damage).sum();
    let secs = duration.max(1);
    let mut line = format!(
        "{title} in {secs}s, {} damage @{} dps",
        compact(total),
        compact(total / secs as u64)
    );
    if rows.is_empty() {
        return line;
    }
    line.push_str(" ---");
    for (i, r) in rows.iter().enumerate() {
        let share = if total == 0 {
            0.
        } else {
            r.damage as f64 * 100. / total as f64
        };
        let entry = format!(
            "{} {}. {} {}@{} [{:.0}%]",
            if i == 0 { "" } else { " |" },
            i + 1,
            r.name,
            compact(r.damage),
            compact(r.damage / secs as u64),
            share
        );
        let rest = rows.len() - i;
        let more = format!(" | +{rest} more");
        if line.len() + entry.len() + if rest > 1 { more.len() } else { 0 } > CHAT_MAX {
            line.push_str(&more);
            break;
        }
        line.push_str(&entry);
    }
    line
}

/// A number short enough for chat: 9999 as written, then K and M.
/// A fight's title as a file name: "Lord Bob" to "lord-bob".
fn file_stem(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "meter".into()
    } else {
        format!("{out}-meter")
    }
}

fn compact(n: u64) -> String {
    if n < 10_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}K", n as f64 / 1e3)
    } else {
        format!("{:.2}M", n as f64 / 1e6)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Folded, MeterRow, also_cast, bold_runs, charm_pct, coin_pp, compact, death_window_line,
        dps_text, drill_counts, fold_pets, parse_line, pet_sentence, pet_tag, ranked, resist_rate,
        seconds_before,
    };
    use norrlog_api::AbilityStats;

    fn row(name: &str, damage: u64) -> MeterRow {
        serde_json::from_value(serde_json::json!({
            "name": name, "key": name.to_lowercase(), "damage": damage, "dps": damage as f64 / 10.0,
            "share": 0.1, "healing": 0, "hps": 0.0, "heal_share": 0.0, "damage_taken": 0, "taken_share": 0.0,
            "healing_received": 0, "crit_rate": 0.0, "crit_by_kind": [], "crit_by_flag": [], "heals": 0,
            "heal_crits": 0, "heal_crit_rate": 0.0, "over_healing": 0, "healing_attempted": 0,
            "over_heal_measured": 0, "accuracy": 0.0, "is_you": false, "is_enemy": true, "is_pet": false,
            "pet_kind": null, "pet_owner": null, "pet_damage": 0
        }))
        .unwrap()
    }

    #[test]
    fn a_creatures_summoned_pet_folds_into_it_and_nothing_else_does() {
        let king = row("King Tranix", 100);
        let mut pet = row("Kabanab", 40);
        pet.pet_kind = Some("summoned".into());
        pet.pet_owner = Some("King Tranix".into());
        let mut charm = row("a gnoll", 30);
        charm.pet_kind = Some("charmed".into());
        charm.pet_owner = Some("King Tranix".into());
        let mut orphan = row("a familiar", 5);
        orphan.pet_kind = Some("summoned".into());
        orphan.pet_owner = Some("Nobody Here".into());

        let out = fold_pets(vec![king, pet, charm, orphan]);
        let names: Vec<_> = out.iter().map(|(r, _)| r.name.as_str()).collect();
        assert_eq!(names, ["King Tranix", "a gnoll", "a familiar"]);
        assert_eq!(out[0].0.damage, 140);
        assert_eq!(out[0].1, Folded { pets: 1 });
        assert_eq!(pet_tag(&out[0].0, out[0].1).unwrap().0, "+1 pet");
        assert_eq!(
            pet_tag(&out[1].0, Folded::default()).unwrap().0,
            "charmed King Tranix"
        );
    }

    /// A mercenary never folds into its owner: it keeps its own row, tagged
    /// with its job and whose it is, unranked, and out of the chat line.
    #[test]
    fn a_mercenary_keeps_its_own_row() {
        let ally = |name: &str, damage| {
            let mut r = row(name, damage);
            r.is_enemy = false;
            r
        };
        let mut merc = ally("Jabekn", 60);
        merc.pet_kind = Some("mercenary".into());
        merc.pet_owner = Some("Garrow".into());
        merc.merc_type = Some("healer".into());
        let mut stray = ally("Vobartik", 10);
        stray.pet_kind = Some("mercenary".into());

        let out = ranked(&[ally("Garrow", 100), merc.clone(), stray]);
        let rows: Vec<_> = out
            .iter()
            .map(|(r, _, rank)| (r.name.as_str(), r.damage, *rank))
            .collect();
        assert_eq!(
            rows,
            [
                ("Garrow", 100, Some(1)),
                ("Jabekn", 60, None),
                ("Vobartik", 10, None)
            ]
        );
        assert_eq!(
            pet_tag(&out[1].0, out[1].1).unwrap().0,
            "healer merc · Garrow"
        );
        assert_eq!(pet_tag(&out[2].0, out[2].1).unwrap().0, "merc");
        let line = parse_line("a bat", 10, &[ally("Garrow", 100), merc]);
        assert!(
            line.contains("Garrow 100") && !line.contains("Jabekn"),
            "{line}"
        );
    }

    #[test]
    fn the_pet_line_names_the_pets_and_how_the_charm_held() {
        // Lord Nagafen in the Tharn log, as the renderer wrote it.
        assert_eq!(
            pet_sentence(1, 1, 56_735, 73_964, 244, 0.877, 1),
            "Your charmed pet contributed **17.2k** damage — your total including pets is **74.0k** (303 dps). \
             Charm held **88%** of the fight, breaking 1 time."
        );
        assert!(pet_sentence(2, 2, 0, 10, 10, 1.0, 0).starts_with("Charmed pets contributed"));
        assert!(
            pet_sentence(2, 2, 0, 10, 10, 1.0, 0)
                .ends_with("Charm held **100%** of the fight without breaking.")
        );
        assert!(pet_sentence(2, 2, 0, 10, 10, 0.5, 5).ends_with("breaking 5 times."));
        let summoned = pet_sentence(1, 0, 0, 10, 10, 0.0, 0);
        assert!(summoned.starts_with("Your pet contributed") && !summoned.contains("Charm"));
        assert!(pet_sentence(2, 1, 0, 10, 10, 0.5, 0).starts_with("Your pets contributed"));
    }

    #[test]
    // A list of one range is the answer here, not a range of numbers.
    #[allow(clippy::single_range_in_vec_init)]
    fn bold_runs_drop_their_markers_and_keep_their_place() {
        assert_eq!(
            bold_runs("From **Critical** 39× · **Slay** 2×"),
            ("From Critical 39× · Slay 2×".into(), vec![5..13, 22..26])
        );
        assert_eq!(bold_runs("no marks"), ("no marks".into(), vec![]));
        assert_eq!(bold_runs("odd ** one"), ("odd ** one".into(), vec![]));
        assert_eq!(bold_runs("**×**"), ("×".into(), vec![0..2]));
    }

    #[test]
    fn a_broken_charm_never_reads_as_held_all_fight() {
        assert_eq!(charm_pct(0.996, 1), ">99%");
        assert_eq!(charm_pct(0.996, 0), "100%");
        assert_eq!(charm_pct(1.4, 0), "100%");
        assert_eq!(charm_pct(0.5, 2), "50%");
    }

    #[test]
    fn numbers_read_as_the_renderer_writes_them() {
        assert_eq!(dps_text(Some(8.44)), "8.4");
        assert_eq!(dps_text(Some(412.4)), "412");
        assert_eq!(dps_text(None), "—");
        assert_eq!(resist_rate(3, 1), "75%");
        assert_eq!(resist_rate(0, 0), "—");
        assert_eq!(coin_pp(5353), "5.35 pp");
        let a = AbilityStats {
            total: 300,
            hits: 3,
            crits: 1,
            casts: 1,
            ..Default::default()
        };
        assert_eq!(drill_counts(&a), "1 cast · 3 hits · 33% crit");
        let swing = AbilityStats {
            total: 10,
            hits: 1,
            ..Default::default()
        };
        assert_eq!(drill_counts(&swing), "1 hit · 0% crit");
    }

    #[test]
    fn a_parse_is_your_side_most_first_with_shares_of_that_side() {
        let mut you = row("Tharn", 1317);
        you.is_enemy = false;
        you.is_you = true;
        let mut friend = row("Orrin", 400);
        friend.is_enemy = false;
        let mut pet = row("Kabanab", 100);
        pet.is_enemy = false;
        pet.pet_kind = Some("summoned".into());
        pet.pet_owner = Some("Orrin".into());
        let boss = row("Asaka L`Rei", 382);
        let mut mine = row("Kenekab", 183);
        mine.is_enemy = false;
        mine.is_pet = true;
        mine.pet_kind = Some("pet".into());
        mine.pet_owner = Some("Tharn".into());
        let line = parse_line("Asaka L`Rei", 32, &[boss, mine, friend, you, pet]);
        assert_eq!(
            line,
            "Asaka L`Rei in 32s, 2000 damage @62 dps --- 1. Tharn +Pet 1500@46 [75%] | 2. Orrin 500@15 [25%]"
        );
    }

    #[test]
    fn a_parse_too_long_for_chat_drops_whole_entries_and_says_so() {
        let rows: Vec<MeterRow> = (0..60)
            .map(|i| {
                let mut r = row(&format!("Player{i:02}"), 100_000 - i as u64);
                r.is_enemy = false;
                r
            })
            .collect();
        let line = parse_line("a dragon", 100, &rows);
        assert!(line.len() <= 500, "{} chars", line.len());
        assert!(line.contains("1. Player00 100.0K@1000 [2%]"), "{line}");
        assert!(line.ends_with(" more"), "{line}");
        assert_eq!(compact(12_345), "12.3K");
        assert_eq!(compact(2_500_000), "2.50M");
    }

    #[test]
    fn a_hit_before_a_death_is_counted_back_from_it() {
        assert_eq!(seconds_before(100, 97), "-3s");
        assert_eq!(seconds_before(100, 100), "0s");
        // A hit stamped a second after the death line is the same moment.
        assert_eq!(seconds_before(100, 101), "0s");
    }

    #[test]
    fn a_death_with_more_hits_than_kept_says_how_much_is_shown() {
        let hit = |amount| norrlog_api::IncomingHit {
            at: 99,
            source: "a fire giant".into(),
            ability: "punches".into(),
            amount,
        };
        let mut d = norrlog_api::DeathRecord {
            timestamp: 100,
            victim: "Tharn".into(),
            killer: Some("a fire giant".into()),
            final_blows: vec![hit(300), hit(450)],
            damage_in_window: 750,
        };
        assert_eq!(
            death_window_line(&d),
            "750 damage taken in the last 15s, 2 hits"
        );
        d.damage_in_window = 1_000;
        assert_eq!(
            death_window_line(&d),
            "1,000 damage taken in the last 15s; the last 2 hits, 750 of it, are below"
        );
    }

    #[test]
    fn casts_that_did_no_damage_are_listed_most_first() {
        let mut st = norrlog_api::ActorStats::default();
        assert_eq!(also_cast(&st), None);
        let cast = |casts, total| AbilityStats {
            casts,
            total,
            ..Default::default()
        };
        st.by_ability.insert("Complete Heal".into(), cast(2, 0));
        st.by_ability.insert("Aegolism".into(), cast(1, 0));
        st.by_ability.insert("Smite".into(), cast(3, 900));
        st.by_ability.insert(String::new(), cast(1, 0));
        assert_eq!(
            also_cast(&st).as_deref(),
            Some("Also cast: Complete Heal ×2, unnamed spell ×1, Aegolism ×1")
        );
    }
}
