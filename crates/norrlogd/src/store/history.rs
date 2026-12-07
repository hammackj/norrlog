//! Fights, kills, levels, AAs, grants, Sky turn-ins, class levels and the XP
//! bar: what a character did, stored and read back.

use super::*;
use norrlog_core::skyquest::SkyTurnIn;

impl Store {
    /// Record boss kills. Existing rows are replaced, so a re-parse that now
    /// knows more (a build label, a matched encounter) improves them.
    pub fn put_kills(&mut self, kills: &[StoredKill]) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO boss_kills
                 (character, server, timestamp, boss, difficulty, zone, solo, build, duration, your_damage, your_dps)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            )?;
            for k in kills {
                stmt.execute(params![
                    c,
                    sv,
                    k.timestamp,
                    k.boss,
                    k.difficulty,
                    k.zone,
                    k.solo as i64,
                    k.build,
                    k.duration,
                    k.your_damage as i64,
                    k.your_dps,
                ])?;
            }
        }
        tx.commit()?;
        Ok(kills.len())
    }

    /// Store fights read from `source`, a log, adding to what is there.
    pub fn put_encounters(&mut self, source: &str, encs: &[StoredEncounter]) -> Result<usize> {
        let tx = self.conn.transaction()?;
        insert_encounters(&tx, &self.character, &self.server, source, encs)?;
        tx.commit()?;
        Ok(encs.len())
    }

    /// Store a log's fights read from its start, replacing what that log
    /// supplied before for the span they cover.
    ///
    /// A whole read is every fight the log holds, so anything else this log
    /// put in that span came from an older reading of the same lines: a
    /// fight since dropped (other people's damage you were not in), or one
    /// since renamed (titled after you, or "Unknown encounter"), which the
    /// title in the key left behind as a twin. It says nothing about fights
    /// another log supplied, which may be the only copy left (an archived
    /// log): each fight is claimed by the logs it was read from
    /// (`encounter_sources`), this log's claims in the span are replaced,
    /// and only a fight no log claims any more is deleted.
    ///
    /// Fights stored before claims were kept have an unknown source, and are
    /// kept, except where this read has a fight at the same moment under
    /// another title: the twin the old rule removed. A partial read proves
    /// nothing about what it skipped, and goes through `put_encounters`.
    ///
    /// Each claim keeps this log's reading of the fight, and a fight two
    /// logs claim is stored as the fuller reading, whichever was read last;
    /// one this log no longer claims falls back to what the others read.
    pub fn replace_encounters(&mut self, source: &str, encs: &[StoredEncounter]) -> Result<usize> {
        let (Some(lo), Some(hi)) = (
            encs.iter().map(|e| e.start).min(),
            encs.iter().map(|e| e.start).max(),
        ) else {
            return Ok(0);
        };
        // One transaction for the delete and the inserts: a failed insert
        // used to leave the old fights already deleted, and a log gone by
        // the retry could not bring them back.
        let tx = self.conn.transaction()?;
        let (c, sv) = (&self.character, &self.server);
        tx.execute(
            "DELETE FROM encounter_sources
             WHERE character = ?1 AND server = ?2 AND source = ?3
               AND start >= ?4 AND start <= ?5",
            params![c, sv, source, lo, hi],
        )?;
        {
            let mut twins = tx.prepare(
                "DELETE FROM encounter_sources
                 WHERE character = ?1 AND server = ?2 AND source = ''
                   AND start = ?3 AND title <> ?4",
            )?;
            for e in encs {
                twins.execute(params![c, sv, e.start, e.title])?;
            }
        }
        insert_encounters(&tx, c, sv, source, encs)?;
        tx.execute(
            "DELETE FROM encounters
             WHERE character = ?1 AND server = ?2 AND start >= ?3 AND start <= ?4
               AND NOT EXISTS (
                   SELECT 1 FROM encounter_sources s
                   WHERE s.character = encounters.character
                     AND s.server = encounters.server
                     AND s.start = encounters.start AND s.title = encounters.title)",
            params![c, sv, lo, hi],
        )?;
        tx.commit()?;
        Ok(encs.len())
    }

    pub fn put_levels(&mut self, levels: &[StoredLevel]) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO levels
                 (character, server, level, started, ended, seconds, kills, percent, build, zones)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            )?;
            for l in levels {
                stmt.execute(params![
                    c, sv, l.level, l.started, l.ended, l.seconds, l.kills, l.percent, l.build,
                    l.zones
                ])?;
            }
        }
        tx.commit()?;
        Ok(levels.len())
    }

    /// Record bought AA ranks, for one game.
    ///
    /// The game is passed in like it is for drops and vendors, and for the
    /// same reason: this table is shared by every log the daemon has ever
    /// been pointed at. Without it, a Legends character's 153 purchases were
    /// indistinguishable from an EverQuest character's 30 and got exported
    /// as one pile -- 69 abilities reached an EverQuest site that no
    /// EverQuest client has ever listed.
    pub fn put_aa(&mut self, game: &str, purchases: &[(String, u32, u32, i64)]) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        {
            // Toggle abilities used to be stored as the client's two halves —
            // "Symphonic Aura: Enabled" beside "Symphonic Aura: Disabled" —
            // and are now folded under the base name. The old rows are keyed by
            // that old name, so nothing overwrites them and they would sit here
            // forever, presenting one ability as three to anything reading this
            // table. Safe to delete outright: every row is re-derived from the
            // log on each parse, so anything still real comes straight back.
            tx.execute(
                "DELETE FROM aa_purchases
                 WHERE character = ?1 AND server = ?2
                   AND (ability LIKE '%: Enabled' OR ability LIKE '%: Disabled')",
                params![c, sv],
            )?;
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO aa_purchases
                 (game, character, server, ability, rank, spent, at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
            )?;
            for (ability, rank, spent, at) in purchases {
                stmt.execute(params![game, c, sv, ability, rank, spent, at])?;
            }
        }
        tx.commit()?;
        Ok(purchases.len())
    }

    /// Record granted spells. Existing (spell, time) pairs are left alone.
    pub fn put_grants(&mut self, rows: &[StoredGrant]) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO spell_grants
                     (character, server, spell, level, at, build)
                 VALUES (?1,?2,?3,?4,?5,?6)",
            )?;
            for g in rows {
                stmt.execute(params![c, sv, g.spell, g.level, g.at, g.build])?;
            }
        }
        tx.commit()?;
        Ok(rows.len())
    }

    /// Record Sky turn-ins. One already stored (the same quest, second and
    /// occurrence within that second) is left alone, so reading a log
    /// again adds nothing.
    pub fn put_sky_turnins(&mut self, rows: &[SkyTurnIn]) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO sky_turnins (character, server, quest, at, occurrence)
                 VALUES (?1,?2,?3,?4,?5)",
            )?;
            for t in rows {
                stmt.execute(params![c, sv, t.quest, t.at, t.occurrence])?;
            }
        }
        tx.commit()?;
        Ok(rows.len())
    }

    /// Turn-ins per quest, as (count, most recent), across every log ever
    /// parsed.
    pub fn sky_turnin_counts(&self) -> Result<Vec<(String, u32, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT quest, COUNT(*), MAX(at) FROM sky_turnins
             WHERE character = ?1 AND server = ?2 GROUP BY quest",
        )?;
        let rows = stmt
            .query_map(params![self.character, self.server], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Record a level the player stated for one class.
    pub fn put_class_level(&mut self, class: &str, level: u32, at: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO class_levels (character, server, class, level, at)
             VALUES (?1,?2,?3,?4,?5)",
            params![self.character, self.server, class, level, at],
        )?;
        Ok(())
    }

    /// Stated class levels, as (class abbreviation, level, when).
    pub fn class_levels(&self) -> Result<Vec<(String, u32, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT class, level, at FROM class_levels
             WHERE character = ?1 AND server = ?2",
        )?;
        let rows = stmt
            .query_map(params![self.character, self.server], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// What level to assume for a log that has not said yet.
    ///
    /// Nothing in a log states your level, so a file that opens mid-session
    /// leaves the bestiary at zero until the next level-up — hours of swings
    /// filed against an "unknown level" pairing that no later log will rejoin.
    /// Three sources answer it, and the largest wins because levels only go
    /// up:
    ///
    /// * `npc_melee` — the level the bestiary itself last filed rows under.
    ///   The most direct evidence there is: not an inference about the
    ///   character, but a record of what this exact code last believed.
    /// * `levels` **plus one** — those rows are *completed* level spans, so
    ///   the highest one finished means the next was reached. The `+1` is why
    ///   this cannot be read off directly; a store written before the bestiary
    ///   existed has nothing else to offer.
    /// * `class_levels` — what the player entered by hand, and the only
    ///   evidence at all for a character who capped before any of this was
    ///   recorded.
    ///
    /// Returns 0 when nothing is known, which the caller must treat as "leave
    /// it alone" rather than as level zero.
    /// What the player last read off their experience bar, for this
    /// character, if they set it.
    pub fn xp_bar(&self) -> Result<Option<crate::engine::XpBar>> {
        let get = |key: &str| -> Result<Option<i64>> {
            Ok(self
                .conn
                .query_row(
                    "SELECT value FROM stated_values
                     WHERE character = ?1 AND server = ?2 AND key = ?3",
                    params![self.character, self.server, key],
                    |r| r.get(0),
                )
                .map(Some)
                .or_else(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    e => Err(e),
                })?)
        };
        let (Some(level), Some(stated), Some(counted)) = (
            get("xp_bar_level")?,
            get("xp_bar_stated")?,
            get("xp_bar_counted")?,
        ) else {
            return Ok(None);
        };
        Ok(Some(crate::engine::XpBar {
            level: level as u32,
            stated: stated as f64 / 1000.,
            counted: counted as f64 / 1000.,
        }))
    }

    /// Save a bar reading, or forget it with `None`.
    pub fn put_xp_bar(&mut self, bar: Option<crate::engine::XpBar>, now: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM stated_values
             WHERE character = ?1 AND server = ?2
               AND key IN ('xp_bar_level', 'xp_bar_stated', 'xp_bar_counted')",
            params![self.character, self.server],
        )?;
        if let Some(b) = bar {
            for (key, value) in [
                ("xp_bar_level", b.level as i64),
                ("xp_bar_stated", (b.stated * 1000.).round() as i64),
                ("xp_bar_counted", (b.counted * 1000.).round() as i64),
            ] {
                tx.execute(
                    "INSERT INTO stated_values (character, server, key, value, at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![self.character, self.server, key, value, now],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn last_known_level(&self) -> Result<u32> {
        let filed: Option<u32> = self.conn.query_row(
            "SELECT MAX(level) FROM npc_melee WHERE character = ?1 AND server = ?2",
            params![self.character, self.server],
            |r| r.get(0),
        )?;
        let completed: Option<u32> = self.conn.query_row(
            "SELECT MAX(level) FROM levels WHERE character = ?1 AND server = ?2",
            params![self.character, self.server],
            |r| r.get(0),
        )?;
        let stated: Option<u32> = self.conn.query_row(
            "SELECT MAX(level) FROM class_levels WHERE character = ?1 AND server = ?2",
            params![self.character, self.server],
            |r| r.get(0),
        )?;
        Ok(filed
            .unwrap_or(0)
            .max(completed.map(|l| l + 1).unwrap_or(0))
            .max(stated.unwrap_or(0)))
    }

    /// Kills per creature per game, summed across logs and characters.
    pub fn all_kills(&self) -> Result<Vec<(String, String, u64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT game, npc, SUM(kills) FROM npc_kills
             GROUP BY game, lower(npc) ORDER BY SUM(kills) DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every boss kill ever recorded, newest first.
    pub fn kills(&self) -> Result<Vec<StoredKill>> {
        let mut stmt = self.conn.prepare(
            "SELECT timestamp, boss, difficulty, zone, solo, build, duration, your_damage, your_dps
             FROM boss_kills WHERE character = ?1 AND server = ?2
             ORDER BY timestamp DESC",
        )?;
        let rows = stmt
            .query_map(params![self.character, self.server], |r| {
                Ok(StoredKill {
                    timestamp: r.get(0)?,
                    boss: r.get(1)?,
                    difficulty: r.get(2)?,
                    zone: r.get(3)?,
                    solo: r.get::<_, i64>(4)? != 0,
                    build: r.get(5)?,
                    duration: r.get(6)?,
                    your_damage: r.get::<_, i64>(7)? as u64,
                    your_dps: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every boss kill on file, every character, with its fight.
    ///
    /// Unscoped, unlike [`Self::kills`], and that is the whole point — see
    /// [`ExportedKill`]. Oldest first, because an export is read as a record
    /// and a record reads forwards.
    ///
    /// # The join
    ///
    /// A kill is matched to the encounter whose span contains it. The parser
    /// already did this once, when the kill was recorded — `duration`,
    /// `your_damage` and `your_dps` on the row came from exactly this match —
    /// so this is not a second opinion; it is recovering the rest of the
    /// columns from the same row. `LEFT JOIN`, because a kill whose encounter
    /// has since been pruned is still a kill, and dropping it here would make
    /// the export quietly smaller than the history it claims to be.
    ///
    /// # Picking one encounter out of several
    ///
    /// A kill can sit inside more than one stored encounter, and on this
    /// machine 46 of 198 do. Two causes, and they need different care.
    ///
    /// The first is re-titling: a growing pull is stored again under a new
    /// title -- `a Pickclaw Arroweater`, then `(+3 more)`, then `(+7 more)` --
    /// and the primary key is `(character, server, start, title)`, so every
    /// re-title is a new row at the same start. Sixteen of them on one fight.
    ///
    /// The second is overlap, and it is the dangerous one. A fight beginning
    /// at the instant the boss dies contains the kill by a `BETWEEN`: the
    /// Innoruuk kill at 1786543026 is inside `Innoruuk\`s Chosen`, which
    /// starts exactly then and is plainly the *next* fight. An obvious
    /// `MAX(start)` rule picks it every time.
    ///
    /// So the pick prefers, in order: the encounter whose own figures match
    /// what the kill row recorded -- which identifies it exactly, since those
    /// figures were copied from it; then one ending at the kill; then one that
    /// had already started; then the tightest span. 169 of 198 are settled by
    /// the first test alone, and the rest are the rows whose stored figure was
    /// a mid-fight snapshot and matches nothing.
    pub fn exported_kills(&self) -> Result<Vec<ExportedKill>> {
        let mut stmt = self.conn.prepare(
            "SELECT k.character, k.server, k.timestamp, k.boss, k.difficulty,
                    k.solo, k.zone, k.build,
                    COALESCE(e.duration, k.duration), k.duration,
                    k.your_damage, k.your_dps,
                    COALESCE(e.start, 0), COALESCE(e.end, 0),
                    COALESCE(e.title, ''), COALESCE(e.total_damage, 0),
                    COALESCE(e.kills, 0), COALESCE(e.deaths, 0)
               FROM boss_kills k
               LEFT JOIN encounters e
                 ON e.character = k.character AND e.server = k.server
                AND (e.start, e.title) = (
                      SELECT x.start, x.title FROM encounters x
                       WHERE x.character = k.character AND x.server = k.server
                         AND k.timestamp BETWEEN x.start AND x.end
                       ORDER BY (x.duration = k.duration
                                 AND x.your_damage = k.your_damage) DESC,
                                (x.end = k.timestamp) DESC,
                                (x.start < k.timestamp) DESC,
                                (x.end - x.start) ASC,
                                x.title ASC
                       LIMIT 1)
              ORDER BY k.timestamp ASC, k.boss ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ExportedKill {
                    character: r.get(0)?,
                    server: r.get(1)?,
                    at: r.get(2)?,
                    boss: r.get(3)?,
                    difficulty: r.get(4)?,
                    solo: r.get::<_, i64>(5)? != 0,
                    zone: r.get(6)?,
                    build: r.get(7)?,
                    duration: r.get(8)?,
                    parser_seconds: r.get(9)?,
                    your_damage: r.get(10)?,
                    your_dps: r.get(11)?,
                    enc_start: r.get(12)?,
                    enc_end: r.get(13)?,
                    enc_title: r.get(14)?,
                    total_damage: r.get(15)?,
                    enc_kills: r.get(16)?,
                    deaths: r.get(17)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every (character, server) that has a boss kill on file.
    ///
    /// The export declares this as its scope, so the ingest knows what it is
    /// allowed to replace. Derived from the kills rather than from the logs:
    /// the claim being made is "this is the whole of what I have for these
    /// characters", and only the kills can support it.
    pub fn kill_scopes(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT character, server FROM boss_kills ORDER BY character, server",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn levels(&self) -> Result<Vec<StoredLevel>> {
        let mut stmt = self.conn.prepare(
            "SELECT level, started, ended, seconds, kills, percent, build, zones
             FROM levels WHERE character = ?1 AND server = ?2 ORDER BY level ASC",
        )?;
        let rows = stmt
            .query_map(params![self.character, self.server], |r| {
                Ok(StoredLevel {
                    level: r.get(0)?,
                    started: r.get(1)?,
                    ended: r.get(2)?,
                    seconds: r.get(3)?,
                    kills: r.get(4)?,
                    percent: r.get(5)?,
                    build: r.get(6)?,
                    zones: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Encounters matching a boss name, for per-raid averages.
    /// Encounters whose title matches, for tests. The server searches
    /// through its own paginated query rather than this.
    #[cfg(test)]
    pub fn encounters_named(&self, like: &str) -> Result<Vec<StoredEncounter>> {
        let mut stmt = self.conn.prepare(
            "SELECT start, end, title, zone, duration, your_damage, your_dps, total_damage, kills, deaths, build, difficulty
             FROM encounters WHERE character = ?1 AND server = ?2 AND title LIKE ?3
             ORDER BY start ASC",
        )?;
        let rows = stmt
            .query_map(
                params![self.character, self.server, format!("%{like}%")],
                |r| {
                    Ok(StoredEncounter {
                        start: r.get(0)?,
                        end: r.get(1)?,
                        title: r.get(2)?,
                        zone: r.get(3)?,
                        duration: r.get(4)?,
                        your_damage: r.get::<_, i64>(5)? as u64,
                        your_dps: r.get(6)?,
                        total_damage: r.get::<_, i64>(7)? as u64,
                        kills: r.get(8)?,
                        deaths: r.get(9)?,
                        build: r.get(10)?,
                        difficulty: r.get(11)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Kills grouped by boss, difficulty and build.
    ///
    /// The unit a guide is written in: "as WAR/DRU/BRD, Nagafen d4, five
    /// kills, 8m12s average, 149 dps".
    pub fn raid_stats(&self) -> Result<Vec<RaidStat>> {
        let mut stmt = self.conn.prepare(
            "SELECT boss, difficulty, build,
                    COUNT(*),
                    AVG(NULLIF(duration, 0)),
                    MIN(NULLIF(duration, 0)),
                    AVG(NULLIF(your_dps, 0)),
                    MAX(your_dps),
                    MIN(timestamp), MAX(timestamp)
             FROM boss_kills WHERE character = ?1 AND server = ?2
             GROUP BY boss, difficulty, build
             ORDER BY boss ASC, difficulty DESC, build ASC",
        )?;
        let rows = stmt
            .query_map(params![self.character, self.server], |r| {
                Ok(RaidStat {
                    boss: r.get(0)?,
                    difficulty: r.get(1)?,
                    build: r.get(2)?,
                    kills: r.get(3)?,
                    avg_seconds: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                    best_seconds: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    avg_dps: r.get::<_, Option<f64>>(6)?.unwrap_or(0.0),
                    best_dps: r.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
                    first_kill: r.get(8)?,
                    last_kill: r.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn counts(&self) -> Result<(i64, i64, i64)> {
        let who = params![self.character, self.server];
        let k: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM boss_kills WHERE character = ?1 AND server = ?2",
            who,
            |r| r.get(0),
        )?;
        let e: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM encounters WHERE character = ?1 AND server = ?2",
            who,
            |r| r.get(0),
        )?;
        let l: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM levels WHERE character = ?1 AND server = ?2",
            who,
            |r| r.get(0),
        )?;
        Ok((k, e, l))
    }
}
