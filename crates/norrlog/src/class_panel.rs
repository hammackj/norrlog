//! The class module, drawn: the buffs the class keeps up, the abilities it
//! times, and the class's own panel. One function over the snapshot's
//! `class_panel`, used by the Dashboard.
//!
//! Every time is as of the snapshot; `elapsed` (seconds since it arrived)
//! counts them down between snapshots, so a cooldown glides rather than
//! jumping once a second.

use crate::format::{dur, num};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use norrlog_api::{ClassPanel, CooldownRow};

/// Below this many seconds a running buff is drawn as about to drop.
const LOW: f64 = 10.;

pub fn render(p: &ClassPanel, elapsed: f64) -> Div {
    let left = |r: Option<i64>| r.map(|r| (r as f64 - elapsed).max(0.));
    let mut body = v_flex().gap_3();

    // The buffs to keep up, and the one-at-a-time slots.
    let mut chips = h_flex().flex_wrap().gap_2();
    for b in &p.buffs {
        chips = chips.child(match (&b.buff, left(b.remaining)) {
            (Some(_), Some(l)) if l > 0. => {
                chip(&b.name, &dur(l), if l <= LOW { WARN } else { OK })
            }
            // Up, with no countdown: a song pulsing, or the duration unknown.
            (Some(_), _) => chip(&b.name, "up", OK),
            (None, _) if b.warn => chip(&b.name, "missing", ERR),
            (None, _) => chip(&b.name, "not up", MUTED),
        });
    }
    for s in &p.slots {
        chips = chips.child(match (&s.running, left(s.remaining)) {
            (Some(name), Some(l)) => chip(&s.label, &format!("{name} {}", dur(l)), OK),
            (Some(name), None) => chip(&s.label, name, OK),
            (None, _) => chip(&s.label, &s.empty, MUTED),
        });
    }
    if !p.buffs.is_empty() || !p.slots.is_empty() {
        body = body.child(chips);
    }
    let notes: Vec<_> = p
        .buffs
        .iter()
        .filter_map(|b| b.note.as_ref().map(|n| (&b.name, n)))
        .collect();
    if !notes.is_empty() {
        body = body.child(
            v_flex()
                .gap_1()
                .children(notes.into_iter().map(|(name, n)| {
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .child(div().text_color(hex(WARN)).child(name.clone()))
                        .child(div().text_color(hex(MUTED)).child(n.clone()))
                })),
        );
    }

    // What other classes put on you: on you now, or when it comes next.
    if !p.external.is_empty() {
        let chips = p.external.iter().map(|x| {
            let by = x
                .caster
                .as_ref()
                .map(|c| format!(" · {c}"))
                .unwrap_or_default();
            let c = match (x.up, left(x.remaining), left(x.next_in)) {
                (true, Some(l), _) if l > 0. => chip(
                    &x.label,
                    &format!("{}{by}", dur(l)),
                    if l <= LOW { WARN } else { OK },
                ),
                (true, _, _) => chip(&x.label, &format!("up{by}"), OK),
                (false, _, Some(n)) if n > 0. => {
                    chip(&x.label, &format!("next in {}{by}", dur(n)), ACCENT)
                }
                (false, _, Some(_)) => chip(&x.label, &format!("due{by}"), WARN),
                (false, _, None) => chip(&x.label, "not seen lately", MUTED),
            };
            c.id(SharedString::from(format!("ext-{}", x.name)))
                .tooltip({
                    let name = x.name.clone();
                    move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                    }
                })
                .into_any_element()
        });
        body = body.child(
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(hex(MUTED)).child("FROM OTHERS"))
                .child(h_flex().flex_wrap().gap_2().children(chips)),
        );
    }

    // The timers, by group, in the module's order.
    let mut groups: Vec<(&str, Vec<&CooldownRow>)> = Vec::new();
    for c in &p.cooldowns {
        match groups.iter_mut().find(|(g, _)| *g == c.group) {
            Some((_, v)) => v.push(c),
            None => groups.push((&c.group, vec![c])),
        }
    }
    for (group, rows) in groups {
        body = body.child(
            v_flex()
                .gap_1()
                .when(!group.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(hex(MUTED))
                            .child(group.to_uppercase()),
                    )
                })
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .children(rows.into_iter().map(|c| cooldown(c, elapsed))),
                ),
        );
    }

    match p.panel.as_deref() {
        Some("melody") => body = body.child(melody(p, elapsed)),
        Some("backstab") => {
            if let Some(b) = &p.backstab {
                let crit = if b.hits > 0 {
                    format!(" · {:.0}% crit", b.crits as f64 / b.hits as f64 * 100.)
                } else {
                    String::new()
                };
                // "3 assassinates, 4.10M": the backstabs that were.
                let finish: Vec<String> = b
                    .finishers
                    .iter()
                    .map(|(f, n, d)| {
                        format!(
                            "{n} {}{}, {}",
                            f.to_lowercase(),
                            if *n == 1 { "" } else { "s" },
                            num(Some(*d as f64))
                        )
                    })
                    .collect();
                body = body.child(
                    h_flex()
                        .gap_2()
                        .child(div().text_color(hex(TEXT)).child("Backstab"))
                        .child(
                            div()
                                .text_color(hex(ACCENT))
                                .child(format!("{:.0}%", b.share * 100.)),
                        )
                        .child(div().text_color(hex(MUTED)).child(format!(
                            "of your damage {} · {} in {} hit{}{crit}",
                            if b.live { "this fight" } else { "last fight" },
                            num(Some(b.damage as f64)),
                            b.hits,
                            if b.hits == 1 { "" } else { "s" },
                        )))
                        .when(!finish.is_empty(), |d| {
                            d.child(div().text_color(hex(OK)).child(finish.join(" · ")))
                        }),
                );
            }
        }
        Some("on_targets") => {
            let rows = p.on_targets.iter().filter(|o| !o.worn_off);
            let mut list = v_flex().gap_1();
            let mut any = false;
            for o in rows {
                any = true;
                let l = left(o.remaining);
                list = list.child(
                    h_flex()
                        .gap_2()
                        .child(div().text_color(hex(TEXT)).child(o.target.clone()))
                        .child(div().flex_1().text_color(hex(ENEMY)).child(o.spell.clone()))
                        .child(match l {
                            Some(l) if l > 0. => div()
                                .text_color(hex(if l <= LOW { WARN } else { TEXT }))
                                .child(dur(l)),
                            _ => div().text_color(hex(MUTED)).child("ticking"),
                        }),
                );
            }
            body = body.child(if any {
                list
            } else {
                div()
                    .text_color(hex(MUTED))
                    .child("No slow, malo or dot of yours on anything.")
            });
        }
        _ => {}
    }
    body
}

/// A buff or slot: its name, and how it stands.
fn chip(name: &str, state: &str, colour: u32) -> Div {
    h_flex()
        .gap_2()
        .px_2()
        .py(px(3.))
        .rounded(px(5.))
        .border_1()
        .border_color(wash(colour, 0.45))
        .bg(wash(colour, 0.10))
        .child(div().text_color(hex(TEXT)).child(name.to_string()))
        .child(div().text_color(hex(colour)).child(state.to_string()))
}

/// One ability: ready, or how long until it is, with a bar of the recast.
fn cooldown(c: &CooldownRow, elapsed: f64) -> Div {
    let s = &c.state;
    let left = s.ready_in.map(|r| (r as f64 - elapsed).max(0.));
    let (text, colour, share) = match (left, s.recast) {
        (Some(l), _) if l <= 0. => ("ready".to_string(), OK, 1.),
        (Some(l), Some(r)) if r > 0 => (dur(l), TEXT, 1. - (l / r as f64).clamp(0., 1.)),
        (Some(l), _) => (dur(l), TEXT, 0.),
        // Never used, nor pressed early, in this log.
        (None, _) if s.used_ago.is_none() => ("not seen".to_string(), MUTED, 0.),
        (None, _) => ("timer unknown".to_string(), MUTED, 0.),
    };
    div()
        .relative()
        .w(px(236.))
        .rounded(px(5.))
        .bg(hex(PANEL_2))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(relative(share as f32))
                .bg(wash(colour, if colour == OK { 0.22 } else { 0.14 })),
        )
        .child(
            h_flex()
                .relative()
                .px_2()
                .py(px(3.))
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(hex(if colour == MUTED { MUTED } else { TEXT }))
                        .child(s.name.clone()),
                )
                // The game's reuse timer: everything showing the same one
                // comes back together.
                .when_some(s.timer, |d, t| {
                    d.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(hex(MUTED))
                            .child(format!("T{t}")),
                    )
                })
                .child(div().flex_none().text_color(hex(colour)).child(text)),
        )
}

/// The bard's songs, the longest since sung first: the next one due.
fn melody(p: &ClassPanel, elapsed: f64) -> Div {
    if p.melody.is_empty() {
        return div()
            .text_color(hex(MUTED))
            .child("No songs sung in the last minute.");
    }
    let mut songs: Vec<_> = p.melody.iter().collect();
    songs.sort_by_key(|s| std::cmp::Reverse(s.sung_ago));
    let cycle = songs.first().map(|s| s.sung_ago).unwrap_or(0).max(1) as f64 + elapsed;
    v_flex()
        .gap_1()
        .child(div().text_xs().text_color(hex(MUTED)).child("MELODY"))
        .children(songs.into_iter().map(|s| {
            let ago = s.sung_ago as f64 + elapsed;
            let left = s.left.map(|l| (l as f64 - elapsed).max(0.));
            let colour = match left {
                Some(l) if l <= 0. => WARN,
                _ => ACCENT,
            };
            div()
                .relative()
                .rounded(px(4.))
                .bg(hex(PANEL_2))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .w(relative((ago / cycle).clamp(0., 1.) as f32))
                        .bg(wash(colour, 0.16)),
                )
                .child(
                    h_flex()
                        .relative()
                        .px_2()
                        .py(px(3.))
                        .gap_2()
                        .child(div().flex_1().text_color(hex(TEXT)).child(s.name.clone()))
                        .child(
                            div()
                                .text_color(hex(MUTED))
                                .child(format!("sung {} ago", dur(ago))),
                        ),
                )
        }))
}
