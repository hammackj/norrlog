//! Creatures: what was seen, considered and killed, per game.

use super::*;

impl Store {
    /// Record the bestiary this log produced: profiles, melee per pairing, and
    /// every health sample.
    ///
    /// Same keying as [`Store::put_drops`], and cleared the same way: only a
    /// whole read calls this, so the log's rows are deleted and rewritten,
    /// and nothing of any other log is touched. The health samples are written in full rather
    /// than summarised, because [`norrlog_core::bestiary::merge`] has to
    /// recompute the spread over every log at once and cannot do that from
    /// per-log medians.
    pub fn put_bestiary(
        &mut self,
        game: &str,
        source: &str,
        report: &norrlog_core::bestiary::BestiaryReport,
        health: &[norrlog_core::bestiary::HealthSample],
    ) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        let mut n = 0;
        {
            // `kind` is the one column that will not go back to empty: it is
            // written only when a body-restricted spell happened to land, and
            // a re-parse of a log whose casts have scrolled out of range must
            // not erase what an earlier parse proved. So it is read out
            // before the clear, by identity, and carried over to a row that
            // does not prove it again, whatever that row is now spelled.
            let carried: std::collections::HashMap<(String, String, u8, String), String> = {
                let mut st = tx.prepare(
                    "SELECT zone, mode, difficulty, npc, kind FROM npc_profiles
                     WHERE game = ?1 AND character = ?2 AND server = ?3 AND source = ?4
                       AND kind <> ''",
                )?;
                let rows = st.query_map(params![game, c, sv, source], |r| {
                    Ok((
                        (
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, u8>(2)?,
                            norrlog_core::drops::canonical_npc(&r.get::<_, String>(3)?)
                                .to_lowercase(),
                        ),
                        r.get::<_, String>(4)?,
                    ))
                })?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            // Cleared per log first, as `put_drops` is. The rows are keyed on
            // how the creature is spelled, and a build that respelled it --
            // "leaf drake" becoming "a leaf drake" -- left the old row beside
            // the new, which the merge then counted twice.
            for table in ["npc_profiles", "npc_casts", "npc_health_samples"] {
                tx.execute(
                    &format!(
                        "DELETE FROM {table}
                         WHERE game = ?1 AND character = ?2 AND server = ?3 AND source = ?4"
                    ),
                    params![game, c, sv, source],
                )?;
            }
            // Melee rows carry the pairing's own character, not the store's,
            // so this log's are all of them under its path.
            tx.execute(
                "DELETE FROM npc_melee WHERE game = ?1 AND server = ?2 AND source = ?3",
                params![game, sv, source],
            )?;
            let mut npc_stmt = tx.prepare(
                "INSERT INTO npc_profiles
                 (game, character, server, source, zone, mode, difficulty, npc,
                  kills, deaths_to_it, max_hit, first_seen, last_seen, kind)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                 ON CONFLICT(game, character, server, source, zone, mode, difficulty, npc)
                 DO UPDATE SET
                   kills        = excluded.kills,
                   deaths_to_it = excluded.deaths_to_it,
                   max_hit      = excluded.max_hit,
                   first_seen   = excluded.first_seen,
                   last_seen    = excluded.last_seen,
                   kind         = CASE WHEN excluded.kind <> '' THEN excluded.kind
                                       ELSE npc_profiles.kind END",
            )?;
            let mut melee_stmt = tx.prepare(
                "INSERT OR REPLACE INTO npc_melee
                 (game, character, server, source, zone, mode, difficulty, npc,
                  level, stance, swings, hits, misses, avoided, damage, max_hit)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            )?;
            let mut cast_stmt = tx.prepare(
                "INSERT OR REPLACE INTO npc_casts
                 (game, character, server, source, zone, mode, difficulty, npc, spell,
                  casts, hits, damage_total, damage_min, damage_max, element, ticks,
                  tick_damage)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
            )?;
            for p in &report.npcs {
                for k in &p.casts {
                    cast_stmt.execute(params![
                        game,
                        c,
                        sv,
                        source,
                        p.zone,
                        p.mode.as_str(),
                        p.difficulty,
                        p.name,
                        k.spell,
                        k.casts as i64,
                        k.hits as i64,
                        k.damage_total as i64,
                        k.damage_min as i64,
                        k.damage_max as i64,
                        k.element.as_deref().unwrap_or(""),
                        k.ticks as i64,
                        k.tick_damage as i64,
                    ])?;
                }
                npc_stmt.execute(params![
                    game,
                    c,
                    sv,
                    source,
                    p.zone,
                    p.mode.as_str(),
                    p.difficulty,
                    p.name,
                    p.kills as i64,
                    p.deaths_to_it as i64,
                    p.max_hit as i64,
                    p.first_seen,
                    p.last_seen,
                    match p.kind {
                        Some(k) => k.as_str(),
                        None => carried
                            .get(&(
                                p.zone.clone(),
                                p.mode.as_str().to_string(),
                                p.difficulty,
                                p.identity().to_lowercase(),
                            ))
                            .map_or("", String::as_str),
                    },
                ])?;
                n += 1;
                for m in &p.melee {
                    melee_stmt.execute(params![
                        game,
                        // The pairing's own character, not the store's: a
                        // merged report can carry rows from another log.
                        m.character,
                        sv,
                        source,
                        p.zone,
                        p.mode.as_str(),
                        p.difficulty,
                        p.name,
                        m.level as i64,
                        m.stance,
                        m.swings as i64,
                        m.hits as i64,
                        m.misses as i64,
                        m.avoided as i64,
                        m.damage as i64,
                        m.max_hit as i64,
                    ])?;
                }
            }
            let mut hp_stmt = tx.prepare(
                "INSERT OR REPLACE INTO npc_health_samples
                 (game, character, server, source, zone, mode, difficulty, npc, at, hp)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            )?;
            for s in health {
                hp_stmt.execute(params![
                    game,
                    c,
                    sv,
                    source,
                    s.zone,
                    s.mode.as_str(),
                    s.difficulty,
                    s.name,
                    s.at,
                    s.hp as i64,
                ])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// What considers said in every log but `source`, for `game`, keyed to
    /// join the bestiary. The record's game tag, not the slug: see
    /// `record::tag`.
    pub fn considers_excluding(
        &self,
        game: norrlog_core::game::Game,
        source: &str,
    ) -> Result<norrlog_core::bestiary::ConsiderSeen> {
        let mut out = norrlog_core::bestiary::ConsiderSeen::new();
        let mut st = self.conn.prepare(
            "SELECT creature, level, times, rare FROM considers
             WHERE game = ?1 AND source <> ?2",
        )?;
        let rows = st.query_map(params![crate::record::tag(game), source], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)? != 0,
            ))
        })?;
        for row in rows {
            let (creature, level, times, rare) = row?;
            let e = out
                .entry(norrlog_core::bestiary::consider_key(&creature))
                .or_default();
            // Minus one is the placeholder row for a creature with marks and
            // no level; see `put_record`.
            if level >= 0 {
                *e.0.entry(level as u32).or_default() += times as u64;
            }
            e.1 |= rare;
        }
        Ok(out)
    }

    /// Every log's bestiary rows for `game` but `source`'s; see
    /// `bestiary_where`.
    pub fn bestiary_excluding(
        &self,
        game: &str,
        source: &str,
    ) -> Result<(
        Vec<norrlog_core::bestiary::NpcProfile>,
        Vec<norrlog_core::bestiary::HealthSample>,
    )> {
        self.bestiary_where(game, source, false)
    }

    /// `source`'s own stored bestiary rows for `game`: its last whole read.
    pub fn bestiary_of(
        &self,
        game: &str,
        source: &str,
    ) -> Result<(
        Vec<norrlog_core::bestiary::NpcProfile>,
        Vec<norrlog_core::bestiary::HealthSample>,
    )> {
        self.bestiary_where(game, source, true)
    }

    /// Every creature on file for one game, except those from one log.
    ///
    /// The exclusion is the whole point. The log being followed is flushed
    /// here periodically, so its rows are already stored *and* still live in
    /// the engine; a caller that wants both history and an up-to-the-second
    /// view has to take the stored rows from every log but this one and let
    /// the engine supply this one. Adding the two unfiltered would double
    /// every kill in the current file.
    ///
    /// Returns profiles as they were written, per log — not merged. Folding
    /// them is [`norrlog_core::bestiary::merge`]'s job, so that one rule
    /// governs it whether the caller is the API or a future export.
    ///
    /// With `only`, the rows of that one log instead: what its last whole
    /// read stored, for a follower that holds only a window of it.
    fn bestiary_where(
        &self,
        game: &str,
        source: &str,
        only: bool,
    ) -> Result<(
        Vec<norrlog_core::bestiary::NpcProfile>,
        Vec<norrlog_core::bestiary::HealthSample>,
    )> {
        let op = if only { "=" } else { "<>" };
        use norrlog_core::bestiary::{HealthSample, MeleeAgainst, NpcCast, NpcProfile};
        use norrlog_core::game::Game;
        use norrlog_core::zone::Mode;

        let parsed_game = match game {
            "everquest" => Game::EverQuest,
            "everquest-legends" => Game::EverQuestLegends,
            _ => Game::Unknown,
        };

        // Melee first, so each profile can be handed its own rows.
        //
        // `source` is part of the grouping key, not just the creature: a
        // profile row exists per log, and handing one log's profile the melee
        // of every log would attach the same swings to a row whose counts do
        // not include them. The merge would then see one already-pooled row
        // rather than one row per log, and the pairing split would be lost.
        type MeleeKey = (String, String, String, u8, String);
        let mut melee: std::collections::HashMap<MeleeKey, Vec<MeleeAgainst>> =
            std::collections::HashMap::new();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT source, zone, mode, difficulty, npc, character, level, stance,
                    swings, hits, misses, avoided, damage, max_hit
             FROM npc_melee WHERE game = ?1 AND source {op} ?2"
        ))?;
        let rows = stmt.query_map(params![game, source], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, u8>(3)?,
                r.get::<_, String>(4)?,
                MeleeAgainst {
                    character: r.get(5)?,
                    level: r.get::<_, i64>(6)? as u32,
                    stance: r.get(7)?,
                    swings: r.get::<_, i64>(8)? as u64,
                    hits: r.get::<_, i64>(9)? as u64,
                    misses: r.get::<_, i64>(10)? as u64,
                    avoided: r.get::<_, i64>(11)? as u64,
                    damage: r.get::<_, i64>(12)? as u64,
                    max_hit: r.get::<_, i64>(13)? as u64,
                },
            ))
        })?;
        for row in rows {
            let (src, zone, mode, difficulty, npc, m) = row?;
            melee
                .entry((src, zone, mode, difficulty, npc))
                .or_default()
                .push(m);
        }

        // Casts, grouped the same way and for the same reason.
        let mut casts: std::collections::HashMap<MeleeKey, Vec<NpcCast>> =
            std::collections::HashMap::new();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT source, zone, mode, difficulty, npc, spell, casts, hits, damage_total,
                    damage_min, damage_max, element, ticks, tick_damage
             FROM npc_casts WHERE game = ?1 AND source {op} ?2"
        ))?;
        let rows = stmt.query_map(params![game, source], |r| {
            let element: String = r.get(11)?;
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u8>(3)?,
                    r.get::<_, String>(4)?,
                ),
                NpcCast {
                    spell: r.get(5)?,
                    casts: r.get::<_, i64>(6)? as u64,
                    hits: r.get::<_, i64>(7)? as u64,
                    damage_total: r.get::<_, i64>(8)? as u64,
                    damage_min: r.get::<_, i64>(9)? as u64,
                    damage_max: r.get::<_, i64>(10)? as u64,
                    element: (!element.is_empty()).then_some(element),
                    ticks: r.get::<_, i64>(12)? as u64,
                    tick_damage: r.get::<_, i64>(13)? as u64,
                },
            ))
        })?;
        for row in rows {
            let (key, k) = row?;
            casts.entry(key).or_default().push(k);
        }

        let mut stmt = self.conn.prepare(&format!(
            "SELECT source, zone, mode, difficulty, npc, kills, deaths_to_it, max_hit,
                    first_seen, last_seen, kind
             FROM npc_profiles WHERE game = ?1 AND source {op} ?2"
        ))?;
        let rows = stmt
            .query_map(params![game, source], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u8>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)? as u64,
                    r.get::<_, i64>(6)? as u64,
                    r.get::<_, i64>(7)? as u64,
                    r.get::<_, i64>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, String>(10)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut profiles = Vec::with_capacity(rows.len());
        for (src, zone, mode, difficulty, npc, kills, deaths, max_hit, first, last, kind) in rows {
            // A mode nothing recognises is dropped rather than guessed at:
            // filing an instance as the open world would merge it into a
            // different creature entirely.
            let Some(parsed_mode) = Mode::parse(&mode) else {
                continue;
            };
            let key = (src, zone.clone(), mode, difficulty, npc.clone());
            profiles.push(NpcProfile {
                casts: casts.remove(&key).unwrap_or_default(),
                melee: melee.remove(&key).unwrap_or_default(),
                // The daemon's table stores the canonical name and has no
                // column for the article, so the two are the same here. A
                // profile read back out of it is identified correctly and
                // simply does not know how the client spelt it.
                key: norrlog_core::drops::canonical_npc(&npc).to_string(),
                name: npc,
                zone,
                mode: parsed_mode,
                difficulty,
                game: parsed_game,
                // Empty for every row written before body types were recorded,
                // and for every creature nobody has proved one for.
                kind: norrlog_core::bestiary::CreatureKind::parse(&kind),
                kills,
                deaths_to_it: deaths,
                // Recomputed by the merge from the samples; whatever is put
                // here would be overwritten.
                health_samples: 0,
                health_min: 0,
                health_median: 0,
                health_max: 0,
                max_hit,
                // Attached after the merge, from the record.
                considered: Vec::new(),
                rare: false,
                first_seen: first,
                last_seen: last,
            });
        }

        let mut stmt = self.conn.prepare(&format!(
            "SELECT zone, mode, difficulty, npc, at, hp
             FROM npc_health_samples WHERE game = ?1 AND source {op} ?2"
        ))?;
        let health = stmt
            .query_map(params![game, source], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u8>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)? as u64,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(zone, mode, difficulty, name, at, hp)| {
                Some(HealthSample {
                    zone,
                    mode: Mode::parse(&mode)?,
                    difficulty,
                    name,
                    at,
                    hp,
                })
            })
            .collect();

        Ok((profiles, health))
    }
}
