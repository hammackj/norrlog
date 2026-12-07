//! The overlay's panels: the meter, XP, timers, class, charm, Sky and the
//! rest, and the rows and frames they are built from.

use super::*;

impl OverlayView {
    /// The encounter the meter shows: the session or zone total under a
    /// scope, else the fight in progress, or the last one with `idle=1`
    /// (`render` in the page).
    pub(super) fn encounter<'a>(&'a self, snap: &'a Value) -> Option<&'a Value> {
        if self.opts.scope.is_some() {
            let s = self.session.as_ref()?;
            return (s.get("fights").and_then(Value::as_u64).unwrap_or(0) > 0)
                .then(|| s.get("summary"))
                .flatten();
        }
        snap.get("current").filter(|c| !c.is_null()).or_else(|| {
            self.opts
                .keep_idle
                .then(|| snap.get("recent").and_then(|r| r.get(0)))
                .flatten()
        })
    }

    /// `render`'s meter half and `renderRows`, `renderSub`.
    pub(super) fn meter(&self, snap: &Value) -> Div {
        let scoped = self.opts.scope.is_some();
        let Some(enc) = self.encounter(snap) else {
            let title = if scoped {
                "Nothing fought yet"
            } else {
                "Waiting for combat"
            };
            return panel(title.into(), None, true, vec![empty("No active encounter")]);
        };
        // A session total is never idle: it is not waiting on anything.
        let idle = !scoped && snap.get("current").is_none_or(Value::is_null);
        let meta = if scoped {
            // Combat time, said as such, so it does not read as time played.
            let fights = self
                .session
                .as_ref()
                .and_then(|s| s.get("fights"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            format!(
                "**{}** dps · {} fighting · {fights} fights",
                num(Some(f(enc, "your_dps"))),
                dur(f(enc, "duration"))
            )
        } else {
            format!(
                "**{}** dps · {}",
                num(Some(f(enc, "your_dps"))),
                dur(f(enc, "duration"))
            )
        };
        let mut rows: Vec<Value> = fold_pets(
            enc.get("meter")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
        rank(&mut rows);
        if self.opts.self_only {
            rows.retain(|r| flag(r, "is_you"));
        }
        if !self.opts.show_enemies {
            rows.retain(|r| !flag(r, "is_enemy") || flag(r, "is_pet"));
        }
        rows.truncate(self.opts.rows);
        let end = f(enc, "end");
        let mut out: Vec<AnyElement> = if rows.is_empty() {
            vec![empty("No damage yet")]
        } else {
            rows.iter()
                .map(|r| {
                    let side = Side::of(r);
                    let quiet = r
                        .get("last_action")
                        .and_then(Value::as_f64)
                        .map_or(0., |la| (end - la).max(0.));
                    let fade = if quiet <= STALE_AFTER {
                        1.
                    } else {
                        (1. - (quiet - STALE_AFTER) / STALE_FADE).max(STALE_FLOOR)
                    };
                    let mut nums = Vec::new();
                    if self.opts.show_crit {
                        nums.push((format!("{:.0}%", f(r, "crit_rate") * 100.), DIM));
                    }
                    nums.push((num(Some(f(r, "damage"))), TEXT));
                    nums.push((num(Some(f(r, "dps"))), DIM));
                    bar_row(
                        name_with_tag(r, side),
                        nums,
                        f(r, "share"),
                        side.bar(),
                        fade,
                    )
                    .into_any_element()
                })
                .collect()
        };
        out.push(sub_chips(snap, enc).into_any_element());
        let title = s(enc, "title");
        panel(
            if title.is_empty() {
                "Encounter".into()
            } else {
                title.to_string()
            },
            Some(meta),
            idle,
            out,
        )
    }

    /// `renderMetric`: healing and damage taken.
    pub(super) fn metric(
        &self,
        snap: &Value,
        title: &str,
        value: &str,
        rate: Option<&str>,
        share: &str,
        empty_text: &str,
    ) -> Div {
        let Some(enc) = self.encounter(snap) else {
            return panel(title.into(), None, false, vec![empty("—")]);
        };
        let mut rows: Vec<&Value> = enc
            .get("meter")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter(|r| f(r, value) > 0.).collect())
            .unwrap_or_default();
        rows.sort_by(|a, b| f(b, value).total_cmp(&f(a, value)));
        rows.truncate(self.opts.rows);
        if rows.is_empty() {
            return panel(title.into(), None, false, vec![empty(empty_text)]);
        }
        let out = rows
            .iter()
            .map(|r| {
                let side = Side::of(r);
                let mut nums = vec![(num(Some(f(r, value))), TEXT)];
                if let Some(k) = rate {
                    nums.push((num(Some(f(r, k))), DIM));
                }
                bar_row(
                    div()
                        .text_color(gpui::rgb(side.name()))
                        .child(s(r, "name").to_string()),
                    nums,
                    f(r, share),
                    side.bar(),
                    1.,
                )
                .into_any_element()
            })
            .collect();
        panel(title.into(), None, false, out)
    }

    /// `renderXp`, with `potionRow`.
    pub(super) fn xp(&self, snap: &Value) -> Option<Div> {
        let Some(x) = snap.get("exp").filter(|x| !x.is_null()) else {
            return Some(panel("Experience".into(), None, false, vec![]));
        };
        let lvl = snap.get("level").and_then(Value::as_i64).unwrap_or(0);
        let levelling = s(snap, "levelling");
        let title = if levelling.is_empty() {
            format!("Level {lvl}")
        } else {
            format!("Level {lvl} ({levelling})")
        };
        let cap = snap.get("level_cap").and_then(Value::as_i64).unwrap_or(50);
        let capped = lvl >= cap;
        let rate = f(x, "rate_per_hour");
        let mut bits = Vec::new();
        if !capped && rate > 0. {
            bits.push(format!("**{rate:.1}** %/hr"));
        }
        if f(x, "aa_per_hour") > 0. {
            bits.push(format!("**{:.1}** AA/hr", f(x, "aa_per_hour")));
        }
        if !capped && rate > 0. {
            bits.push(format!("**{}**/level", long_dur(100. / rate * 3600., true)));
        }
        let mut rows = Vec::new();
        if !capped {
            let pct = f(x, "percent").clamp(0., 100.);
            let eta = x
                .get("seconds_to_next_level")
                .and_then(Value::as_f64)
                .map_or("—".to_string(), |s| long_dur(s, false));
            // Kills still to go reads better mid-pull than kills made; until
            // the level has a kill to go by, the count is all there is.
            let kills = match x.get("kills_to_next_level").and_then(Value::as_u64) {
                Some(1) => "1 kill left".to_string(),
                Some(n) => format!("{n} kills left"),
                None => {
                    let n = x.get("kills").and_then(Value::as_u64).unwrap_or(0);
                    format!("{n} kills")
                }
            };
            rows.push(
                bar_row(
                    div()
                        .text_color(gpui::rgb(YOU))
                        .child(format!("{pct:.1}% → {}", lvl + 1)),
                    vec![(kills, TEXT), (eta, DIM)],
                    pct / 100.,
                    Side::You.bar(),
                    1.,
                )
                .into_any_element(),
            );
        }
        rows.push(
            bar_row(
                div().child("AA"),
                vec![(
                    format!(
                        "{} unspent",
                        x.get("aa_unspent").and_then(Value::as_u64).unwrap_or(0)
                    ),
                    DIM,
                )],
                0.,
                Side::Plain.bar(),
                1.,
            )
            .into_any_element(),
        );
        if flag(x, "aa_potion_active") {
            let c = x
                .get("aa_potion_charges")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            // Amber on the last charge, as a cue to drink another.
            let bar = if c <= 1 {
                rgba_of(ACCENT, 0.4)
            } else {
                Side::Pet.bar()
            };
            rows.push(
                bar_row(
                    div().child("XP potion"),
                    vec![(format!("{c} left"), DIM)],
                    c.min(5) as f64 / 5.,
                    bar,
                    1.,
                )
                .into_any_element(),
            );
        }
        Some(panel(
            title,
            (!bits.is_empty()).then(|| bits.join(" · ")),
            false,
            rows,
        ))
    }

    /// `renderMotes`.
    pub(super) fn motes(&self, snap: &Value) -> Div {
        let rows: Vec<(String, f64)> = snap
            .get("session_motes")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), p.get(1)?.as_f64()?)))
                    .collect()
            })
            .unwrap_or_default();
        let total = f(snap, "session_motes_total");
        let hours = f(snap, "session_seconds") / 3600.;
        let meta = (total > 0.).then(|| {
            // A rate only once the sitting is long enough to mean one.
            if hours >= 0.25 {
                format!("{total} this session · {:.1}/hr", total / hours)
            } else {
                format!("{total} this session")
            }
        });
        if rows.is_empty() {
            return panel("Motes".into(), meta, false, vec![empty("None yet")]);
        }
        let max = rows.iter().map(|r| r.1).fold(1., f64::max);
        let out = rows
            .iter()
            .map(|(name, n)| {
                let short = name
                    .strip_prefix("Mote of ")
                    .or_else(|| name.strip_prefix("mote of "))
                    .unwrap_or(name);
                bar_row(
                    div().child(short.to_string()),
                    vec![(format!("{n}"), TEXT)],
                    n / max,
                    Side::Plain.bar(),
                    1.,
                )
                .into_any_element()
            })
            .collect();
        panel("Motes".into(), meta, false, out)
    }

    /// `renderAuras`.
    pub(super) fn auras(&self, snap: &Value) -> Div {
        let auras = snap
            .get("auras")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if auras.is_empty() {
            return panel("Auras".into(), None, false, vec![empty("No auras")]);
        }
        let out = auras
            .iter()
            .take(5)
            .map(|a| {
                bar_row(
                    div()
                        .text_color(gpui::rgb(PET))
                        .child(s(a, "name").to_string()),
                    vec![("up".into(), DIM)],
                    1.,
                    Side::Pet.bar(),
                    1.,
                )
                .into_any_element()
            })
            .collect();
        panel(
            "Auras".into(),
            Some(format!("{}/5", auras.len())),
            false,
            out,
        )
    }

    /// `renderDebuffs`.
    /// The class module, cut to what wants a glance mid-fight: a kept-up
    /// buff that is missing or about to drop, what is running in a slot, the
    /// ability timers the log has seen, and the bard's next song due.
    pub(super) fn class_panel(&self, snap: &Value) -> Option<Div> {
        let p: norrlog_api::ClassPanel =
            serde_json::from_value(snap.get("class_panel")?.clone()).ok()?;
        let el = self.elapsed();
        let left = |r: Option<i64>| r.map(|r| (r as f64 - el).max(0.));
        let mut rows: Vec<AnyElement> = Vec::new();
        let name = |t: &str, c: u32| div().text_color(gpui::rgb(c)).child(t.to_string());
        for b in &p.buffs {
            match (&b.buff, left(b.remaining)) {
                (None, _) if b.warn => rows.push(
                    bar_row(
                        name(&b.name, ENEMY),
                        vec![("missing".into(), ENEMY)],
                        1.,
                        rgba_of(ENEMY, 0.35),
                        1.,
                    )
                    .into_any_element(),
                ),
                (Some(_), Some(l)) if l > 0. && l <= 10. => rows.push(
                    bar_row(
                        name(&b.name, TEXT),
                        vec![(dur(l), ENEMY)],
                        l / 10.,
                        rgba_of(ACCENT, 0.35),
                        1.,
                    )
                    .into_any_element(),
                ),
                _ => {}
            }
        }
        for s in &p.slots {
            if let Some(run) = &s.running {
                let t = left(s.remaining).map(dur).unwrap_or_default();
                rows.push(
                    bar_row(
                        name(run, ACCENT),
                        vec![(t, TEXT)],
                        1.,
                        rgba_of(ACCENT, 0.2),
                        1.,
                    )
                    .into_any_element(),
                );
            }
        }
        let mut ready = 0;
        for c in &p.cooldowns {
            let s = &c.state;
            let Some(l) = left(s.ready_in) else { continue };
            let (t, colour, share, bar) = if l <= 0. {
                ready += 1;
                ("ready".to_string(), HEAL, 1., rgba_of(HEAL, 0.3))
            } else {
                let share = s
                    .recast
                    .filter(|&r| r > 0)
                    .map_or(0., |r| 1. - l / r as f64);
                (dur(l), TEXT, share, rgba_of(WASH, 0.12))
            };
            rows.push(
                bar_row(name(&s.name, TEXT), vec![(t, colour)], share, bar, 1.).into_any_element(),
            );
        }
        if let Some(next) = p.melody.iter().max_by_key(|s| s.sung_ago) {
            rows.push(
                bar_row(
                    name(&format!("Next: {}", next.name), ACCENT),
                    vec![(format!("{} ago", dur(next.sung_ago as f64 + el)), DIM)],
                    0.,
                    rgba_of(WASH, 0.),
                    1.,
                )
                .into_any_element(),
            );
        }
        if rows.is_empty() {
            rows.push(empty("Nothing used yet"));
        }
        let meta = (ready > 0).then(|| format!("**{ready}** ready"));
        Some(panel(p.class.clone(), meta, false, rows))
    }

    pub(super) fn debuffs(&self, snap: &Value) -> Div {
        let list = self.timed(snap, "debuffs");
        if list.is_empty() {
            return panel("Debuffs".into(), None, false, vec![empty("None")]);
        }
        let out = list
            .into_iter()
            .map(|(b, left, share)| {
                timer_row(&b, left, share, rgba_of(ENEMY, 0.4), TEXT).into_any_element()
            })
            .collect();
        panel("Debuffs".into(), None, false, out)
    }

    /// `renderOthers`: your spells on others, the soonest to end first.
    /// Floating combat text: what came at you rises on the left, what you
    /// sent out on the right, each fading as it goes; a crit is larger and
    /// bold. Redrawn every frame while anything is in flight.
    pub(super) fn combat_text(&self) -> Div {
        let lane = |outgoing: bool| {
            let mut d = div()
                .relative()
                .flex_1()
                .h(u(FLOAT_HEIGHT))
                .overflow_hidden();
            for fl in &self.floats {
                let out = matches!(fl.kind.as_str(), "hit" | "heal_out");
                if out != outgoing {
                    continue;
                }
                let t = (fl.born.elapsed().as_secs_f32() / FLOAT_FOR.as_secs_f32()).min(1.);
                let colour = match fl.kind.as_str() {
                    "hurt" => ENEMY,
                    "heal" | "heal_out" => HEAL,
                    _ if fl.crit => ACCENT,
                    _ => TEXT,
                };
                // Three columns by sequence, so a burst does not stack on
                // one spot.
                let across = (fl.seq % 3) as f32 * 26.;
                let size = if fl.crit { 19. } else { 14. };
                let sign = if fl.kind.starts_with("heal") { "+" } else { "" };
                let mut n = div()
                    .absolute()
                    .bottom(u(t * (FLOAT_HEIGHT - size - 4.)))
                    .text_size(u(size))
                    .text_color(rgba_of(colour, 1. - t * t))
                    .whitespace_nowrap()
                    .child(format!("{sign}{}", num(Some(fl.amount))));
                n = if outgoing {
                    n.right(u(across))
                } else {
                    n.left(u(across))
                };
                if fl.crit {
                    n = n.font_weight(FontWeight::BOLD);
                }
                d = d.child(n);
            }
            d
        };
        panel(
            "Combat text".into(),
            Some("taken · dealt".into()),
            self.floats.is_empty(),
            vec![
                div()
                    .flex()
                    .gap(u(8.))
                    .child(lane(false))
                    .child(lane(true))
                    .into_any_element(),
            ],
        )
    }

    pub(super) fn others(&self, snap: &Value) -> Div {
        let rows: Vec<AnyElement> = snap
            .get("on_others")
            .and_then(Value::as_array)
            .map(|a| a.as_slice())
            .unwrap_or_default()
            .iter()
            .take(self.opts.buffs)
            .map(|o| {
                let key = format!("others:{}:{}", s(o, "target"), s(o, "spell"));
                let left = o
                    .get("remaining")
                    .and_then(Value::as_f64)
                    .map(|r| self.ends.left(&key, r, self.at));
                let worn = flag(o, "worn_off");
                let ticking = !worn && (flag(o, "overrun") || left.is_none_or(|l| l <= 0.));
                let total = o.get("total").and_then(Value::as_f64).unwrap_or(1.).max(1.);
                let share = if worn {
                    0.
                } else if ticking {
                    1.
                } else {
                    (left.unwrap_or(0.) / total).clamp(0., 1.)
                };
                let cat = s(o, "category");
                let (colour, bar) = match cat {
                    "heal" => (HEAL, rgba_of(HEAL, if ticking { 0.14 } else { 0.32 })),
                    "detrimental" | "damage" => {
                        (TEXT, rgba_of(ENEMY, if ticking { 0.14 } else { 0.34 }))
                    }
                    _ => (ACCENT, rgba_of(ACCENT, if ticking { 0.12 } else { 0.3 })),
                };
                let target = s(o, "target").to_string();
                let text = format!("{target}  {}", s(o, "spell"));
                let name = div().text_color(gpui::rgb(colour)).child(
                    StyledText::new(text.clone()).with_highlights(vec![(
                        target.len()..text.len(),
                        HighlightStyle {
                            color: Some(gpui::rgb(DIM).into()),
                            ..Default::default()
                        },
                    )]),
                );
                let time = match left {
                    _ if worn => ("worn off".to_string(), ENEMY),
                    _ if ticking => ("ticking".to_string(), DIM),
                    Some(l) if l <= 6. => (dur(l), ENEMY),
                    Some(l) => (dur(l), TEXT),
                    None => ("ticking".to_string(), DIM),
                };
                bar_row(name, vec![time], share, bar, 1.).into_any_element()
            })
            .collect();
        if rows.is_empty() {
            return panel("On others".into(), None, false, vec![empty("None")]);
        }
        panel("On others".into(), None, false, rows)
    }

    /// `renderBuffs`: timed first, permanents last; amber at 30 s, red at 10.
    pub(super) fn buffs(&self, snap: &Value) -> Div {
        let mut list = self.timed(snap, "buffs");
        list.sort_by_key(|(b, _, _)| flag(b, "permanent"));
        if list.is_empty() {
            return panel("Buffs".into(), None, false, vec![empty("No tracked buffs")]);
        }
        let out = list
            .into_iter()
            .map(|(b, left, share)| {
                let cat = s(&b, "category");
                let bar = match cat {
                    "heal" => rgba_of(HEAL, 0.32),
                    "buff" | "cure" => rgba_of(ACCENT, 0.3),
                    "detrimental" | "damage" => rgba_of(ENEMY, 0.34),
                    _ => rgba_of(WASH, 0.14),
                };
                let time = if flag(&b, "permanent") || b.get("overrun").is_some() {
                    TEXT
                } else if left <= 10. {
                    ENEMY
                } else if left <= 30. {
                    ACCENT
                } else {
                    TEXT
                };
                timer_row(&b, left, share, bar, time).into_any_element()
            })
            .collect();
        panel("Buffs".into(), None, false, out)
    }

    /// Effects with a known remaining time, counted down since the snapshot,
    /// as the page's local tick does between pushes.
    pub(super) fn timed(&self, snap: &Value, key: &str) -> Vec<(Value, f64, f64)> {
        let gone = self.elapsed();
        snap.get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|b| {
                        let rem = b.get("remaining").and_then(Value::as_f64)?;
                        let perm = flag(b, "permanent");
                        let over = b.get("overrun").is_some();
                        let left = if perm || over {
                            rem
                        } else {
                            self.ends
                                .left(&format!("{key}:{}", s(b, "name")), rem, self.at)
                        };
                        let total = b
                            .get("total")
                            .and_then(Value::as_f64)
                            .filter(|t| *t > 0.)
                            .unwrap_or(1.);
                        let share = if perm {
                            1.
                        } else if over {
                            0.
                        } else {
                            (left / total).clamp(0., 1.)
                        };
                        let mut b = b.clone();
                        // Past its listed time the count runs up, not down:
                        // the page's tick adds a second to `overrun` as it
                        // takes one off a timer.
                        if let Some(o) = b.get("overrun").and_then(Value::as_f64) {
                            b["overrun"] = serde_json::json!((o + gone).floor());
                        }
                        Some((b, left, share))
                    })
                    .take(self.opts.buffs)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The charm overlay's panel: held charms, then recent failures. Hidden
    /// when there is neither.
    pub(super) fn charm_panel(&self) -> Option<Div> {
        let c = self.charm.as_ref()?;
        let held: Vec<&str> = c
            .get("charmed")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let fails: Vec<&Value> = c
            .get("failures")
            .and_then(Value::as_array)
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        if held.is_empty() && fails.is_empty() {
            return None;
        }
        let now = crate::format::now_log();
        let mut rows: Vec<AnyElement> = held
            .iter()
            .map(|n| {
                bar_row(
                    div().text_color(gpui::rgb(PET)).child(n.to_string()),
                    vec![("charmed".into(), DIM)],
                    1.,
                    Side::Pet.bar(),
                    1.,
                )
                .into_any_element()
            })
            .collect();
        for fl in fails.iter().take(self.opts.rows) {
            let ago = fl
                .get("at")
                .and_then(Value::as_i64)
                .map_or(0, |at| (now - at).max(0));
            rows.push(
                bar_row(
                    div()
                        .flex()
                        .gap_1()
                        .child(s(fl, "target").to_string())
                        .child(
                            div()
                                .text_color(gpui::rgb(ENEMY))
                                .child(s(fl, "kind").to_string()),
                        ),
                    vec![(format!("{ago}s ago"), DIM)],
                    1.,
                    Side::Enemy.bar(),
                    1.,
                )
                .into_any_element(),
            );
        }
        let meta = if held.is_empty() {
            // Failures and nothing held: the charm broke or never took.
            "!no charm".to_string()
        } else {
            let breaks = c.get("breaks").and_then(Value::as_u64).unwrap_or(0);
            let up = format!("**{:.0}%** uptime", f(c, "uptime") * 100.);
            if breaks == 0 {
                up
            } else {
                format!(
                    "{up} · {breaks} break{}",
                    if breaks == 1 { "" } else { "s" }
                )
            }
        };
        Some(panel("Charm".into(), Some(meta), held.is_empty(), rows))
    }
}

impl OverlayView {
    /// `renderDps`: damage over the last ten seconds, against the fight's
    /// average and the minute's peak, over a bar a second.
    pub(super) fn dps_panel(&self, snap: &Value) -> Option<Div> {
        let enc = snap
            .get("current")
            .filter(|c| !c.is_null() && self.opts.scope.is_none())?;
        let now = snap.get("log_time").and_then(Value::as_i64)?;
        let buckets = self.dps.buckets(now);
        let rolled: f64 = buckets[buckets.len() - DPS_ROLL as usize..].iter().sum();
        // Divided by the seconds the window covers, so a fight three seconds
        // old is not averaged over ten.
        let covered = f(enc, "duration").clamp(1., DPS_ROLL as f64);
        let peak = buckets.iter().copied().fold(1., f64::max);
        let meta = format!(
            "**{}** now · {} avg · peak {}",
            num(Some((rolled / covered).round())),
            num(Some(f(enc, "your_dps"))),
            num(Some(peak))
        );
        let spark = div()
            .w_full()
            .flex()
            .items_end()
            .gap(u(1.))
            .h(u(24.))
            .children(buckets.into_iter().map(|v| {
                div()
                    .flex_1()
                    .h(relative((v / peak) as f32))
                    .bg(rgba_of(YOU, if v > 0. { 0.7 } else { 0. }))
            }));
        Some(panel(
            "Damage".into(),
            Some(meta),
            false,
            vec![spark.into_any_element()],
        ))
    }

    /// `renderOutgoing`: your abilities across their groups, ranked together,
    /// each a share of everything you dealt.
    pub(super) fn outgoing(&self, snap: &Value) -> Option<Div> {
        let enc = self.encounter(snap)?;
        let total = f(enc, "your_damage");
        let mut abilities: Vec<&Value> = enc
            .get("outgoing_groups")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|g| g.get("abilities").and_then(Value::as_array))
            .flatten()
            .collect();
        if abilities.is_empty() || total <= 0. {
            return None;
        }
        abilities.sort_by(|a, b| f(b, "damage").total_cmp(&f(a, "damage")));
        abilities.truncate(self.opts.rows);
        let rows = abilities
            .iter()
            .map(|a| {
                bar_row(
                    div().child(s(a, "name").to_string()),
                    vec![
                        (
                            format!(
                                "{}× max {}",
                                num(Some(f(a, "hits"))),
                                num(Some(f(a, "max")))
                            ),
                            DIM,
                        ),
                        (num(Some(f(a, "damage"))), TEXT),
                    ],
                    f(a, "damage") / total,
                    Side::You.bar(),
                    1.,
                )
                .into_any_element()
            })
            .collect();
        Some(panel(
            "Your damage".into(),
            Some(format!(
                "**{}** dealt · {} dps",
                num(Some(total)),
                num(Some(f(enc, "your_dps")))
            )),
            false,
            rows,
        ))
    }

    /// `pollIncoming`: what is landing on you in this fight.
    pub(super) fn incoming_panel(&self) -> Option<Div> {
        let d = self.incoming.as_ref()?;
        let total = f(d, "total");
        if total <= 0. {
            return None;
        }
        let rows = d
            .get("by_ability")
            .and_then(Value::as_array)
            .map(|a| a.iter().take(self.opts.rows).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .map(|a| {
                bar_row(
                    div().child(s(a, "name").to_string()),
                    vec![
                        (
                            format!(
                                "{}× max {}",
                                num(Some(f(a, "hits"))),
                                num(Some(f(a, "max")))
                            ),
                            DIM,
                        ),
                        (num(Some(f(a, "total"))), TEXT),
                    ],
                    f(a, "share"),
                    Side::Enemy.bar(),
                    1.,
                )
                .into_any_element()
            })
            .collect();
        let worst = f(d, "biggest_hit");
        let meta = if worst > 0. {
            format!(
                "**{}** taken · worst {}",
                num(Some(total)),
                num(Some(worst))
            )
        } else {
            format!("{} taken", num(Some(total)))
        };
        Some(panel("Hitting you".into(), Some(meta), false, rows))
    }

    /// `pollSky`: turn-ins that are ready, with who takes them and what to
    /// say. Hidden while none is.
    pub(super) fn sky_panel(&self) -> Option<Div> {
        let d = self.sky.as_ref()?;
        let ready: Vec<&Value> = d
            .get("quests")
            .and_then(Value::as_array)?
            .iter()
            .filter(|q| flag(q, "relevant") && flag(q, "complete"))
            .collect();
        if ready.is_empty() {
            return None;
        }
        let meta = format!(
            "{} of {}",
            ready.len(),
            d.get("relevant_count").and_then(Value::as_u64).unwrap_or(0)
        );
        let mut rows = Vec::new();
        for q in ready.iter().take(self.opts.rows) {
            rows.push(
                bar_row(
                    div()
                        .text_color(gpui::rgb(YOU))
                        .child(s(q, "name").to_string()),
                    vec![(s(q, "giver").to_string(), TEXT)],
                    1.,
                    Side::You.bar(),
                    1.,
                )
                .into_any_element(),
            );
            rows.push(
                bar_row(
                    div()
                        .text_color(gpui::rgb(DIM))
                        .child(format!("→ {}", s(q, "reward"))),
                    vec![(format!("say \"{}\"", s(q, "phrase")), TEXT)],
                    0.,
                    Side::Plain.bar(),
                    1.,
                )
                .into_any_element(),
            );
        }
        Some(panel("Sky turn-ins ready".into(), Some(meta), false, rows))
    }

    /// `pollCollect`: what the quest lines still want from the zone you are
    /// in, with how many you have. Hidden when the zone has nothing to give.
    pub(super) fn collect_panel(&self) -> Option<Div> {
        let d = self.collect.as_ref()?;
        let items = d.get("items").and_then(Value::as_array)?;
        if items.is_empty() {
            return None;
        }
        let meta = format!("{} · {} to get", s(d, "zone"), items.len());
        let shown = self.opts.rows.max(1);
        let mut rows: Vec<AnyElement> = items
            .iter()
            .take(shown)
            .map(|n| {
                let have = n.get("have").and_then(Value::as_u64).unwrap_or(0);
                let left = n.get("count").and_then(Value::as_u64).unwrap_or(0);
                let total = (have + left).max(1);
                bar_row(
                    div()
                        .text_color(gpui::rgb(TEXT))
                        .child(s(n, "item").to_string()),
                    vec![(collect_source(n), DIM), (format!("{have} / {total}"), YOU)],
                    have as f64 / total as f64,
                    Side::You.bar(),
                    1.,
                )
                .into_any_element()
            })
            .collect();
        if items.len() > shown {
            rows.push(
                div()
                    .text_color(gpui::rgb(DIM))
                    .child(format!("and {} more", items.len() - shown))
                    .into_any_element(),
            );
        }
        Some(panel("Quest items here".into(), Some(meta), false, rows))
    }

    /// `pollAppPanels`: what other apps put up through `/api/panels`, such
    /// as the eqldb collector's "worth a picture".
    pub(super) fn app_panels(&self) -> Option<Div> {
        let panels: Vec<&Value> = self
            .apps
            .iter()
            .map(|p| p.get("panel").unwrap_or(p))
            .filter(|p| {
                p.get("rows")
                    .and_then(Value::as_array)
                    .is_some_and(|r| !r.is_empty())
            })
            .collect();
        if panels.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(u(6.))
                .children(panels.into_iter().map(|p| {
                    let mut rows = Vec::new();
                    for r in p
                        .get("rows")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        let side = if flag(r, "highlight") {
                            Side::Enemy
                        } else {
                            Side::You
                        };
                        rows.push(
                            bar_row(
                                div().child(s(r, "name").to_string()),
                                vec![(s(r, "value").to_string(), TEXT)],
                                1.,
                                side.bar(),
                                1.,
                            )
                            .into_any_element(),
                        );
                        if !s(r, "note").is_empty() || !s(r, "note_value").is_empty() {
                            rows.push(
                                bar_row(
                                    div()
                                        .text_color(gpui::rgb(DIM))
                                        .child(s(r, "note").to_string()),
                                    vec![(s(r, "note_value").to_string(), TEXT)],
                                    0.,
                                    Side::Plain.bar(),
                                    1.,
                                )
                                .into_any_element(),
                            );
                        }
                    }
                    let meta = s(p, "meta");
                    panel(
                        s(p, "title").to_string(),
                        (!meta.is_empty()).then(|| meta.to_string()),
                        false,
                        rows,
                    )
                })),
        )
    }
}

/// `foldPets`: a creature's summoned pet folded into the creature, before
/// the row cap. Your own pets stay apart, and a charmed one is its own
/// creature.
pub(super) fn fold_pets(rows: Vec<Value>) -> Vec<Value> {
    let mut out = rows;
    let names: Vec<String> = out.iter().map(|r| s(r, "name").to_string()).collect();
    let mut absorbed = vec![false; out.len()];
    for i in 0..out.len() {
        let r = out[i].clone();
        let owner = s(&r, "pet_owner");
        // Summoned pets only: a mercenary keeps its own row.
        if owner.is_empty()
            || flag(&r, "is_you")
            || flag(&r, "is_pet")
            || s(&r, "pet_kind") != "summoned"
        {
            continue;
        }
        // Not into a row that was itself folded away.
        let Some(j) = names
            .iter()
            .position(|n| n == owner)
            .filter(|&j| j != i && !absorbed[j])
        else {
            continue;
        };
        let o = out[j].as_object_mut().expect("a meter row is an object");
        for k in ["damage", "dps", "share"] {
            let sum = o.get(k).and_then(Value::as_f64).unwrap_or(0.) + f(&r, k);
            o.insert(k.into(), sum.into());
        }
        let n = o.get("folded_pets").and_then(Value::as_u64).unwrap_or(0) + 1;
        o.insert("folded_pets".into(), n.into());
        absorbed[i] = true;
    }
    out.into_iter()
        .zip(absorbed)
        .filter(|(_, a)| !a)
        .map(|(r, _)| r)
        .collect()
}

/// Sort the folded meter biggest first and number your side, as the app's
/// meter does. Done before "self only" and the row limit, so your own row
/// still says where you placed.
pub(super) fn rank(rows: &mut [Value]) {
    rows.sort_by(|a, b| f(b, "damage").total_cmp(&f(a, "damage")));
    let mut n = 0u64;
    for r in rows.iter_mut() {
        let merc = s(r, "pet_kind") == "mercenary" || s(r, "role") == "mercenary";
        if f(r, "damage") <= 0. || (flag(r, "is_enemy") && !flag(r, "is_pet")) || merc {
            continue;
        }
        n += 1;
        if let Some(o) = r.as_object_mut() {
            o.insert("rank".into(), n.into());
        }
    }
}

/// A row's name and its tag: "+N pets", "charmed", "pet", or whose pet.
pub(super) fn name_with_tag(r: &Value, side: Side) -> Div {
    let mut d = div().flex().items_center().gap_1();
    if let Some(n) = r.get("rank").and_then(Value::as_u64) {
        d = d.child(div().text_color(gpui::rgb(DIM)).child(format!("{n}.")));
    }
    d = d.child(
        div()
            .text_color(gpui::rgb(side.name()))
            .child(s(r, "name").to_string()),
    );
    if let Some(a) = norrlog_api::class_abbrev(s(r, "class")) {
        d = d.child(div().text_color(gpui::rgb(DIM)).text_size(u(10.)).child(a));
    }
    let count = |k: &str| r.get(k).and_then(Value::as_u64).unwrap_or(0);
    let pets = count("folded_pets");
    let plural = |n: u64| if n == 1 { "" } else { "s" };
    let tag = if pets > 0 {
        Some(format!("+{pets} pet{}", plural(pets)))
    } else {
        match s(r, "pet_kind") {
            "" => None,
            k => {
                let job = norrlog_api::MERC_TYPES
                    .iter()
                    .find(|(v, ..)| *v == s(r, "merc_type"))
                    .map(|(.., t)| format!("{t} merc"));
                let what = match k {
                    "charmed" => "charmed".to_string(),
                    "mercenary" => job.unwrap_or_else(|| "merc".into()),
                    _ => "pet".to_string(),
                };
                let owner = s(r, "pet_owner");
                Some(if !flag(r, "is_pet") && !owner.is_empty() {
                    let sep = if k == "mercenary" { " · " } else { " " };
                    format!("{what}{sep}{owner}")
                } else {
                    what.to_string()
                })
            }
        }
    };
    if let Some(t) = tag {
        d = d.child(
            div()
                .px(u(4.))
                .rounded(u(3.))
                .bg(rgba_of(PET, 0.25))
                .text_size(u(10.))
                .text_color(gpui::rgb(TEXT))
                .child(t),
        );
    }
    d
}

/// `renderSub`: zone, damage to enemies, hps, taken, deaths.
pub(super) fn sub_chips(snap: &Value, enc: &Value) -> Div {
    let mut bits = Vec::new();
    if !s(snap, "zone").is_empty() {
        bits.push(s(snap, "zone").to_string());
    }
    if f(enc, "damage_to_enemies") > 0. {
        bits.push(format!(
            "to enemy {}",
            num(Some(f(enc, "damage_to_enemies")))
        ));
    }
    if f(enc, "your_hps") > 1. {
        bits.push(format!("{} hps", num(Some(f(enc, "your_hps")))));
    }
    if f(enc, "your_damage_taken") > 0. {
        bits.push(format!("taken {}", num(Some(f(enc, "your_damage_taken")))));
    }
    if f(enc, "your_deaths") > 0. {
        bits.push(format!("deaths {}", f(enc, "your_deaths")));
    }
    div()
        .flex()
        .flex_wrap()
        .gap_1()
        .children(bits.into_iter().map(|b| {
            div()
                .px(u(6.))
                .rounded(u(8.))
                .bg(rgba_of(WASH, 0.08))
                .text_size(u(10.))
                .text_color(gpui::rgb(DIM))
                .child(b)
        }))
}

/// `longDur`: hours and days past an hour, minutes for a coarse estimate.
pub fn long_dur(sec: f64, coarse: bool) -> String {
    let sec = sec.max(0.).round() as i64;
    if sec < 3600 {
        return if coarse {
            format!("{}m", (sec as f64 / 60.).round().max(1.))
        } else {
            dur(sec as f64)
        };
    }
    let h = sec / 3600;
    if h < 24 {
        let m = ((sec % 3600) as f64 / 60.).round() as i64;
        return if m > 0 {
            format!("{h}h {m}m")
        } else {
            format!("{h}h")
        };
    }
    let (d, r) = (h / 24, h % 24);
    if r > 0 {
        format!("{d}d {r}h")
    } else {
        format!("{d}d")
    }
}

/// Keep the window as tall as what it shows (`fitOverlayToContent`): the
/// user picks where it sits and how wide it is, the panels decide how tall.
/// Never past the bottom of the screen, and with a dead band so a rounding
/// pixel does not resize it forever. Says whether the panels were cut, and
/// the height it wants.
pub(super) fn fit_height(
    children: Vec<Bounds<Pixels>>,
    window: &mut Window,
    cx: &mut App,
) -> (bool, Option<f32>) {
    let Some(bottom) = children.iter().map(|b| b.bottom()).max() else {
        return (false, None);
    };
    let have = window.viewport_size();
    let room = window
        .display(cx)
        .map(|d| d.bounds().bottom() - window.bounds().top() - px(8.))
        .unwrap_or(px(2000.))
        .max(px(120.));
    let want = bottom.max(px(60.)).min(room).ceil();
    if (want - have.height).abs() > px(4.) {
        window.resize(size(have.width, want));
    }
    // The children are measured from the window's top.
    (bottom.max(px(60.)) > room + px(1.), Some(f32::from(want)))
}

/// The page's `body.clipped::after`: a panel that is simply absent reads as
/// a bug, so the bottom edge says the window is too small.
pub(super) fn more_below() -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .px(u(8.))
        .py(u(2.))
        .flex()
        .justify_end()
        .bg(rgba_of(SCRIM, 0.92))
        .text_size(u(10.))
        .text_color(gpui::rgb(DIM))
        .child("more below — fewer panels, or a taller window")
}

// ---- pieces ------------------------------------------------------------------

/// A panel: title and meta over its rows. A title in the idle style when the
/// fight has ended.
/// An alert that fired: its name, and what set it off, in a box that stands
/// out from the panels around it.
pub(super) fn banner(name: &str, detail: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(u(2.))
        .px(u(8.))
        .py(u(5.))
        .rounded(u(6.))
        .bg(rgba_of(SCRIM, 0.9))
        .border_2()
        .border_color(rgba_of(ACCENT, 0.95))
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_color(gpui::rgb(ACCENT))
                .child(name.to_string()),
        )
        .children((!detail.is_empty() && detail != name).then(|| {
            div()
                .text_size(u(11.))
                .text_color(gpui::rgb(TEXT))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(detail.to_string())
        }))
}

/// How a quest item is had, short: "forage", "fish", "drop: a Stormrider".
pub(super) fn collect_source(n: &Value) -> String {
    let get = s(n, "get");
    let get = match get {
        "drop" | "" => "drop",
        "ground" => "on the ground",
        other => other,
    };
    match n.get("from").and_then(Value::as_str) {
        Some(from) if !from.is_empty() => format!("{get}: {from}"),
        _ => get.to_string(),
    }
}

pub(super) fn panel(title: String, meta: Option<String>, idle: bool, rows: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(u(3.))
        .p(u(6.))
        .rounded(u(6.))
        .bg(rgba_of(SCRIM, SCRIM_ALPHA))
        .border_1()
        .border_color(rgba_of(WASH, 0.1))
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui::rgb(if idle { DIM } else { TEXT }))
                        .child(title),
                )
                .children(meta.map(|m| {
                    div()
                        .text_size(u(11.))
                        .text_color(gpui::rgb(DIM))
                        .child(meta_text(&m))
                })),
        )
        .children(rows)
}

/// A panel's meta line, with the figures marked `**N**` set bold in the
/// accent, as the page's `.meta b` does: the number the panel is about reads
/// first. A line that starts with `!` is a warning, drawn whole in the enemy
/// colour as the page's `.offline` meta is.
pub(super) fn meta_text(m: &str) -> StyledText {
    if let Some(warning) = m.strip_prefix('!') {
        let style = HighlightStyle {
            color: Some(gpui::rgb(ENEMY).into()),
            ..Default::default()
        };
        return StyledText::new(warning.to_string()).with_highlights([(0..warning.len(), style)]);
    }
    let mut text = String::new();
    let mut marks = Vec::new();
    for (i, part) in m.split("**").enumerate() {
        let start = text.len();
        text.push_str(part);
        if i % 2 == 1 && !part.is_empty() {
            marks.push((
                start..text.len(),
                HighlightStyle {
                    color: Some(gpui::rgb(ACCENT).into()),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            ));
        }
    }
    StyledText::new(text).with_highlights(marks)
}

/// A bar row: the share as a filled background, the name, and its numbers.
pub(super) fn bar_row(
    name: Div,
    nums: Vec<(String, u32)>,
    share: f64,
    bar: Rgba,
    opacity: f64,
) -> Div {
    div()
        .relative()
        .h(u(20.))
        .rounded(u(3.))
        .bg(rgba_of(WASH, 0.05))
        .opacity(opacity as f32)
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .rounded(u(3.))
                .w(relative(share.clamp(0., 1.) as f32))
                .bg(bar),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .px(u(6.))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(name.overflow_hidden().whitespace_nowrap())
                .child(
                    div().flex().gap(u(8.)).children(
                        nums.into_iter()
                            .map(|(t, c)| div().text_color(gpui::rgb(c)).child(t)),
                    ),
                ),
        )
}

/// A buff or debuff: the time left as the bar, "∞" for a permanent one, and
/// a "?" on a name the resolver is not sure of.
pub(super) fn timer_row(b: &Value, left: f64, share: f64, bar: Rgba, time: u32) -> Div {
    let unsure = b
        .get("confidence")
        .and_then(Value::as_f64)
        .is_some_and(|c| c < 0.8);
    // Coloured by what it does, as the page's `.cat-*` rules colour the name:
    // a heal green, a buff or cure in the accent, anything else plain. The
    // "?" is in the accent too, so a guess is marked rather than hidden.
    let colour = match s(b, "category") {
        "heal" => HEAL,
        "buff" | "cure" => ACCENT,
        _ => TEXT,
    };
    let base = s(b, "name").to_string();
    let mut marks = Vec::new();
    let mut text = base.clone();
    if unsure {
        text.push_str(" ?");
        marks.push((
            base.len() + 1..text.len(),
            HighlightStyle {
                color: Some(gpui::rgb(ACCENT).into()),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
        ));
    }
    let name = div()
        .text_color(gpui::rgb(colour))
        .child(StyledText::new(text).with_highlights(marks));
    // Past the time the spell file gives it, and still taken to be on:
    // how long past, dimmed, rather than a timer stuck at zero.
    let overrun = b.get("overrun").and_then(Value::as_f64);
    let (t, time_colour) = if flag(b, "permanent") {
        ("∞".to_string(), time)
    } else if let Some(o) = overrun {
        (format!("+{}", long_dur(o, true)), DIM)
    } else {
        (dur(left), time)
    };
    bar_row(name, vec![(t, time_colour)], share, bar, 1.)
}

pub(super) fn empty(text: &str) -> AnyElement {
    div()
        .px(u(6.))
        .text_size(u(12.))
        .text_color(gpui::rgb(DIM))
        .child(text.to_string())
        .into_any_element()
}

/// The daemon is gone, and the window is trying it again.
pub(super) const RECONNECTING: &str = "Reconnecting…";

/// The daemon is there but still reading the log's backlog (`live: false`),
/// so the numbers are not current yet. Not "Reconnecting…": nothing is lost,
/// and a long log can take a minute to read.
pub(super) const READING: &str = "Reading the log…";

/// A line saying why the panels are not current, or nothing when they are.
pub(super) fn status(text: Option<&'static str>) -> Div {
    let d = div();
    let Some(text) = text else {
        return d;
    };
    d.px(u(6.))
        .py(u(2.))
        .rounded(u(4.))
        .bg(rgba_of(SCRIM, SCRIM_ALPHA))
        .text_size(u(11.))
        .text_color(gpui::rgb(ACCENT))
        .child(text)
}

// ---- the window ------------------------------------------------------------
