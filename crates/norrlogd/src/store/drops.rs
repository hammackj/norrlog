//! Item drops and where they dropped.

use super::*;

impl Store {
    /// Record what this log has seen dropping, and the kills behind it.
    ///
    /// Only ever called with the whole log read, so the report is
    /// everything that log says: its rows are cleared and rewritten, and
    /// re-parsing changes nothing. A different log adds to the pile rather
    /// than overwriting it.
    pub fn put_drops(
        &mut self,
        game: &str,
        source: &str,
        report: &norrlog_core::drops::DropReport,
    ) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        let mut n = 0;
        {
            // Cleared per source first. The rows are keyed on how the item
            // and creature are spelled, and a fold that changes the spelling
            // -- "lizardman broodling" becoming "a lizardman broodling", a
            // graded name folding to its base -- would otherwise leave the old
            // row beside the new one, counting the same loots twice. Tharn's
            // log held 35,965 loots on file against 22,817 lines.
            for table in ["item_drops", "item_drop_places", "npc_kills"] {
                tx.execute(
                    &format!(
                        "DELETE FROM {table}
                         WHERE game = ?1 AND character = ?2 AND server = ?3 AND source = ?4"
                    ),
                    params![game, c, sv, source],
                )?;
            }
            let mut drop_stmt = tx.prepare(
                "INSERT OR REPLACE INTO item_drops
                 (game, character, server, source, item, npc, zones, looted, left_behind,
                  quantity, first_seen, last_seen)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            )?;
            for item in &report.items {
                for s in &item.sources {
                    drop_stmt.execute(params![
                        game,
                        c,
                        sv,
                        source,
                        item.item,
                        s.npc,
                        s.zones.join("|"),
                        s.looted as i64,
                        s.left as i64,
                        s.quantity as i64,
                        s.first_seen,
                        s.last_seen,
                    ])?;
                    n += 1;
                }
            }
            let mut place_stmt = tx.prepare(
                "INSERT OR REPLACE INTO item_drop_places
                 (game, character, server, source, item, npc, zone, mode,
                  difficulty, looted, quantity)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            )?;
            for item in &report.items {
                for s in &item.sources {
                    for pl in &s.places {
                        place_stmt.execute(params![
                            game,
                            c,
                            sv,
                            source,
                            item.item,
                            s.npc,
                            pl.zone,
                            pl.mode,
                            pl.difficulty as i64,
                            pl.looted as i64,
                            pl.quantity as i64,
                        ])?;
                    }
                }
            }

            let mut kill_stmt = tx.prepare(
                "INSERT OR REPLACE INTO npc_kills
                 (game, character, server, source, npc, kills) VALUES (?1,?2,?3,?4,?5,?6)",
            )?;
            for (npc, kills) in &report.kills {
                kill_stmt.execute(params![game, c, sv, source, npc, *kills as i64])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// Every drop observation on file, summed across logs and characters.
    ///
    /// The game stays in the key: totals are per game, never pooled across
    /// the two.
    pub fn all_drops(&self) -> Result<Vec<StoredDrop>> {
        self.drops(false)
    }

    fn drops(&self, by_server: bool) -> Result<Vec<StoredDrop>> {
        let (server, group) = if by_server {
            ("server", ", server")
        } else {
            ("''", "")
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT game, item, npc, group_concat(zones, '|'),
                    SUM(looted), SUM(left_behind), SUM(quantity),
                    MIN(first_seen), MAX(last_seen), {server}
             FROM item_drops GROUP BY game{group}, lower(item), lower(npc)
             ORDER BY SUM(looted) + SUM(left_behind) DESC"
        ))?;
        let rows: Vec<StoredDrop> = stmt
            .query_map([], |r| {
                let zones: Option<String> = r.get(3)?;
                let mut zones: Vec<String> = zones
                    .unwrap_or_default()
                    .split('|')
                    .filter(|z| !z.is_empty())
                    .map(str::to_string)
                    .collect();
                zones.sort();
                zones.dedup();
                Ok(StoredDrop {
                    game: r.get(0)?,
                    server: r.get(9)?,
                    item: r.get(1)?,
                    npc: r.get(2)?,
                    zones,
                    looted: r.get::<_, i64>(4)? as u64,
                    left: r.get::<_, i64>(5)? as u64,
                    quantity: r.get::<_, i64>(6)? as u64,
                    first_seen: r.get(7)?,
                    last_seen: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // Drops are keyed on the ungraded name now, but rows written before
        // that are still on file under "Woven Skull Cap +1" and SQL groups
        // them apart. Folding on the way out as well as on the way in means
        // the history reads correctly without rewriting it: every stored
        // observation stays exactly as it was recorded.
        let mut folded: std::collections::HashMap<(String, String, String, String), usize> =
            std::collections::HashMap::new();
        let mut out: Vec<StoredDrop> = Vec::new();
        for row in rows {
            let base = norrlog_core::drops::canonical_item(&row.item).to_string();
            let key = (
                row.game.clone(),
                row.server.clone(),
                base.to_lowercase(),
                row.npc.to_lowercase(),
            );
            match folded.get(&key) {
                Some(&idx) => {
                    let e = &mut out[idx];
                    e.zones.extend(row.zones);
                    e.zones.sort();
                    e.zones.dedup();
                    e.looted += row.looted;
                    e.left += row.left;
                    e.quantity += row.quantity;
                    e.first_seen = e.first_seen.min(row.first_seen);
                    e.last_seen = e.last_seen.max(row.last_seen);
                }
                None => {
                    folded.insert(key, out.len());
                    out.push(StoredDrop { item: base, ..row });
                }
            }
        }
        out.sort_by(|a, b| {
            (b.looted + b.left)
                .cmp(&(a.looted + a.left))
                .then(a.item.cmp(&b.item))
                .then(a.npc.cmp(&b.npc))
                .then(a.server.cmp(&b.server))
        });
        Ok(out)
    }
}
