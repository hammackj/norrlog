//! Fights, class levels and Sky turn-ins: what a character did, stored and
//! read back.

use super::*;

impl Store {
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

    /// Record Sky turn-ins. One already stored (the same quest, second and
    /// occurrence within that second) is left alone, so reading a log
    /// again adds nothing.
    pub fn put_sky_turnins(&mut self, rows: &[norrlog_core::skyquest::SkyTurnIn]) -> Result<usize> {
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

    /// Turn-ins per quest, as (quest, count, most recent), across every log
    /// ever read.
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

    /// The stamp stored with `source`'s extras, if any.
    pub fn log_extras_stamp(&self, source: &str) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT stamp FROM log_extras WHERE character = ?1 AND server = ?2 AND source = ?3",
        )?;
        let mut rows = stmt.query(params![self.character, self.server, source])?;
        Ok(match rows.next()? {
            Some(r) => Some(r.get(0)?),
            None => None,
        })
    }

    /// Keep `source`'s extras (JSON), replacing what was there.
    pub fn put_log_extras(&mut self, source: &str, stamp: &str, data: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO log_extras (character, server, source, stamp, data)
             VALUES (?1,?2,?3,?4,?5)",
            params![self.character, self.server, source, stamp, data],
        )?;
        Ok(())
    }

    /// Every other log's extras of this character, as (source, stamp, JSON).
    pub fn log_extras_except(&self, source: &str) -> Result<Vec<(String, String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT source, stamp, data FROM log_extras
             WHERE character = ?1 AND server = ?2 AND source != ?3",
        )?;
        let rows = stmt
            .query_map(params![self.character, self.server, source], |r| {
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

    /// Encounters whose title matches, for tests. The server lists stored
    /// fights through [`Store::stored_encounters`].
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

    /// Every fight on file for this character, newest first, each with the
    /// logs that hold it. A log is named as its claim was written: a path,
    /// or empty for a fight stored before claims were kept, which is left
    /// out. Fights are unique per start and title, so a fight two logs hold
    /// is one row with two sources.
    pub fn stored_encounters(&self) -> Result<Vec<(StoredEncounter, Vec<String>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.start, e.end, e.title, e.zone, e.duration, e.your_damage, e.your_dps,
                    e.total_damage, e.kills, e.deaths, e.build, e.difficulty,
                    (SELECT group_concat(s.source, char(10)) FROM encounter_sources s
                      WHERE s.character = e.character AND s.server = e.server
                        AND s.start = e.start AND s.title = e.title AND s.source != '')
             FROM encounters e WHERE e.character = ?1 AND e.server = ?2
             ORDER BY e.start DESC, e.title ASC",
        )?;
        let rows = stmt
            .query_map(params![self.character, self.server], |r| {
                let sources: Option<String> = r.get(12)?;
                let mut sources: Vec<String> = sources
                    .map(|s| s.split('\n').map(str::to_string).collect())
                    .unwrap_or_default();
                sources.sort();
                Ok((
                    StoredEncounter {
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
                    },
                    sources,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// How many fights are on file for this character.
    pub fn count(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM encounters WHERE character = ?1 AND server = ?2",
            params![self.character, self.server],
            |r| r.get(0),
        )?)
    }
}
