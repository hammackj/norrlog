//! Vendor prices, accumulated across logs.

use super::*;

impl Store {
    /// Record what merchants charged, per merchant.
    ///
    /// Same keying as [`Store::put_drops`]: a re-parse replaces this log's
    /// rows and nothing else.
    pub fn put_vendors(
        &mut self,
        game: &str,
        source: &str,
        prices: &[norrlog_core::tradeskill::ItemPrice],
    ) -> Result<usize> {
        let (c, sv) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        let mut n = 0;
        {
            // ON CONFLICT DO UPDATE rather than INSERT OR REPLACE, and the
            // difference is not stylistic.
            //
            // REPLACE deletes the conflicting row and inserts a new one, so
            // every column the statement does not name reverts to its default.
            // That makes adding a column a live hazard: any writer still
            // running the previous build keeps working, keeps looking correct,
            // and quietly zeroes the new column on every row it touches. It
            // happened the day `quoted` was added — a daemon left over from an
            // earlier build sat there resetting it to 0 while a freshly built
            // one wrote it, and nothing anywhere reported a conflict.
            //
            // Naming the columns to update confines a writer to the columns it
            // knows about, which is the property that makes an old binary
            // merely out of date instead of destructive.
            let mut stmt = tx.prepare(
                "INSERT INTO item_vendors
                 (game, character, server, source, item, merchant, zone,
                  unit_copper, bought, quoted, last_bought)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                 ON CONFLICT(game, character, server, source, item, merchant)
                 DO UPDATE SET
                   zone        = excluded.zone,
                   unit_copper = excluded.unit_copper,
                   bought      = excluded.bought,
                   quoted      = excluded.quoted,
                   last_bought = excluded.last_bought",
            )?;
            for p in prices {
                for v in &p.vendors {
                    stmt.execute(params![
                        game,
                        c,
                        sv,
                        source,
                        p.item,
                        v.merchant,
                        v.zone.clone().unwrap_or_default(),
                        v.unit_copper as i64,
                        v.bought as i64,
                        v.quoted as i64,
                        v.last_bought,
                    ])?;
                    n += 1;
                }
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// Every merchant price on file, summed across logs and characters.
    ///
    /// Returns `(game, item, merchant, zone, unit_copper, bought, quoted,
    /// last_bought)`. Quantities add up across logs; the price is the most
    /// recent one seen rather than a sum or an average, since it is what that
    /// merchant charges today.
    #[allow(clippy::type_complexity)]
    pub fn all_vendors(&self) -> Result<Vec<(String, String, String, String, u64, u64, u64, i64)>> {
        // SQLite resolves the bare columns beside a MAX() aggregate from the
        // row that produced the maximum, which is exactly the "price as of the
        // most recent sighting" wanted here.
        let mut stmt = self.conn.prepare(
            "SELECT game, item, merchant, zone, unit_copper, SUM(bought),
                    SUM(quoted), MAX(last_bought)
             FROM item_vendors GROUP BY game, lower(item), lower(merchant)
             ORDER BY unit_copper DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    r.get::<_, i64>(4)? as u64,
                    r.get::<_, i64>(5)? as u64,
                    r.get::<_, i64>(6)? as u64,
                    r.get(7)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
