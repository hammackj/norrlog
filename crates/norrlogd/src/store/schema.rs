//! Opening a database at the current schema: migrations, added columns, and
//! the one-time repairs and re-reads that older rows need.

use super::*;

impl Store {
    /// Have every log with drops on file read again from its start, once.
    ///
    /// `put_drops` used to replace rows only under the same key, and the key
    /// is how the item and creature are spelled. A fold that respelled them
    /// left the old rows beside the new: Tharn's log held 35,965 loots on file
    /// against the 22,817 lines in it. `put_drops` now clears a log's rows
    /// before writing, but only a whole read calls it, and a log that is not
    /// followed is read again only when it grows. Zeroing the watermark makes
    /// the next catch-up sweep read it whole; the followed log is read whole
    /// at every start anyway. Nothing is deleted here, and a log that no
    /// longer exists keeps what it has.
    pub(super) fn reread_logs_with_drops_once(&mut self) -> Result<()> {
        self.reread_once(
            "reread-logs-with-drops",
            "item_drops",
            "to recount their drops",
        )
    }

    /// The same, for the bestiary, which had the same flaw: every log with
    /// creatures on file is read again from its start, once.
    ///
    /// The live history held 2,755 creatures twice within one log, "leaf
    /// drake" beside "a leaf drake", from builds before the name kept its
    /// article. The merge folds the two into one creature and adds their
    /// kills, so each such creature showed twice its kills.
    /// Read again every log that filed something under a notice, once.
    ///
    /// The repair below can only drop a notice's rows or blank their zone:
    /// nothing in the database says where a stretch filed under "the Drunken
    /// Monkey stance adequately" really was, nor that a fight cut in two by
    /// it was one fight. The log says both, and the parser now reads it
    /// right, so the logs it touched are read again from the start. It runs
    /// before the repair, which removes the evidence of which logs they were.
    pub(super) fn reread_logs_with_notice_zones_once(&mut self) -> Result<()> {
        const NAME: &str = "reread-logs-with-notice-zones";
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS store_repairs (
                name TEXT PRIMARY KEY,
                at   INTEGER NOT NULL
            )",
        )?;
        let done: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM store_repairs WHERE name = ?1)",
            [NAME],
            |r| r.get(0),
        )?;
        if !done {
            let touched = [
                "npc_profiles",
                "item_drop_places",
                "forage",
                "markers",
                "faction_hits",
            ]
            .iter()
            .map(|t| format!("SELECT source FROM {t} WHERE {}", notice_sql("zone")))
            .collect::<Vec<_>>()
            .join(" UNION ");
            let n = tx.execute(
                &format!("UPDATE sources SET bytes = 0 WHERE bytes > 0 AND path IN ({touched})"),
                [],
            )?;
            if n > 0 {
                eprintln!(
                    "[norrlogd] {n} log(s) will be read again: a line that is not a zone \
                     was taken for one"
                );
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            tx.execute(
                "INSERT INTO store_repairs (name, at) VALUES (?1, ?2)",
                params![NAME, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn reread_logs_with_creatures_once(&mut self) -> Result<()> {
        self.reread_once(
            "reread-logs-with-creatures",
            "npc_profiles",
            "to recount their creatures",
        )
    }

    /// Zero the watermark of every log with rows in `table`, the first time
    /// this repair is seen and never again.
    pub(super) fn reread_once(&mut self, name: &str, table: &str, why: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS store_repairs (
                name TEXT PRIMARY KEY,
                at   INTEGER NOT NULL
            )",
        )?;
        let done: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM store_repairs WHERE name = ?1)",
            [name],
            |r| r.get(0),
        )?;
        if !done {
            let n = tx.execute(
                &format!(
                    "UPDATE sources SET bytes = 0
                     WHERE bytes > 0 AND path IN (SELECT DISTINCT source FROM {table})"
                ),
                [],
            )?;
            if n > 0 {
                eprintln!("[norrlogd] {n} log(s) will be read again {why}");
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            tx.execute(
                "INSERT INTO store_repairs (name, at) VALUES (?1, ?2)",
                params![name, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Put the game in the AA table, once.
    ///
    /// `aa_purchases` was the last per-character table with no game on it,
    /// and the only history table eqdb-export could not filter by game --
    /// not because the query forgot to, but because there was no column to
    /// filter on. One history holding a Legends character and an EverQuest
    /// one therefore published both games' AA purchases to whichever site
    /// asked.
    ///
    /// # Existing rows are not stamped with the current game
    ///
    /// `add_identity_columns` could backfill character and server from the
    /// log in front of it, because back then the table could only hold that
    /// log's rows. This one cannot: by the time a database needs this
    /// migration it provably holds several characters on several servers,
    /// and stamping them all with whichever log happens to be open is the
    /// precise inference that caused the bug.
    ///
    /// So the game is *looked up* instead. The tables that already carry it
    /// are keyed by character and server too, so a purchase by Tharn on
    /// freeport takes the game from Tharn-on-freeport's own drops and kills.
    /// Where those agree on exactly one game, that is evidence rather than a
    /// guess. Where they say nothing, or disagree, the row keeps an empty
    /// game: it is then skipped by anything filtering on one -- and comes
    /// back correctly stamped the next time its log is parsed, since every
    /// row here is re-derived from the log on each parse.
    pub(super) fn add_aa_game(&mut self) -> Result<()> {
        let already: bool = self
            .conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('aa_purchases') WHERE name='game'")?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if already {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "
            CREATE TABLE aa_purchases_v3 (
                game TEXT NOT NULL DEFAULT '',
                character TEXT NOT NULL, server TEXT NOT NULL,
                ability TEXT NOT NULL, rank INTEGER NOT NULL,
                spent INTEGER NOT NULL DEFAULT 0, at INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (game, character, server, ability, rank)
            );
            ",
        )?;
        // One row per (character, server) that some game-carrying table can
        // speak for, and only where it speaks with one voice.
        tx.execute_batch(
            "
            CREATE TEMP TABLE aa_game_evidence AS
            SELECT character, server, MIN(game) AS game
            FROM (
                SELECT DISTINCT character, server, game FROM item_drops
                UNION SELECT DISTINCT character, server, game FROM npc_kills
                UNION SELECT DISTINCT character, server, game FROM npc_profiles
            )
            WHERE game <> ''
            GROUP BY lower(character), lower(server)
            HAVING COUNT(DISTINCT game) = 1;
            ",
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO aa_purchases_v3
                 (game, character, server, ability, rank, spent, at)
             SELECT COALESCE(
                        (SELECT e.game FROM aa_game_evidence e
                         WHERE lower(e.character) = lower(p.character)
                           AND lower(e.server) = lower(p.server)),
                        ''),
                    p.character, p.server, p.ability, p.rank, p.spent, p.at
             FROM aa_purchases p",
            [],
        )?;
        tx.execute_batch(
            "
            DROP TABLE aa_purchases;
            ALTER TABLE aa_purchases_v3 RENAME TO aa_purchases;
            DROP TABLE aa_game_evidence;
            ",
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Add the identity and fingerprint of what was read to `sources`, once.
    /// Rows from before have neither, so each log is read once more, as the
    /// only way to know a size-only mark was about the file there now.
    pub(super) fn add_source_identity(&mut self) -> Result<()> {
        let present: bool = self
            .conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('sources') WHERE name='print'")?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if !present {
            self.conn.execute_batch(
                "ALTER TABLE sources ADD COLUMN ident_dev INTEGER;
                 ALTER TABLE sources ADD COLUMN ident_ino INTEGER;
                 ALTER TABLE sources ADD COLUMN print INTEGER;",
            )?;
        }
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

    /// Add the vendor quote counter, once.
    ///
    /// Existing rows predate price quotes and can only have come from actual
    /// purchases, so a default of 0 is not a placeholder — it is the true
    /// count for every row already there.
    pub(super) fn add_vendor_quoted(&mut self) -> Result<()> {
        let present: bool = self
            .conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('item_vendors') WHERE name='quoted'")?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if !present {
            self.conn.execute_batch(
                "ALTER TABLE item_vendors ADD COLUMN quoted INTEGER NOT NULL DEFAULT 0",
            )?;
        }
        Ok(())
    }

    /// Add the left-behind counter to drop sightings, once.
    ///
    /// Existing rows predate the parser reading "--You left ... on ...--" at
    /// all, so nothing was ever counted for them and a default of 0 is the
    /// truth about those rows rather than a placeholder. They fill in as logs
    /// are re-read.
    pub(super) fn add_drops_left_behind(&mut self) -> Result<()> {
        let present: bool = self
            .conn
            .prepare(
                "SELECT COUNT(*) FROM pragma_table_info('item_drops') WHERE name='left_behind'",
            )?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if !present {
            self.conn.execute_batch(
                "ALTER TABLE item_drops ADD COLUMN left_behind INTEGER NOT NULL DEFAULT 0",
            )?;
        }
        Ok(())
    }

    /// Whether opening this history will change anything already on file:
    /// a place that is a rule announcement, or a graded drop counted twice.
    pub(super) fn repairs_pending(&self) -> Result<bool> {
        let notice = notice_sql;
        let mut checks: Vec<String> = [
            "npc_profiles",
            "npc_melee",
            "npc_health_samples",
            "item_drop_places",
            "forage",
            "markers",
            "faction_hits",
            "encounters",
            "boss_kills",
            "spots",
            "map_zones",
        ]
        .iter()
        .map(|t| format!("SELECT 1 FROM {t} WHERE {}", notice("zone")))
        .collect();
        for t in ["item_drops", "levels"] {
            checks.push(format!("SELECT 1 FROM {t} WHERE {ZONES_MAY_HOLD_NOTICE}"));
        }
        for q in &checks {
            if self
                .conn
                .query_row(&format!("SELECT EXISTS({q})"), [], |r| r.get(0))?
            {
                return Ok(true);
            }
        }
        Ok(!self.graded_duplicates()?.is_empty())
    }

    /// A copy of the history beside it, taken once before a repair deletes
    /// anything: `history.db.before-repair-<unix seconds>`. The repairs only
    /// remove what they can prove is a duplicate, but a deleted row cannot
    /// be read back, and this is somebody's whole history.
    pub(super) fn back_up_before_repair(&self, path: &Path) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let name = format!(
            "{}.before-repair-{now}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("history.db")
        );
        let to = path.with_file_name(name);
        self.conn
            .execute("VACUUM INTO ?1", params![to.to_string_lossy()])?;
        eprintln!(
            "[norrlogd] repairing history; a copy from before is at {}",
            to.display()
        );
        Ok(())
    }

    /// The logs whose `group` rows are the old inference, not the client's.
    ///
    /// Before f93d9a6 a tier with no mode on it (`Nagafen's Lair 2`) was
    /// read as a group instance, because no log on file had ever written
    /// `- Group`. The client does write it, so an unmarked tier is now an
    /// instance -- but history written before then still files those kills,
    /// swings and health samples under `group`, a mode the player was never
    /// in, and once the same log was read again it has them twice: under
    /// `group` from the first read and `instance` from the second.
    ///
    /// Whether a log's `group` rows are inference is a fact about the log:
    /// one that never says `- Group` cannot have produced a real one. So each
    /// log with `group` rows is read once, for that, and the answer kept in
    /// `group_mode_checked`. A log that does say it is left alone, inferred
    /// and real rows being indistinguishable there; so is a log that is no
    /// longer on disk, until it is.
    pub(super) fn inferred_group_sources(&self) -> Result<Vec<String>> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS group_mode_checked (
                source TEXT PRIMARY KEY,
                marked INTEGER NOT NULL
            )",
        )?;
        let candidates: Vec<String> = {
            let mut st = self.conn.prepare(
                "SELECT DISTINCT source FROM (
                    SELECT source FROM npc_profiles WHERE mode = 'group'
                    UNION SELECT source FROM npc_melee WHERE mode = 'group'
                    UNION SELECT source FROM npc_health_samples WHERE mode = 'group'
                    UNION SELECT source FROM item_drop_places WHERE mode = 'group'
                 ) WHERE source NOT IN (SELECT source FROM group_mode_checked)",
            )?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut out = Vec::new();
        for source in candidates {
            let Some(marked) = log_marks_group(Path::new(&source)) else {
                continue;
            };
            if marked {
                self.conn.execute(
                    "INSERT OR REPLACE INTO group_mode_checked (source, marked) VALUES (?1, 1)",
                    params![source],
                )?;
            } else {
                out.push(source);
            }
        }
        Ok(out)
    }

    /// Refile the inferred `group` rows of these logs as `instance`.
    ///
    /// A row with no `instance` twin is the only record of what it counts
    /// and is renamed. A row with one was read twice -- every twin in the
    /// histories on file has its sightings inside the twin's -- so it is not
    /// added in; the twin keeps the larger of each count instead, because a
    /// handful of first reads counted a kill or a swing more than the
    /// re-read, and a repair should not make a number smaller than the log
    /// once showed.
    pub(super) fn repair_inferred_group_mode(&mut self, sources: &[String]) -> Result<()> {
        if sources.is_empty() {
            return Ok(());
        }
        const ID: &str = "t.game = g.game AND t.character = g.character AND t.server = g.server \
             AND t.source = g.source AND t.zone = g.zone AND t.difficulty = g.difficulty \
             AND t.npc = g.npc AND t.mode = 'instance'";
        let tx = self.conn.transaction()?;
        for source in sources {
            tx.execute(
                &format!(
                    "UPDATE npc_profiles AS t SET
                        kills = MAX(t.kills, g.kills),
                        deaths_to_it = MAX(t.deaths_to_it, g.deaths_to_it),
                        max_hit = MAX(t.max_hit, g.max_hit),
                        first_seen = MIN(t.first_seen, g.first_seen),
                        last_seen = MAX(t.last_seen, g.last_seen)
                     FROM npc_profiles AS g
                     WHERE g.source = ?1 AND g.mode = 'group' AND {ID}"
                ),
                params![source],
            )?;
            // A melee row's counts belong together (hits and misses make the
            // swings), so the twin with more swings is kept whole.
            tx.execute(
                &format!(
                    "UPDATE npc_melee AS t SET
                        swings = g.swings, hits = g.hits, misses = g.misses,
                        avoided = g.avoided, damage = g.damage,
                        max_hit = MAX(t.max_hit, g.max_hit)
                     FROM npc_melee AS g
                     WHERE g.source = ?1 AND g.mode = 'group' AND {ID}
                       AND t.level = g.level AND t.stance = g.stance
                       AND g.swings > t.swings"
                ),
                params![source],
            )?;
            tx.execute(
                "UPDATE item_drop_places AS t SET
                    looted = MAX(t.looted, g.looted),
                    quantity = MAX(t.quantity, g.quantity)
                 FROM item_drop_places AS g
                 WHERE g.source = ?1 AND g.mode = 'group'
                   AND t.game = g.game AND t.character = g.character
                   AND t.server = g.server AND t.source = g.source
                   AND t.item = g.item AND t.npc = g.npc AND t.zone = g.zone
                   AND t.difficulty = g.difficulty AND t.mode = 'instance'",
                params![source],
            )?;
            // Health samples are keyed to the second and the hit points, so a
            // twin is the same sample and there is nothing to merge.
            for t in [
                "npc_profiles",
                "npc_melee",
                "npc_health_samples",
                "item_drop_places",
            ] {
                tx.execute(
                    &format!(
                        "UPDATE OR IGNORE {t} SET mode = 'instance' \
                         WHERE source = ?1 AND mode = 'group'"
                    ),
                    params![source],
                )?;
                // What is left had a twin, merged above.
                tx.execute(
                    &format!("DELETE FROM {t} WHERE source = ?1 AND mode = 'group'"),
                    params![source],
                )?;
            }
            tx.execute(
                "INSERT OR REPLACE INTO group_mode_checked (source, marked) VALUES (?1, 0)",
                params![source],
            )?;
        }
        tx.commit()?;
        eprintln!(
            "[norrlogd] refiled the inferred group rows of {} log(s) as instance",
            sources.len()
        );
        Ok(())
    }

    /// Take the client's rule announcements back out of the places on file.
    ///
    /// "You have entered an area where Bind Affinity is allowed." was once
    /// read as entering a zone called "an area where Bind Affinity is
    /// allowed", so history written then files kills, drops and fights under
    /// a place that does not exist. The parser no longer does that
    /// (`ZoneRuleNotice`); this repairs what it left behind, and runs on
    /// every open because it costs one indexed-free scan and finds nothing
    /// once the history is clean.
    ///
    /// A log is read once, from a watermark, so a stretch filed under a
    /// notice is usually never read again. Whether it was decides the
    /// repair, per log and per notice:
    ///
    /// - **Read again since the fix:** the same creatures are on file again
    ///   under the real zone. A health sample, keyed to the second and the
    ///   hit points, filed twice proves it; failing that, every creature under
    ///   the notice having a real-zone row whose first and last sightings
    ///   span its own. The rows under the notice are duplicates and go.
    /// - **Not read again:** they are the only record, so they stay, under
    ///   the empty zone, which every reader shows as an unknown place.
    ///   Nothing says which zone it really was. Should a row with the empty
    ///   zone and the same key already exist, the notice row is dropped
    ///   rather than summed into it -- a creature already filed under no zone
    ///   in the same log, at the same mode and tier, which no history on
    ///   file has.
    ///
    /// Fights carry no log path, so each is judged alone: one that a fight
    /// in a real zone overlaps is a duplicate, and the rest lose the zone.
    /// Rows whose key leaves the zone out (`item_drops`, `spots`, `levels`)
    /// were rewritten in place by any re-read, so only their zone value needs
    /// cleaning.
    pub(super) fn repair_rule_notice_zones(&mut self) -> Result<()> {
        let notice = notice_sql;
        // Per-log tables with the zone in the key.
        const KEYED: &[&str] = &[
            "npc_profiles",
            "npc_melee",
            "npc_health_samples",
            "item_drop_places",
            "forage",
            "markers",
            "faction_hits",
        ];
        const LOG: &str = "game, character, server, source";

        let tx = self.conn.transaction()?;

        // Which (log, notice) stretches there are.
        let union = KEYED
            .iter()
            .map(|t| format!("SELECT {LOG}, zone FROM {t} WHERE {}", notice("zone")))
            .collect::<Vec<_>>()
            .join(" UNION ");
        let stretches: Vec<[String; 5]> = {
            let mut st = tx.prepare(&union)?;
            let rows = st.query_map([], |r| {
                Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?])
            })?;
            rows.collect::<std::result::Result<_, _>>()?
        };

        let same_log = "o.game = n.game AND o.character = n.character \
                        AND o.server = n.server AND o.source = n.source";
        let at = "n.game = ?1 AND n.character = ?2 AND n.server = ?3 \
                  AND n.source = ?4 AND n.zone = ?5";
        for key in &stretches {
            let p = rusqlite::params![key[0], key[1], key[2], key[3], key[4]];
            let sample_twice: bool = tx.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM npc_health_samples n WHERE {at} AND EXISTS(
                         SELECT 1 FROM npc_health_samples o WHERE {same_log}
                           AND o.mode = n.mode AND o.difficulty = n.difficulty
                           AND o.npc = n.npc AND o.at = n.at AND o.hp = n.hp
                           AND NOT {}))",
                    notice("o.zone")
                ),
                p,
                |r| r.get(0),
            )?;
            let (creatures, spanned): (i64, i64) = tx.query_row(
                &format!(
                    "SELECT COUNT(*), COALESCE(SUM(EXISTS(
                         SELECT 1 FROM npc_profiles o WHERE {same_log}
                           AND o.npc = n.npc AND NOT {}
                           AND o.first_seen <= n.first_seen
                           AND o.last_seen >= n.last_seen)), 0)
                     FROM npc_profiles n WHERE {at}",
                    notice("o.zone")
                ),
                p,
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let read_again = sample_twice || (creatures > 0 && spanned == creatures);
            let here = "game = ?1 AND character = ?2 AND server = ?3 \
                        AND source = ?4 AND zone = ?5";
            for t in KEYED {
                if !read_again {
                    tx.execute(
                        &format!("UPDATE OR IGNORE {t} SET zone = '' WHERE {here}"),
                        p,
                    )?;
                }
                // Read again: all of it. Not: only what collided with an
                // existing unknown-zone row and so could not be moved.
                tx.execute(&format!("DELETE FROM {t} WHERE {here}"), p)?;
            }
        }

        // Fights.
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
                "UPDATE OR IGNORE encounters SET zone = '' WHERE {}",
                notice("zone")
            ),
            [],
        )?;
        tx.execute(
            &format!("UPDATE boss_kills SET zone = '' WHERE {}", notice("zone")),
            [],
        )?;
        tx.execute(
            &format!(
                "UPDATE spots SET zone = '', zone_short = '' WHERE {}",
                notice("zone")
            ),
            [],
        )?;
        tx.execute(
            &format!("DELETE FROM map_zones WHERE {}", notice("zone")),
            [],
        )?;

        // Sets of places, `|`-joined in item_drops and a JSON list in levels.
        let drops: Vec<(i64, String)> = {
            let mut st = tx.prepare(&format!(
                "SELECT rowid, zones FROM item_drops WHERE {ZONES_MAY_HOLD_NOTICE}"
            ))?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        for (id, zones) in drops {
            let kept: Vec<&str> = zones
                .split('|')
                .filter(|z| !norrlog_core::zone::is_rule_notice(z))
                .collect();
            if kept.len() != zones.split('|').count() {
                tx.execute(
                    "UPDATE item_drops SET zones = ?1 WHERE rowid = ?2",
                    rusqlite::params![kept.join("|"), id],
                )?;
            }
        }
        let levels: Vec<(i64, String)> = {
            let mut st = tx.prepare(&format!(
                "SELECT rowid, zones FROM levels WHERE {ZONES_MAY_HOLD_NOTICE}"
            ))?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        for (id, zones) in levels {
            let Ok(list) = serde_json::from_str::<Vec<String>>(&zones) else {
                continue;
            };
            let kept: Vec<&String> = list
                .iter()
                .filter(|z| !norrlog_core::zone::is_rule_notice(z))
                .collect();
            if kept.len() != list.len() {
                tx.execute(
                    "UPDATE levels SET zones = ?1 WHERE rowid = ?2",
                    rusqlite::params![serde_json::to_string(&kept)?, id],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Delete drop rows still filed under a graded name that a later read of
    /// the same log has counted again under the item's own name.
    ///
    /// Before f24fa31 a drop was keyed on the roll, `White Satin Gloves +1`,
    /// so a log read then left one row per grade. Since then the same log
    /// read again writes one row, `White Satin Gloves`, counting every grade
    /// -- and the graded rows, keyed differently, stay. `all_drops` folds
    /// names on the way out and sums both, so those loots counted twice.
    ///
    /// A graded row goes only when that is proved:
    ///
    /// - the same log has a row under the ungraded name with places behind it
    ///   in `item_drop_places`, which only code newer than the fold writes
    ///   (1e5fa68), so that row counts every grade it read; and
    /// - that row's first and last sightings span the graded row's, so the
    ///   read it came from covered those loots.
    ///
    /// Anything else stays: a graded row with no such twin is the only record
    /// of its loots, and the fold on the way out counts it once. Before the
    /// fold an ungraded row was a separate fact, the drops with no roll, and
    /// it has no places, so it is never mistaken for a twin.
    pub(super) fn drop_graded_duplicates(&mut self) -> Result<()> {
        let ids = self.graded_duplicates()?;
        let tx = self.conn.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM item_drops WHERE rowid = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The rows `drop_graded_duplicates` deletes, by rowid.
    pub(super) fn graded_duplicates(&self) -> Result<Vec<i64>> {
        let graded: Vec<(i64, [String; 6], i64, i64)> = {
            let mut st = self.conn.prepare(
                "SELECT rowid, game, character, server, source, item, npc, first_seen, last_seen
                 FROM item_drops WHERE item GLOB '*+[0-9]*'",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    [
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ],
                    r.get(7)?,
                    r.get(8)?,
                ))
            })?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut twin = self.conn.prepare(
            "SELECT EXISTS(SELECT 1 FROM item_drops d
                 WHERE d.game = ?1 AND d.character = ?2 AND d.server = ?3
                   AND d.source = ?4 AND lower(d.item) = lower(?5)
                   AND lower(d.npc) = lower(?6)
                   AND d.first_seen <= ?7 AND d.last_seen >= ?8
                   AND EXISTS(SELECT 1 FROM item_drop_places p
                       WHERE p.game = d.game AND p.character = d.character
                         AND p.server = d.server AND p.source = d.source
                         AND p.item = d.item AND p.npc = d.npc))",
        )?;
        let mut out = Vec::new();
        for (id, [game, character, server, source, item, npc], first, last) in graded {
            let (base, Some(_)) = norrlog_core::drops::split_grade(&item) else {
                continue;
            };
            let found: bool = twin.query_row(
                params![game, character, server, source, base, npc, first, last],
                |r| r.get(0),
            )?;
            if found {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Add the creature body type to the bestiary, once.
    ///
    /// Existing rows predate the evidence entirely, and the empty default says
    /// exactly the right thing about them: nothing has been proved. They fill
    /// in on their own as logs are re-read.
    pub(super) fn add_npc_kind(&mut self) -> Result<()> {
        let present: bool = self
            .conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('npc_profiles') WHERE name='kind'")?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if !present {
            self.conn.execute_batch(
                "ALTER TABLE npc_profiles ADD COLUMN kind TEXT NOT NULL DEFAULT ''",
            )?;
        }
        Ok(())
    }

    /// Add character and server to the per-character tables, once.
    ///
    /// Existing rows predate the distinction and can only have come from the
    /// log in front of us, so they are backfilled with the current identity.
    /// SQLite cannot alter a primary key in place, so each table is rebuilt;
    /// `INSERT OR IGNORE` into the new shape keeps that safe to re-run.
    pub(super) fn add_identity_columns(&mut self) -> Result<()> {
        let already: bool = self
            .conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('boss_kills') WHERE name='character'")?
            .query_row([], |r| r.get::<_, i64>(0))?
            > 0;
        if already {
            return Ok(());
        }

        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "
            CREATE TABLE boss_kills_v2 (
                character TEXT NOT NULL, server TEXT NOT NULL,
                timestamp INTEGER NOT NULL, boss TEXT NOT NULL,
                difficulty INTEGER NOT NULL, zone TEXT NOT NULL DEFAULT '',
                solo INTEGER NOT NULL DEFAULT 0, build TEXT NOT NULL DEFAULT '',
                duration INTEGER NOT NULL DEFAULT 0,
                your_damage INTEGER NOT NULL DEFAULT 0,
                your_dps REAL NOT NULL DEFAULT 0,
                PRIMARY KEY (character, server, timestamp, boss)
            );
            CREATE TABLE encounters_v2 (
                character TEXT NOT NULL, server TEXT NOT NULL,
                start INTEGER NOT NULL, end INTEGER NOT NULL, title TEXT NOT NULL,
                zone TEXT NOT NULL DEFAULT '', duration INTEGER NOT NULL DEFAULT 0,
                your_damage INTEGER NOT NULL DEFAULT 0, your_dps REAL NOT NULL DEFAULT 0,
                total_damage INTEGER NOT NULL DEFAULT 0, kills INTEGER NOT NULL DEFAULT 0,
                deaths INTEGER NOT NULL DEFAULT 0, build TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (character, server, start, title)
            );
            CREATE TABLE levels_v2 (
                character TEXT NOT NULL, server TEXT NOT NULL,
                level INTEGER NOT NULL, started INTEGER NOT NULL,
                ended INTEGER NOT NULL DEFAULT 0, seconds INTEGER NOT NULL DEFAULT 0,
                kills INTEGER NOT NULL DEFAULT 0, percent REAL NOT NULL DEFAULT 0,
                build TEXT NOT NULL DEFAULT '', zones TEXT NOT NULL DEFAULT '[]',
                PRIMARY KEY (character, server, level, started)
            );
            CREATE TABLE aa_purchases_v2 (
                character TEXT NOT NULL, server TEXT NOT NULL,
                ability TEXT NOT NULL, rank INTEGER NOT NULL,
                spent INTEGER NOT NULL DEFAULT 0, at INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (character, server, ability, rank)
            );
            CREATE TABLE sky_turnins_v2 (
                character TEXT NOT NULL, server TEXT NOT NULL,
                quest TEXT NOT NULL, at INTEGER NOT NULL,
                PRIMARY KEY (character, server, quest, at)
            );
            ",
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO boss_kills_v2
             SELECT ?1, ?2, timestamp, boss, difficulty, zone, solo, build, duration,
                    your_damage, your_dps FROM boss_kills",
            params![c, sv],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO encounters_v2
             SELECT ?1, ?2, start, end, title, zone, duration, your_damage, your_dps,
                    total_damage, kills, deaths, build FROM encounters",
            params![c, sv],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO levels_v2
             SELECT ?1, ?2, level, started, ended, seconds, kills, percent, build, zones
             FROM levels",
            params![c, sv],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO aa_purchases_v2
             SELECT ?1, ?2, ability, rank, spent, at FROM aa_purchases",
            params![c, sv],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO sky_turnins_v2 SELECT ?1, ?2, quest, at FROM sky_turnins",
            params![c, sv],
        )?;
        tx.execute_batch(
            "
            DROP TABLE boss_kills;   ALTER TABLE boss_kills_v2   RENAME TO boss_kills;
            DROP TABLE encounters;   ALTER TABLE encounters_v2   RENAME TO encounters;
            DROP TABLE levels;       ALTER TABLE levels_v2       RENAME TO levels;
            DROP TABLE aa_purchases; ALTER TABLE aa_purchases_v2 RENAME TO aa_purchases;
            DROP TABLE sky_turnins;  ALTER TABLE sky_turnins_v2  RENAME TO sky_turnins;
            CREATE INDEX IF NOT EXISTS boss_kills_who ON boss_kills(character, server);
            CREATE INDEX IF NOT EXISTS encounters_who ON encounters(character, server);
            ",
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS boss_kills (
                timestamp   INTEGER NOT NULL,
                boss        TEXT    NOT NULL,
                difficulty  INTEGER NOT NULL,
                zone        TEXT    NOT NULL DEFAULT '',
                solo        INTEGER NOT NULL DEFAULT 0,
                build       TEXT    NOT NULL DEFAULT '',
                duration    INTEGER NOT NULL DEFAULT 0,
                your_damage INTEGER NOT NULL DEFAULT 0,
                your_dps    REAL    NOT NULL DEFAULT 0,
                PRIMARY KEY (timestamp, boss)
            );
            CREATE INDEX IF NOT EXISTS boss_kills_boss ON boss_kills(boss);
            CREATE INDEX IF NOT EXISTS boss_kills_build ON boss_kills(build);

            CREATE TABLE IF NOT EXISTS encounters (
                start        INTEGER NOT NULL,
                end          INTEGER NOT NULL,
                title        TEXT    NOT NULL,
                zone         TEXT    NOT NULL DEFAULT '',
                duration     INTEGER NOT NULL DEFAULT 0,
                your_damage  INTEGER NOT NULL DEFAULT 0,
                your_dps     REAL    NOT NULL DEFAULT 0,
                total_damage INTEGER NOT NULL DEFAULT 0,
                kills        INTEGER NOT NULL DEFAULT 0,
                deaths       INTEGER NOT NULL DEFAULT 0,
                build        TEXT    NOT NULL DEFAULT '',
                difficulty   INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (start, title)
            );
            CREATE INDEX IF NOT EXISTS encounters_title ON encounters(title);

            CREATE TABLE IF NOT EXISTS levels (
                level   INTEGER NOT NULL,
                started INTEGER NOT NULL,
                ended   INTEGER NOT NULL DEFAULT 0,
                seconds INTEGER NOT NULL DEFAULT 0,
                kills   INTEGER NOT NULL DEFAULT 0,
                percent REAL    NOT NULL DEFAULT 0,
                build   TEXT    NOT NULL DEFAULT '',
                zones   TEXT    NOT NULL DEFAULT '[]',
                PRIMARY KEY (level, started)
            );

            CREATE TABLE IF NOT EXISTS aa_purchases (
                ability TEXT    NOT NULL,
                rank    INTEGER NOT NULL,
                spent   INTEGER NOT NULL DEFAULT 0,
                at      INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (ability, rank)
            );

            -- Sky quest turn-ins. Keyed by quest and time so re-parsing a log
            -- is idempotent, and so the count survives the log rotating away.
            -- Spells the game handed over. Keyed by spell and time so that
            -- re-parsing a log is idempotent and so the record survives the
            -- log rotating away -- the same reason sky_turnins is keyed that
            -- way. The same spell can be granted twice: once on levelling and
            -- again after a change of invocation.
            CREATE TABLE IF NOT EXISTS spell_grants (
                character TEXT NOT NULL,
                server TEXT NOT NULL,
                spell TEXT NOT NULL,
                level INTEGER NOT NULL DEFAULT 0,
                at INTEGER NOT NULL DEFAULT 0,
                build TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (character, server, spell, at)
            );

            -- Levels the player entered by hand. Per character and server from
            -- the start: an alt's classes are their own.
            CREATE TABLE IF NOT EXISTS class_levels (
                character TEXT NOT NULL,
                server TEXT NOT NULL,
                class TEXT NOT NULL,
                level INTEGER NOT NULL,
                at INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (character, server, class)
            );
            -- Figures the player read off their own character sheet: the
            -- experience bar (xp_bar_*), in thousandths of a percent.
            CREATE TABLE IF NOT EXISTS stated_values (
                character TEXT NOT NULL,
                server TEXT NOT NULL,
                key TEXT NOT NULL,
                value INTEGER NOT NULL,
                at INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (character, server, key)
            );
            CREATE TABLE IF NOT EXISTS sky_turnins (
                quest TEXT    NOT NULL,
                at    INTEGER NOT NULL,
                PRIMARY KEY (quest, at)
            );

            -- Alert rules. JSON rather than columns: the trigger is
            -- a tagged union whose arms grow, and columns would have to be
            -- migrated every time one is added.
            --
            -- Deliberately not scoped to a character. An alert is a habit of
            -- the person playing — you want to hear about a charm break on
            -- every character that can charm, not to rebuild the rule set
            -- after each log switch.
            CREATE TABLE IF NOT EXISTS alerts (
                id      TEXT PRIMARY KEY,
                data    TEXT NOT NULL,
                updated INTEGER NOT NULL DEFAULT 0
            );

            -- What was seen dropping from what, and the kills behind it.
            --
            -- Keyed by the log it came from as well as the character, because
            -- these are running totals rather than events: a re-parse of one
            -- log REPLACEs that log's rows, while a second log adds its own.
            -- Summing across the rows is therefore correct however many times
            -- anything is re-read, which a single per-character total would
            -- not be.
            --
            -- `game` is part of the key, not a detail hung off it. The same
            -- creature in EverQuest and EverQuest Legends may not drop the
            -- same things, and data that cannot say which game it describes
            -- cannot be corrected later.
            CREATE TABLE IF NOT EXISTS item_drops (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                item      TEXT NOT NULL,
                npc       TEXT NOT NULL,
                zones     TEXT NOT NULL DEFAULT '',
                looted    INTEGER NOT NULL,
                -- Times seen on the corpse and left there. Same evidence
                -- about the creature, a different fact about you, so it is
                -- its own column rather than folded into `looted`.
                left_behind INTEGER NOT NULL DEFAULT 0,
                quantity  INTEGER NOT NULL,
                first_seen INTEGER NOT NULL,
                last_seen  INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, item, npc)
            );

            -- Where those loots happened, split out of the row above.
            --
            -- `item_drops.zones` is the *set* of places a pairing was seen in
            -- and `looted` is one count across all of them, which is not an
            -- attribution: a black wolf dropped 832 Chunk of Meat over three
            -- zones as a single number, and nothing on file could say which
            -- zone produced how many. The engine has always known -- the
            -- sighting carries `places` -- and this table is where that stops
            -- being thrown away on the way to disk.
            --
            -- Mode and difficulty are part of the key rather than columns on
            -- a zone, because `solo T1` and `instance T1` in one zone are
            -- different fights. `creatures` already keys kills that way and a
            -- drop breakdown that did not would not join to it.
            --
            -- A pairing with no rows here is *unknown*, not open-world at
            -- tier 0: rows written before this table existed have none, and
            -- the bundle omits an empty breakdown rather than inventing one.
            CREATE TABLE IF NOT EXISTS item_drop_places (
                game       TEXT NOT NULL,
                character  TEXT NOT NULL,
                server     TEXT NOT NULL,
                source     TEXT NOT NULL,
                item       TEXT NOT NULL,
                npc        TEXT NOT NULL,
                zone       TEXT NOT NULL,
                mode       TEXT NOT NULL,
                difficulty INTEGER NOT NULL,
                looted     INTEGER NOT NULL,
                quantity   INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, item, npc,
                             zone, mode, difficulty)
            );

            -- Kills per creature, the denominator behind a sighting count.
            -- Separate from item_drops because a creature that dropped
            -- nothing still has to be counted: it is evidence about
            -- everything it did *not* drop.
            CREATE TABLE IF NOT EXISTS npc_kills (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                npc       TEXT NOT NULL,
                kills     INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, npc)
            );

            -- The bestiary: one row per creature per log.
            --
            -- Keyed on the zone variant, not just the name, because that is
            -- what a creature *is* here — the same name at Awakened and at
            -- Refined has different health and different loot, and a table
            -- that cannot tell them apart can never be corrected into one
            -- that can. (npc_kills above predates this and is still keyed on
            -- the bare name; it pools tiers, and should follow.)
            --
            -- `source` is in the key for the usual reason: these are running
            -- totals, so re-parsing a log must replace its own rows while a
            -- second log adds to them.
            CREATE TABLE IF NOT EXISTS npc_profiles (
                game       TEXT NOT NULL,
                character  TEXT NOT NULL,
                server     TEXT NOT NULL,
                source     TEXT NOT NULL,
                zone       TEXT NOT NULL,
                mode       TEXT NOT NULL,
                difficulty INTEGER NOT NULL,
                npc        TEXT NOT NULL,
                kills        INTEGER NOT NULL,
                deaths_to_it INTEGER NOT NULL,
                max_hit      INTEGER NOT NULL,
                first_seen   INTEGER NOT NULL,
                last_seen    INTEGER NOT NULL,
                -- Body type, where a body-restricted spell has proved one.
                -- Empty for the great majority: it is only ever set by someone
                -- casting such a spell at this creature.
                kind         TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (game, character, server, source, zone, mode, difficulty, npc)
            );

            -- Melee, split by the pairing that produced it.
            --
            -- A hit rate is a fact about a creature swinging at one character,
            -- at one level, in one stance. Level and stance are in the key so
            -- that levelling up or switching stance opens a new row instead of
            -- quietly contaminating the old one — the same rule the in-memory
            -- bestiary follows, carried into storage.
            CREATE TABLE IF NOT EXISTS npc_melee (
                game       TEXT NOT NULL,
                character  TEXT NOT NULL,
                server     TEXT NOT NULL,
                source     TEXT NOT NULL,
                zone       TEXT NOT NULL,
                mode       TEXT NOT NULL,
                difficulty INTEGER NOT NULL,
                npc        TEXT NOT NULL,
                level      INTEGER NOT NULL,
                stance     TEXT NOT NULL,
                swings   INTEGER NOT NULL,
                hits     INTEGER NOT NULL,
                misses   INTEGER NOT NULL,
                avoided  INTEGER NOT NULL,
                damage   INTEGER NOT NULL,
                max_hit  INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, zone, mode, difficulty, npc,
                             level, stance)
            );

            -- What a creature cast, per spell: announced casts, direct hits
            -- and damage-over-time ticks, each counted apart. They are
            -- different events and are never summed (see NpcCast).
            CREATE TABLE IF NOT EXISTS npc_casts (
                game         TEXT NOT NULL,
                character    TEXT NOT NULL,
                server       TEXT NOT NULL,
                source       TEXT NOT NULL,
                zone         TEXT NOT NULL,
                mode         TEXT NOT NULL,
                difficulty   INTEGER NOT NULL,
                npc          TEXT NOT NULL,
                spell        TEXT NOT NULL,
                casts        INTEGER NOT NULL,
                hits         INTEGER NOT NULL,
                damage_total INTEGER NOT NULL,
                damage_min   INTEGER NOT NULL,
                damage_max   INTEGER NOT NULL,
                element      TEXT NOT NULL DEFAULT '',
                ticks        INTEGER NOT NULL,
                tick_damage  INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, zone, mode, difficulty, npc,
                             spell)
            );

            -- One row per death that measured anything.
            --
            -- The summary is deliberately *not* stored. A median cannot be
            -- merged with another log's median, so keeping min/median/max per
            -- log would make the combined figure unrecoverable; keeping the
            -- samples makes it exact. `at` is the kill's own timestamp, which
            -- both keys the row and lets any figure be traced back to the
            -- kills behind it. Two of a name dying in the same second having
            -- absorbed exactly the same damage would key alike and count
            -- once; a lost sample is the right way to lose that argument,
            -- since the alternative is a synthetic id that stops a re-parse
            -- from replacing its own rows.
            CREATE TABLE IF NOT EXISTS npc_health_samples (
                game       TEXT NOT NULL,
                character  TEXT NOT NULL,
                server     TEXT NOT NULL,
                source     TEXT NOT NULL,
                zone       TEXT NOT NULL,
                mode       TEXT NOT NULL,
                difficulty INTEGER NOT NULL,
                npc        TEXT NOT NULL,
                at         INTEGER NOT NULL,
                hp         INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, zone, mode, difficulty, npc,
                             at, hp)
            );

            -- What a merchant charged, and where they stand. The buying half
            -- of where an item comes from; item_drops is the killing half.
            --
            -- Per merchant, never blended: the same reagent costs different
            -- amounts from different vendors and at different factions, and
            -- an average would destroy the one fact worth keeping — which
            -- vendor is cheapest, and in which zone.
            --
            -- Keyed by log for the same reason as item_drops: these are
            -- running totals, so a re-parse must replace its own rows while a
            -- second log adds to them.
            CREATE TABLE IF NOT EXISTS item_vendors (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                item      TEXT NOT NULL,
                merchant  TEXT NOT NULL,
                zone      TEXT NOT NULL DEFAULT '',
                unit_copper INTEGER NOT NULL,
                bought      INTEGER NOT NULL,
                -- Times the merchant quoted the price without a sale. A
                -- price can be known from clicking an item in the shop
                -- window, which costs nothing; `bought` and `quoted` are the
                -- two ways the same number gets established.
                quoted      INTEGER NOT NULL DEFAULT 0,
                last_bought INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, item, merchant)
            );

            -- Which log files have been seen, purely so the UI can say what
            -- the history is built from. Never used to decide what to parse:
            -- that is what the natural keys are for.
            CREATE TABLE IF NOT EXISTS sources (
                path      TEXT PRIMARY KEY,
                last_seen INTEGER NOT NULL,
                bytes     INTEGER NOT NULL DEFAULT 0
            );

            -- ---- the record ------------------------------------------------
            --
            -- Six tables for what `crate::record` collects. They follow the
            -- same rule as `item_drops` above and for the same reason:
            -- `source` is in every key, so re-reading a log replaces that
            -- log's own rows while a second log adds to them. Summing across
            -- rows is therefore correct however many times anything is
            -- re-read, which a single running total would not be.

            -- Levels a creature has been seen conning at.
            --
            -- One row per level rather than a packed map, so a merge across
            -- logs is a SUM rather than a parse. `rare` and `raid` are facts
            -- about the creature and so repeat across its level rows; merge
            -- them with MAX.
            --
            -- A creature with no levels at all is written at level **-1**,
            -- with a count of zero, purely so its rare and raid marks
            -- survive. Minus one rather than zero because zero is a
            -- *representable* level -- `Event::Consider` carries a `u32` and
            -- the collector files whatever it is given -- and a sentinel that
            -- collides with a value the column can hold is a count silently
            -- dropped the first time the grammar changes. Today's grammar
            -- requires `(Lvl: N)`, so the placeholder is defensive and the
            -- rows it guards do not yet occur.
            -- What forage yielded, per zone, per log.
            --
            -- One row per (zone, item), plus one with an empty `item` for the
            -- attempts that yielded nothing. That row is not a placeholder to
            -- be skipped: it is the denominator, and a zone whose only row is
            -- the empty one is a zone somebody foraged in and got nothing
            -- from, which is a fact about the zone.
            CREATE TABLE IF NOT EXISTS forage (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                zone      TEXT NOT NULL,
                item      TEXT NOT NULL,
                times     INTEGER NOT NULL,
                first_seen INTEGER NOT NULL DEFAULT 0,
                last_seen  INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (game, character, server, source, zone, item)
            );

            -- Coin in and out, per log, per day, zone and kind (corpse,
            -- autosold, merchant, spent). `day` is days since 1970 of the
            -- log's own clock, which is the player's local date. Rewritten
            -- whole for a log at each flush, like the rest of the record, so
            -- reading a log again cannot count its coin twice.
            CREATE TABLE IF NOT EXISTS coin (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                day       INTEGER NOT NULL,
                zone      TEXT NOT NULL,
                kind      TEXT NOT NULL,
                copper    INTEGER NOT NULL,
                times     INTEGER NOT NULL,
                first_seen INTEGER NOT NULL,
                last_seen  INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, day, zone, kind)
            );

            CREATE TABLE IF NOT EXISTS considers (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                creature  TEXT NOT NULL,
                level     INTEGER NOT NULL,
                times     INTEGER NOT NULL,
                rare      INTEGER NOT NULL DEFAULT 0,
                raid      INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (game, character, server, source, creature, level)
            );

            -- Faction moved by killing something, one row per distinct
            -- adjustment. Not an average: a creature whose hit varies keeps
            -- both readings. The kill count is the sum of `times`, so it is
            -- not stored.
            CREATE TABLE IF NOT EXISTS faction_hits (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                creature  TEXT NOT NULL,
                zone      TEXT NOT NULL,
                faction   TEXT NOT NULL,
                amount    INTEGER NOT NULL,
                times     INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, creature, zone, faction, amount)
            );

            -- The same, for handing an item to somebody.
            CREATE TABLE IF NOT EXISTS faction_turnins (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                npc       TEXT NOT NULL,
                item      TEXT NOT NULL,
                faction   TEXT NOT NULL,
                amount    INTEGER NOT NULL,
                times     INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, npc, item, faction, amount)
            );

            -- How many of an item were offered and how many went across.
            --
            -- Its own table rather than columns on `faction_turnins`: those
            -- rows are per adjustment, and a count repeated across four
            -- adjustment rows would be quadrupled by the first SUM anyone
            -- writes. A hand-in that moved no faction at all is a row here
            -- and nowhere else, which is also the point.
            CREATE TABLE IF NOT EXISTS faction_offers (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                npc       TEXT NOT NULL,
                item      TEXT NOT NULL,
                offered   INTEGER NOT NULL,
                handins   INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, npc, item)
            );

            -- How well the attribution did, per log. Kept because it is the
            -- only measure of whether the faction reading is worth trusting:
            -- bursts seen against bursts anything explained.
            CREATE TABLE IF NOT EXISTS faction_bursts (
                game        TEXT NOT NULL,
                character   TEXT NOT NULL,
                server      TEXT NOT NULL,
                source      TEXT NOT NULL,
                seen        INTEGER NOT NULL,
                attributed  INTEGER NOT NULL,
                to_turnins  INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source)
            );

            -- Player characters named by /who.
            --
            -- Here to keep people out of the bestiary; see
            -- `norrlog_core::collect::PlayerCollector`. `level` 0 means
            -- [ANONYMOUS], and `classes` is empty for the same reason -- both
            -- are somebody hiding, not somebody absent.
            CREATE TABLE IF NOT EXISTS players (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                source    TEXT NOT NULL,
                name      TEXT NOT NULL,
                level     INTEGER NOT NULL,
                classes   TEXT NOT NULL DEFAULT '',
                race      TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (game, character, server, source, name)
            );

            -- The highest each skill has been seen at.
            --
            -- No `source` column, unlike everything else here, because a
            -- ceiling is not a running total: it is the highest anybody has
            -- reached, and a lower reading is simply an older one. Written
            -- with MAX rather than REPLACE so re-reading a log that stops
            -- earlier cannot lower it.
            CREATE TABLE IF NOT EXISTS skills (
                game      TEXT NOT NULL,
                character TEXT NOT NULL,
                server    TEXT NOT NULL,
                skill     TEXT NOT NULL,
                at_least  INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, skill)
            );

            -- Map markers, from the convention the player types at the spot.
            --
            -- The position is in the key, which is unusual for a float and is
            -- deliberate: two markers of the same name in the same zone are
            -- two markers -- a zone with four guildmasters is four rows --
            -- and the position is the only thing that distinguishes them.
            -- Safe as a key because re-parsing the same line produces the
            -- same bits, so a re-read replaces its own row rather than
            -- doubling it.
            --
            -- **Map space, not /loc space.** See `MarkerCollector` for the
            -- transform and for why distance-to-nearest-map-line is not a
            -- valid test of it.
            CREATE TABLE IF NOT EXISTS markers (
                game       TEXT NOT NULL,
                character  TEXT NOT NULL,
                server     TEXT NOT NULL,
                source     TEXT NOT NULL,
                name       TEXT NOT NULL,
                kind       TEXT NOT NULL,
                role       TEXT NOT NULL DEFAULT '',
                zone       TEXT NOT NULL,
                zone_short TEXT NOT NULL DEFAULT '',
                x          REAL NOT NULL,
                y          REAL NOT NULL,
                z          REAL NOT NULL,
                -- From a consider in the same block, when there was one.
                level      INTEGER,
                PRIMARY KEY (game, character, server, source, zone, name, role, x, y)
            );

            -- Zone name to map shortname, learned from /who.
            --
            -- Nothing in the client states this pairing, and a shortname is
            -- what a map file is called. Not keyed on a log: it is a fact
            -- about the world rather than an observation, so a later reading
            -- replaces an earlier one.
            CREATE TABLE IF NOT EXISTS map_zones (
                game       TEXT NOT NULL,
                zone       TEXT NOT NULL,
                zone_short TEXT NOT NULL,
                PRIMARY KEY (game, zone)
            );

            -- Where a creature stood when it died, from a /loc taken over the
            -- corpse. Keyed on the death time, which is what makes it one
            -- observation. `gap` is the seconds between the death and the
            -- reading and is the whole reliability of the row -- carried
            -- rather than thresholded, so the reader decides.
            CREATE TABLE IF NOT EXISTS spots (
                game       TEXT NOT NULL,
                character  TEXT NOT NULL,
                server     TEXT NOT NULL,
                source     TEXT NOT NULL,
                name       TEXT NOT NULL,
                zone       TEXT NOT NULL,
                zone_short TEXT NOT NULL DEFAULT '',
                x          REAL NOT NULL,
                y          REAL NOT NULL,
                z          REAL NOT NULL,
                at         INTEGER NOT NULL,
                gap        INTEGER NOT NULL,
                PRIMARY KEY (game, character, server, source, name, at)
            );
            ",
        )?;
        self.retag_live_record()?;
        Ok(())
    }

    /// Move live EverQuest's record rows off the Legends tag.
    ///
    /// Until live EverQuest was folded in, every record row was tagged `eql`
    /// whatever game its log came from (see `record::tag`). A row whose
    /// source is a log under a live EverQuest install is that game's, and is
    /// moved to `eq`; that is read from the path, not guessed. Rows from a
    /// path that names neither game stay where they are, as do the two
    /// tables with no source (`skills`, `map_zones`), which cannot be
    /// attributed. Cheap and idempotent, so it runs on every open.
    pub(super) fn retag_live_record(&self) -> Result<()> {
        const SOURCED: &[&str] = &[
            "considers",
            "faction_bursts",
            "faction_hits",
            "faction_offers",
            "faction_turnins",
            "forage",
            "markers",
            "players",
            "spots",
        ];
        let (from, to) = (
            crate::record::tag(Game::EverQuestLegends),
            crate::record::tag(Game::EverQuest),
        );
        for table in SOURCED {
            let sources: Vec<String> = self
                .conn
                .prepare(&format!(
                    "SELECT DISTINCT source FROM {table} WHERE game = ?1"
                ))?
                .query_map(params![from], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for source in sources {
                if Game::from_path(Path::new(&source)) == Game::EverQuest {
                    self.conn.execute(
                        &format!("UPDATE OR REPLACE {table} SET game = ?1 WHERE game = ?2 AND source = ?3"),
                        params![to, from, source],
                    )?;
                }
            }
        }
        Ok(())
    }
}
