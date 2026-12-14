//! The logs read: when each was seen, how far it was read, and which count as
//! played.

use super::*;

/// The name a log is stored under: its path made absolute, with `.`,
/// doubled separators and, where it names the same file, `..` gone.
///
/// Every row read from a log carries this, and a log read again replaces
/// what is stored under it, so two spellings of one file were two logs:
/// `eqlog_X.txt` and `./eqlog_X.txt` each kept their own copy, and one
/// loot counted twice. A bare name from two working folders was the
/// opposite, two files taken for one. Links are not followed, so a log
/// keeps the name it was always stored under; one reached through a link
/// is reconciled by [`Store::adopt_aliases`] instead. For the same reason
/// `dir/../x` becomes `x` only when both name the same file: after a link
/// `..` leads somewhere else, and the path is then kept as written.
pub fn source_key(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut lexical = std::path::PathBuf::new();
    for part in absolute.components() {
        match part {
            std::path::Component::ParentDir => {
                lexical.pop();
            }
            other => lexical.push(other),
        }
    }
    let same = |a: &Path, b: &Path| match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    let chosen = if lexical != absolute && same(&lexical, &absolute) {
        lexical
    } else {
        absolute
    };
    chosen.to_string_lossy().into_owned()
}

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

    /// Take over what is stored for `source`'s file under another name,
    /// before a whole read of it is written.
    ///
    /// Another name is another `sources` row for the same file (its
    /// identity at `mark`) with the same file name: a folder reached
    /// through a link, or a relative path an older daemon stored. Its rows
    /// are moved to `source`, keeping `source`'s own where both have one,
    /// and the whole read then replaces them as it does any of its own.
    ///
    /// The file name has to match as well as the identity, so a log
    /// renamed when it was archived -- the same file, under the name the
    /// client no longer writes to -- keeps its own history: the mark at the
    /// old name is about a file now somewhere else, which is how rotation
    /// is told apart from growth. A copy is another file, and stays apart.
    pub fn adopt_aliases(&mut self, source: &str, mark: &crate::tail::Mark) -> Result<usize> {
        let Some((dev, ino)) = mark.ident else {
            return Ok(0);
        };
        let name = Path::new(source).file_name();
        let aliases: Vec<String> = self
            .conn
            .prepare(
                "SELECT path FROM sources WHERE path <> ?1 AND ident_dev = ?2 AND ident_ino = ?3",
            )?
            .query_map(params![source, dev as i64, ino as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?
            .into_iter()
            .filter(|p| Path::new(p).file_name() == name)
            .collect();
        if aliases.is_empty() {
            return Ok(0);
        }
        // Every table keyed by the log, found by its column so a new one is
        // covered.
        let tables: Vec<String> = self
            .conn
            .prepare(
                "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) p
                  WHERE m.type = 'table' AND p.name = 'source'",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let tx = self.conn.transaction()?;
        for alias in &aliases {
            for t in &tables {
                tx.execute(
                    &format!("UPDATE OR IGNORE \"{t}\" SET source = ?1 WHERE source = ?2"),
                    params![source, alias],
                )?;
                tx.execute(
                    &format!("DELETE FROM \"{t}\" WHERE source = ?1"),
                    params![alias],
                )?;
            }
            tx.execute("DELETE FROM sources WHERE path = ?1", params![alias])?;
        }
        tx.commit()?;
        Ok(aliases.len())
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
