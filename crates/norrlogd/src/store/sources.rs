//! The logs read: when each was seen, how far it was read, and which count as
//! played.

use super::*;

impl Store {
    /// Note that `path` was read just now without moving how far it is
    /// known to be read: a windowed read stored only some of it.
    pub fn note_seen(&mut self, path: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sources (path, last_seen, bytes) VALUES (?1, ?2, 0)
             ON CONFLICT(path) DO UPDATE SET last_seen = excluded.last_seen",
            params![path, now],
        )?;
        Ok(())
    }

    /// A mark with a count only, as marks were before they carried the
    /// file: for tests of what that leaves to be read again.
    #[cfg(test)]
    pub fn note_source(&mut self, path: &str, bytes: u64, now: i64) -> Result<()> {
        self.note_mark(
            path,
            &crate::tail::Mark {
                bytes,
                ..Default::default()
            },
            now,
        )
    }

    /// Record how much of a log is stored, and of which file; see
    /// [`crate::tail::Mark`].
    pub fn note_mark(&mut self, path: &str, mark: &crate::tail::Mark, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO sources (path, last_seen, bytes, ident_dev, ident_ino, print)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                path,
                now,
                mark.bytes as i64,
                mark.ident.map(|i| i.0 as i64),
                mark.ident.map(|i| i.1 as i64),
                mark.print
            ],
        )?;
        Ok(())
    }

    /// Every log's mark, by path.
    pub fn source_marks(&self) -> Result<std::collections::HashMap<String, crate::tail::Mark>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, bytes, ident_dev, ident_ino, print FROM sources")?;
        let rows = stmt
            .query_map([], |r| {
                let dev: Option<i64> = r.get(2)?;
                let ino: Option<i64> = r.get(3)?;
                Ok((
                    r.get::<_, String>(0)?,
                    crate::tail::Mark {
                        bytes: r.get::<_, i64>(1)?.max(0) as u64,
                        ident: dev.zip(ino).map(|(d, i)| (d as u64, i as u64)),
                        print: r.get(4)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Hide what nobody played from this connection, until the guard drops.
    ///
    /// For building a bundle. The history follows every log it is pointed at,
    /// and once that was the test server and six fixture logs beside the real
    /// ones -- all of which early bundles sent to eqldb as the operator's own
    /// play: 2,728 drop
    /// pairings and 522 kill tallies from `eqlog_Brennagh_test.txt` alone.
    /// eqldb now refuses such a bundle outright, because once built its totals
    /// cannot be taken apart.
    ///
    /// Done as TEMP views named after the tables, rather than a filter added
    /// to each query. A temp view shadows the main table for every
    /// unqualified name on this connection, so every statement the builder
    /// runs -- and any added later -- reads only what was played, while the
    /// daemon's own pages, which read the same functions on other calls, keep
    /// seeing everything. The views are this connection's alone and go when
    /// the guard does.
    ///
    /// Two rules, the same two eqldb refuses on: a server in
    /// [`UNPLAYED_SERVERS`], and a log read out of `/tmp`. Tables are found by
    /// their `server` column rather than listed, so a new one is covered.
    pub fn played_only(&self) -> Result<PlayedOnly<'_>> {
        let servers = UNPLAYED_SERVERS
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let tables: Vec<(String, bool)> = self
            .conn
            .prepare(
                "SELECT m.name, SUM(p.name = 'source') > 0
                   FROM sqlite_master m JOIN pragma_table_info(m.name) p
                  WHERE m.type = 'table' AND p.name IN ('server', 'source')
                  GROUP BY m.name HAVING SUM(p.name = 'server') > 0",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut guard = PlayedOnly {
            conn: &self.conn,
            views: Vec::new(),
        };
        for (table, has_source) in tables {
            let scratch = if has_source {
                " AND source NOT LIKE '/tmp/%'"
            } else {
                ""
            };
            self.conn.execute_batch(&format!(
                "DROP VIEW IF EXISTS temp.\"{table}\";
                 CREATE TEMP VIEW \"{table}\" AS SELECT * FROM main.\"{table}\"
                  WHERE lower(server) NOT IN ({servers}){scratch}"
            ))?;
            guard.views.push(table);
        }
        // `sources` has only the path. The server is in the file name, which
        // is where `identity_from_filename` reads it for the bundle.
        let test_names: String = UNPLAYED_SERVERS
            .iter()
            .map(|s| format!(" AND lower(path) NOT LIKE '%\\_{s}.txt' ESCAPE '\\'"))
            .collect();
        self.conn.execute_batch(&format!(
            "DROP VIEW IF EXISTS temp.sources;
             CREATE TEMP VIEW sources AS SELECT * FROM main.sources
              WHERE path NOT LIKE '/tmp/%'{test_names}"
        ))?;
        guard.views.push("sources".to_string());
        Ok(guard)
    }

    pub fn sources(&self) -> Result<Vec<(String, i64, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, last_seen, bytes FROM sources ORDER BY last_seen DESC")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
