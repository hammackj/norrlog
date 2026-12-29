//! Opening a database at the current schema: migrations, added columns, and
//! the repair older fights need.

use super::*;

impl Store {
    /// Have every log read once more, once, when `log_extras` is new: the
    /// logs already marked read have no row there, and catch-up skips a log
    /// whose mark holds. Taken before `migrate` creates the table. Likewise
    /// when a row predates a field the routes now read.
    pub(super) fn reread_for_extras(&mut self) -> Result<()> {
        let present: bool = self
            .conn
            .prepare(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'log_extras'",
            )?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        let sources: bool = self
            .conn
            .prepare(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'sources'",
            )?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        // Rows written before they carried the lockouts, or the bestiary,
        // or a crawl's kills and experience, are as good as missing.
        let stale = present
            && self
                .conn
                .prepare(
                    "SELECT COUNT(*) FROM log_extras WHERE data NOT LIKE '%\"bestiary\":%'
                     OR (data LIKE '%\"crawls\":[{%' AND data NOT LIKE '%\"rare_kills\":%')",
                )?
                .query_row([], |r| r.get::<_, i64>(0))?
                > 0;
        if sources && (!present || stale) {
            self.conn.execute_batch("UPDATE sources SET bytes = 0")?;
        }
        Ok(())
    }

    /// Add the identity and fingerprint of what was read to `sources`, once.
    /// Rows from before have neither, so each log is read once more, as the
    /// only way to know a size-only mark was about the file there now.
    ///
    /// Each column is looked for and added on its own, in one transaction.
    /// The three used to be added outside one, and only `print` looked for:
    /// an upgrade cut off after the first left `ident_dev` there, and every
    /// open after failed adding it again and ran without history.
    pub(super) fn add_source_identity(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        for column in ["ident_dev", "ident_ino", "print"] {
            let present: bool = tx.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('sources') WHERE name = ?1",
                [column],
                |r| r.get::<_, i64>(0),
            )? > 0;
            if !present {
                tx.execute_batch(&format!("ALTER TABLE sources ADD COLUMN {column} INTEGER"))?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Add the encounter difficulty column, once.
    ///
    /// `CREATE TABLE IF NOT EXISTS` cannot widen a table that already exists,
    /// so a database written before encounters carried a tier needs the column
    /// added. Existing rows default to 0 and are corrected on the next flush,
    /// which re-derives the tier from the zone and REPLACEs the row.
    pub(super) fn add_encounter_difficulty(&mut self) -> Result<()> {
        let present: bool = self
            .conn
            .prepare(
                "SELECT COUNT(*) FROM pragma_table_info('encounters') WHERE name='difficulty'",
            )?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if !present {
            self.conn.execute_batch(
                "ALTER TABLE encounters ADD COLUMN difficulty INTEGER NOT NULL DEFAULT 0",
            )?;
        }
        Ok(())
    }

    /// Which logs each stored fight was read from, once: the table, and a
    /// claim of unknown source (`''`) for every fight already stored, which
    /// no replay deletes. See `Store::replace_encounters`.
    pub(super) fn add_encounter_sources(&mut self) -> Result<()> {
        let present: bool = self
            .conn
            .prepare(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name = 'encounter_sources'",
            )?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if !present {
            self.conn.execute_batch(
                "BEGIN;
                 CREATE TABLE encounter_sources (
                     character TEXT NOT NULL, server TEXT NOT NULL,
                     start INTEGER NOT NULL, title TEXT NOT NULL,
                     source TEXT NOT NULL,
                     PRIMARY KEY (character, server, start, title, source)
                 );
                 CREATE INDEX encounter_sources_by_source
                     ON encounter_sources(character, server, source, start);
                 INSERT INTO encounter_sources
                     SELECT character, server, start, title, '' FROM encounters;
                 COMMIT;",
            )?;
        }
        Ok(())
    }

    /// Give each fight's claim the reading of the fight its log gave, once.
    ///
    /// A fight two logs hold was stored as whichever was read last, so a
    /// shortened copy read after the full log cut the fight to the copy's
    /// figures. Each claim now keeps its own reading and the stored fight is
    /// the fullest of them; see [`super::settle_encounters`]. A claim from
    /// before has no reading of its own, and is given the fight as stored,
    /// the only reading there is of it. The columns are null for a claim
    /// with no reading, which is never chosen.
    pub(super) fn add_claim_readings(&mut self) -> Result<()> {
        let present: bool = self
            .conn
            .prepare(
                "SELECT COUNT(*) FROM pragma_table_info('encounter_sources')
                 WHERE name = 'total_damage'",
            )?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if !present {
            self.conn.execute_batch(
                "BEGIN;
                 ALTER TABLE encounter_sources ADD COLUMN \"end\" INTEGER;
                 ALTER TABLE encounter_sources ADD COLUMN zone TEXT;
                 ALTER TABLE encounter_sources ADD COLUMN duration INTEGER;
                 ALTER TABLE encounter_sources ADD COLUMN your_damage INTEGER;
                 ALTER TABLE encounter_sources ADD COLUMN your_dps REAL;
                 ALTER TABLE encounter_sources ADD COLUMN total_damage INTEGER;
                 ALTER TABLE encounter_sources ADD COLUMN kills INTEGER;
                 ALTER TABLE encounter_sources ADD COLUMN deaths INTEGER;
                 ALTER TABLE encounter_sources ADD COLUMN build TEXT;
                 ALTER TABLE encounter_sources ADD COLUMN difficulty INTEGER;
                 UPDATE encounter_sources AS s
                    SET \"end\" = e.\"end\", zone = e.zone, duration = e.duration,
                        your_damage = e.your_damage, your_dps = e.your_dps,
                        total_damage = e.total_damage, kills = e.kills,
                        deaths = e.deaths, build = e.build, difficulty = e.difficulty
                   FROM encounters AS e
                  WHERE e.character = s.character AND e.server = s.server
                    AND e.start = s.start AND e.title = s.title;
                 COMMIT;",
            )?;
        }
        Ok(())
    }

    /// Whether opening this history will change a fight already on file, or
    /// a log's claim on one: filed under a rule announcement rather than a
    /// place.
    pub(super) fn repairs_pending(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM encounters WHERE {})
                     OR EXISTS(SELECT 1 FROM encounter_sources WHERE {})",
                notice_sql("zone"),
                notice_sql("zone")
            ),
            [],
            |r| r.get(0),
        )?)
    }

    /// A copy of the history beside it, taken once before a repair deletes
    /// anything: `history.db.before-repair-<unix seconds>`. The repairs only
    /// remove what they can prove is a duplicate, but a deleted row cannot
    /// be read back, and this is somebody's whole history.
    pub(super) fn back_up_before_repair(&self, path: &Path) -> Result<()> {
        self.back_up(path, "before-repair")
    }

    /// Copy the database to `path` with `.<why>-<time>` added.
    pub(super) fn back_up(&self, path: &Path, why: &str) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let name = format!(
            "{}.{why}-{now}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("history.db")
        );
        let to = path.with_file_name(name);
        self.conn
            .execute("VACUUM INTO ?1", params![to.to_string_lossy()])?;
        eprintln!(
            "[norrlogd] changing history ({why}); a copy from before is at {}",
            to.display()
        );
        Ok(())
    }

    /// Take the client's rule announcements back out of the fights on file.
    ///
    /// "You have entered an area where Bind Affinity is allowed." was once
    /// read as entering a zone called "an area where Bind Affinity is
    /// allowed", so history written then files fights under a place that
    /// does not exist. The parser no longer does that (`ZoneRuleNotice`);
    /// this repairs what it left behind, and runs on every open because it
    /// costs one scan and finds nothing once the history is clean.
    ///
    /// Fights carry no log path, so each is judged alone: one that a fight
    /// in a real zone overlaps is a duplicate, and the rest lose the zone,
    /// which every reader shows as an unknown place.
    ///
    /// Each log's claim on a fight keeps its own reading, zone and all, and
    /// a later read settling the same span stores the fight from those, so
    /// the claims are repaired with the fights: those on a deleted fight go
    /// with it, and the rest lose the zone too. Repairing the fights alone
    /// let the next read put the duplicate and the notice back.
    pub(super) fn repair_rule_notice_zones(&mut self) -> Result<()> {
        let notice = notice_sql;
        let tx = self.conn.transaction()?;
        tx.execute(
            &format!(
                "DELETE FROM encounters WHERE {} AND EXISTS(
                     SELECT 1 FROM encounters o
                     WHERE o.character = encounters.character
                       AND o.server = encounters.server
                       AND o.start <= encounters.end AND o.end >= encounters.start
                       AND o.zone <> '' AND NOT {})",
                notice("zone"),
                notice("o.zone")
            ),
            [],
        )?;
        tx.execute(
            &format!(
                "DELETE FROM encounter_sources WHERE {} AND NOT EXISTS(
                     SELECT 1 FROM encounters e
                     WHERE e.character = encounter_sources.character
                       AND e.server = encounter_sources.server
                       AND e.start = encounter_sources.start
                       AND e.title = encounter_sources.title)",
                notice("zone")
            ),
            [],
        )?;
        for table in ["encounters", "encounter_sources"] {
            tx.execute(
                &format!(
                    "UPDATE OR IGNORE {table} SET zone = '' WHERE {}",
                    notice("zone")
                ),
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Add character and server to the fights, once.
    ///
    /// Existing rows predate the distinction and can only have come from the
    /// log in front of us, so they are backfilled with the current identity.
    /// SQLite cannot alter a primary key in place, so the table is rebuilt;
    /// `INSERT OR IGNORE` into the new shape keeps that safe to re-run.
    pub(super) fn add_identity_columns(&mut self) -> Result<()> {
        let already: bool = self
            .conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('encounters') WHERE name='character'")?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if already {
            return Ok(());
        }

        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "
            CREATE TABLE encounters_v2 (
                character TEXT NOT NULL, server TEXT NOT NULL,
                start INTEGER NOT NULL, end INTEGER NOT NULL, title TEXT NOT NULL,
                zone TEXT NOT NULL DEFAULT '', duration INTEGER NOT NULL DEFAULT 0,
                your_damage INTEGER NOT NULL DEFAULT 0, your_dps REAL NOT NULL DEFAULT 0,
                total_damage INTEGER NOT NULL DEFAULT 0, kills INTEGER NOT NULL DEFAULT 0,
                deaths INTEGER NOT NULL DEFAULT 0, build TEXT NOT NULL DEFAULT '',
                difficulty INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (character, server, start, title)
            );
            ",
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO encounters_v2
             SELECT ?1, ?2, start, end, title, zone, duration, your_damage, your_dps,
                    total_damage, kills, deaths, build, difficulty FROM encounters",
            params![c, sv],
        )?;
        tx.execute_batch(
            "
            DROP TABLE encounters;   ALTER TABLE encounters_v2   RENAME TO encounters;
            CREATE INDEX IF NOT EXISTS encounters_who ON encounters(character, server);
            ",
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(include_str!("schema.sql"))?;
        Ok(())
    }
}
