//! The cards of a fight's detail: outgoing and incoming damage, crits,
//! ledgers, heals, mobs, resists, deaths, loot and per-ability rows.

use super::*;

/// `outgoingPaneHtml`: your damage grouped by mechanism, or the flat list
/// for a fight parsed before abilities carried a kind.
pub(super) fn outgoing_pane(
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
pub(super) fn incoming_pane(you: Option<&ActorStats>) -> Div {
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
pub(super) fn crit_breakdown(meter: &[MeterRow], duration: i64) -> Div {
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
pub(super) fn ledger(rows: &[(String, u64)], title: &str, note: &'static str) -> Option<Div> {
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
pub(super) fn heal_spells(you: &ActorStats) -> Option<Div> {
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

pub(super) fn mobs_card(mobs: &[norrlog_api::MobBreakdown]) -> Div {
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

pub(super) fn resists_card(resists: &[norrlog_api::ResistTally]) -> Div {
    card("Resisted").child(resists_table(resists))
}

/// The most resistant targets to name under a spell; a session's worth of
/// them would otherwise run on for lines.
pub(super) const RESIST_TARGETS_SHOWN: usize = 5;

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

pub(super) fn deaths_card(deaths: &[norrlog_api::DeathRecord]) -> Div {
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
pub(super) fn seconds_before(death: i64, hit: i64) -> String {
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
pub(super) fn death_window_line(x: &norrlog_api::DeathRecord) -> String {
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
pub(super) fn loot_card(
    e: &norrlog_api::Encounter,
    items: &Entity<crate::item_tip::ItemCards>,
) -> Div {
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
pub(super) fn ability_rows(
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
pub(super) fn also_cast(st: &ActorStats) -> Option<String> {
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
pub(super) fn drill_counts(a: &AbilityStats) -> String {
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
