//! Durable history across log files.
//!
//! # Why this exists
//!
//! The engine holds everything in memory and only ever sees the log it is
//! following. That is fine for a live meter, and fatal for the thing this tool
//! is actually for: the client starts a new log file periodically, and when it
//! does, every fight and build attribution from the previous file is gone the
//! next time the daemon starts. A fight history that resets every few days is
//! no history.
//!
//! # Idempotence, not bookkeeping
//!
//! Re-parsing the same log must not double-count. Rather than track how far
//! into each file we have read — which breaks the moment a file is truncated
//! or rewritten — every row carries a natural key derived from the event
//! itself, and writes are `INSERT OR REPLACE`. Parsing the same log twice
//! produces the same rows; parsing a longer version of it adds the new ones.
//! There is no offset state to get wrong.
//!
//! # Whose history
//!
//! Every per-character table is keyed on `(character, server, …)`. The client
//! names its logs `eqlog_<Character>_<server>.txt`, which is the only place
//! either appears — nothing inside a log says which server it came from.
//!
//! Without that, following an alt's log would merge their fights into the
//! same rows as the main's, with nothing left to tell them apart
//! afterwards.

mod alerts;
mod fold;
mod history;
mod schema;
mod sources;

pub use sources::source_key;

use anyhow::Result;
pub use norrlog_engine::stored::StoredEncounter;
use rusqlite::{params, Connection};
use std::path::Path;

/// The persistent history database.
pub struct Store {
    conn: Connection,
    /// Whose history is being read and written.
    character: String,
    server: String,
}

/// The SQL form of `norrlog_core::zone::is_rule_notice`: a "zone" that is
/// one of the client's other "You have entered ..." sentences. A test holds
/// the two to the same answers.
fn notice_sql(col: &str) -> String {
    format!(
        "({col} GLOB 'a *' OR {col} GLOB 'an *' \
         OR {col} GLOB 'the * stance' \
         OR ({col} GLOB 'the * stance *' AND {col} NOT GLOB 'the * stance * *'))"
    )
}

impl Store {
    /// Open (creating if needed) the history database, scoped to one character
    /// on one server. There is no unscoped open: every read and write has to
    /// say whose it is, or an alt's records merge into the main's.
    pub fn open_as(path: &Path, character: &str, server: &str) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        // The daemon writes in bursts while catching up on a log and then
        // trickles; WAL keeps those writes from blocking API reads.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // Five seconds, not the default of zero. At zero a connection that
        // meets a writer gets SQLITE_BUSY *immediately* rather than waiting,
        // and under WAL that turns a slow write into a failed one. It has
        // never bitten because until now only one connection ever wrote:
        // `catchup` opens a second Store per swept log, under its own
        // `(character, server)`, while the follower is still writing the
        // log it tails.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut s = Store {
            conn,
            character: character.to_string(),
            server: server.to_string(),
        };
        s.open_schema()?;
        if s.repairs_pending()? {
            s.back_up_before_repair(path)?;
        }
        s.repair_rule_notice_zones()?;
        Ok(s)
    }

    /// An in-memory database, for tests.
    /// A store with no file behind it, for tests.
    #[cfg(test)]
    pub fn in_memory() -> Result<Store> {
        let mut s = Store {
            conn: Connection::open_in_memory()?,
            character: "Test".to_string(),
            server: "test".to_string(),
        };
        s.open_schema()?;
        s.repair_rule_notice_zones()?;
        Ok(s)
    }

    /// Bring the tables to the current shape. The difficulty column goes on
    /// before the identity columns, whose rebuild copies it.
    fn open_schema(&mut self) -> Result<()> {
        self.reread_for_extras()?;
        self.migrate()?;
        self.add_encounter_difficulty()?;
        self.add_identity_columns()?;
        self.add_encounter_sources()?;
        self.add_claim_readings()?;
        self.add_source_identity()
    }

    /// Who this store is reading and writing as.
    pub fn identity(&self) -> (&str, &str) {
        (&self.character, &self.server)
    }

    /// Characters seen in the history, as (character, server, boss kills).
    pub fn characters(&self) -> Result<Vec<(String, String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT character, server, COUNT(*) FROM encounters
             GROUP BY character, server ORDER BY COUNT(*) DESC",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

/// The encounters insert, inside whatever transaction the caller holds.
/// Write `encs`, each claimed by `source`: the log it was read from, with
/// the reading of the fight that log gave.
fn insert_encounters(
    conn: &rusqlite::Connection,
    c: &str,
    sv: &str,
    source: &str,
    encs: &[StoredEncounter],
) -> Result<()> {
    let mut claim = conn.prepare(
        "INSERT OR REPLACE INTO encounter_sources
         (character, server, start, title, source,
          \"end\", zone, duration, your_damage, your_dps, total_damage, kills, deaths,
          build, difficulty)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
    )?;
    for e in encs {
        claim.execute(params![
            c,
            sv,
            e.start,
            e.title,
            source,
            e.end,
            e.zone,
            e.duration,
            e.your_damage as i64,
            e.your_dps,
            e.total_damage as i64,
            e.kills,
            e.deaths,
            e.build,
            e.difficulty,
        ])?;
    }
    let (Some(lo), Some(hi)) = (
        encs.iter().map(|e| e.start).min(),
        encs.iter().map(|e| e.start).max(),
    ) else {
        return Ok(());
    };
    settle_encounters(conn, c, sv, lo, hi)
}

/// Store each claimed fight starting in `lo..=hi` as the fullest reading
/// any log claiming it gave.
///
/// Fullest is a rule rather than an order of reading, so two logs read in
/// either order store the same fight: the most damage, then the longest,
/// then the most of your damage, kills, deaths and the latest end, then
/// the log's name. A shortened copy of a log holds less of a fight, never
/// more, so its reading loses to the full log's for as long as the full
/// log claims the fight, and takes over once it does not. A fight no
/// claim has a reading for is left as it is.
fn settle_encounters(
    conn: &rusqlite::Connection,
    c: &str,
    sv: &str,
    lo: i64,
    hi: i64,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO encounters
         (character, server, start, \"end\", title, zone, duration, your_damage, your_dps,
          total_damage, kills, deaths, build, difficulty)
         SELECT character, server, start, \"end\", title, zone, duration, your_damage,
                your_dps, total_damage, kills, deaths, build, difficulty
           FROM encounter_sources s
          WHERE s.character = ?1 AND s.server = ?2 AND s.start >= ?3 AND s.start <= ?4
            AND s.total_damage IS NOT NULL
            AND s.source = (
                SELECT t.source FROM encounter_sources t
                 WHERE t.character = s.character AND t.server = s.server
                   AND t.start = s.start AND t.title = s.title
                   AND t.total_damage IS NOT NULL
                 ORDER BY t.total_damage DESC, t.duration DESC, t.your_damage DESC,
                          t.kills DESC, t.deaths DESC, t.\"end\" DESC, t.source
                 LIMIT 1)",
        params![c, sv, lo, hi],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod notice_repair_tests;
