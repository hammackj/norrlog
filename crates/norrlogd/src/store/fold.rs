//! Folding a Legends alias's history into its character.
//!
//! What a log stored before its name was made an alias sits under that
//! name, and a log already read to its end is not read again, so it would
//! stay there: the Quests tab read its turn-ins as never made, and its
//! fights, class levels and loot went missing from the character's.

use super::*;
use std::path::Path;

/// The tables keyed by character and server, each with the rule a row
/// already under the main name follows: it is the same fight, turn-in or
/// log, so the main name's copy stays.
const TABLES: &[&str] = &[
    "encounters",
    "encounter_sources",
    "sky_turnins",
    "log_extras",
];

impl Store {
    /// Move every row stored under one of `aliases` on this server to this
    /// store's character. Copies the database aside first, to `path` with
    /// `.before-alias-fold-<time>` added, when there is anything to move.
    /// Returns how many rows moved.
    pub fn fold_aliases(&mut self, aliases: &[String], path: Option<&Path>) -> Result<usize> {
        let names: Vec<&String> = aliases
            .iter()
            .filter(|n| !n.eq_ignore_ascii_case(&self.character))
            .collect();
        if names.is_empty() || !self.alias_rows(&names)? {
            return Ok(0);
        }
        if let Some(path) = path {
            self.back_up(path, "before-alias-fold")?;
        }
        let (main, server) = (self.character.clone(), self.server.clone());
        let tx = self.conn.transaction()?;
        let mut moved = 0;
        for name in &names {
            for table in TABLES {
                moved += tx.execute(
                    &format!(
                        "UPDATE OR IGNORE {table} SET character = ?1
                         WHERE character = ?2 COLLATE NOCASE AND server = ?3"
                    ),
                    params![main, name, server],
                )?;
                // What is left was already under the main name.
                tx.execute(
                    &format!(
                        "DELETE FROM {table} WHERE character = ?1 COLLATE NOCASE AND server = ?2"
                    ),
                    params![name, server],
                )?;
            }
            // A class level: the later statement wins.
            moved += tx.execute(
                "INSERT INTO class_levels (character, server, class, level, at)
                 SELECT ?1, server, class, level, at FROM class_levels
                  WHERE character = ?2 COLLATE NOCASE AND server = ?3
                 ON CONFLICT (character, server, class) DO UPDATE
                   SET level = excluded.level, at = excluded.at
                   WHERE excluded.at > class_levels.at",
                params![main, name, server],
            )?;
            tx.execute(
                "DELETE FROM class_levels WHERE character = ?1 COLLATE NOCASE AND server = ?2",
                params![name, server],
            )?;
        }
        tx.commit()?;
        Ok(moved)
    }

    fn alias_rows(&self, names: &[&String]) -> Result<bool> {
        for name in names {
            for table in TABLES.iter().chain(["class_levels"].iter()) {
                let any: bool = self.conn.query_row(
                    &format!(
                        "SELECT EXISTS(SELECT 1 FROM {table}
                         WHERE character = ?1 COLLATE NOCASE AND server = ?2)"
                    ),
                    params![name, self.server],
                    |r| r.get(0),
                )?;
                if any {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
