//! Durable history across log files.
//!
//! # Why this exists
//!
//! The engine holds everything in memory and only ever sees the log it is
//! following. That is fine for a live meter, and fatal for the thing this tool
//! is actually for: the client starts a new log file periodically, and when it
//! does, every boss kill, level record and build attribution from the previous
//! file is gone the next time the daemon starts. A build history that resets
//! every few days cannot back a guide.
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
//! Without that, following an alt's log would merge their kills, levels and
//! turn-ins into the same rows as the main's, with nothing left to tell them
//! apart afterwards. Quest write-ups are deliberately *not* scoped: a guide to
//! a quest is true whoever is reading it.

mod alerts;
mod bestiary;
mod drops;
mod history;
mod record;
mod schema;
mod sources;
mod tradeskills;
mod vendors;

pub use sources::source_key;

use anyhow::Result;
use norrlog_core::game::Game;
pub use norrlog_engine::stored::{StoredEncounter, StoredGrant, StoredKill, StoredLevel};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One boss kill, with the fight it happened in, for export to eqldb.
///
/// # Why this exists beside `StoredKill`
///
/// `StoredKill` is scoped to the character the daemon is currently following,
/// because every other reader of this store wants exactly that. An export
/// wants the opposite: every character on file, because the leaderboard is a
/// comparison across builds and half the builds on this machine belong to a
/// character nobody is playing today.
///
/// It also carries the containing encounter. The site it goes to does not hold
/// fights — they are on the never-copy list there, on purpose — so the figures
/// a kill page can show have to travel with the kill or not at all.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedKill {
    pub character: String,
    pub server: String,
    /// The moment the boss died. Not the fight's start, which is `enc_start`.
    pub at: i64,
    pub boss: String,
    pub difficulty: u8,
    pub solo: bool,
    pub zone: String,
    pub build: String,
    /// The *finished* encounter's length. Deliberately not `boss_kills.duration`
    /// -- that is `parser_seconds` below, and it is frequently a snapshot taken
    /// while the fight was still running.
    pub duration: i64,
    /// What `boss_kills` recorded, carried so the far end can see the two
    /// disagree rather than being handed one number and no way to check it.
    pub parser_seconds: i64,
    pub your_damage: i64,
    pub your_dps: f64,
    pub enc_start: i64,
    pub enc_end: i64,
    pub enc_title: String,
    pub total_damage: i64,
    pub enc_kills: i64,
    pub deaths: i64,
}

/// A spell the game handed over, rather than one that was bought or looted.
///
/// EverQuest Legends grants spells outright — "You have been granted the
/// following spell: Gate." — which is a fact about the game worth keeping:
/// it says a spell is real, reachable, and costs nothing to get, none of
/// which the client's own spell file says.
/// One item-from-creature observation, summed over every log on file.
///
/// A struct rather than the tuple this used to be: nine positional fields,
/// two of which are counts of similar-sounding things, is a call site nobody
/// can read and a swap nothing would catch.
#[derive(Debug, Clone)]
pub struct StoredDrop {
    pub game: String,
    /// The server, as the log's filename spells it, when read per server
    /// ([`Store::drops_by_server`]); empty when summed across servers.
    pub server: String,
    /// Ungraded item name — see [`norrlog_core::drops::canonical_item`].
    pub item: String,
    pub npc: String,
    pub zones: Vec<String>,
    /// Times looted from this creature.
    pub looted: u64,
    /// Times seen on its corpse and left there. Rows written before the
    /// parser read that line are 0, which is true of them rather than a
    /// stand-in for unknown.
    pub left: u64,
    pub quantity: u64,
    pub first_seen: i64,
    pub last_seen: i64,
}

/// Per-raid, per-build aggregate — the shape a build guide needs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RaidStat {
    pub boss: String,
    pub difficulty: u8,
    pub build: String,
    pub kills: u32,
    /// Seconds. Kills with no matched encounter are excluded from timing and
    /// damage figures rather than counted as zero, which would drag averages
    /// down and make a build look faster and weaker than it was.
    pub avg_seconds: f64,
    pub best_seconds: i64,
    pub avg_dps: f64,
    pub best_dps: f64,
    pub first_kill: i64,
    pub last_kill: i64,
}

/// Servers whose logs are not the game being played. The test server runs
/// changes before they ship, and not all of them ship. The same list as
/// eqldb's `UNPLAYED_SERVERS`, which refuses a bundle built from one.
pub const UNPLAYED_SERVERS: &[&str] = &["test"];

/// What [`Store::played_only`] returns. Dropping it drops the views.
pub struct PlayedOnly<'a> {
    conn: &'a Connection,
    views: Vec<String>,
}

impl Drop for PlayedOnly<'_> {
    fn drop(&mut self) {
        for v in &self.views {
            let _ = self
                .conn
                .execute_batch(&format!("DROP VIEW IF EXISTS temp.\"{v}\""));
        }
    }
}

/// One stored coin row: a day's coin of one kind in one zone, from one log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoinRow {
    pub day: i64,
    pub zone: String,
    pub kind: String,
    pub copper: u64,
    pub times: u64,
    pub first: i64,
    pub last: i64,
}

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

/// A coarse prefilter for the `zones` lists (`|`-joined, or a JSON array):
/// every list holding a notice matches, and `is_rule_notice` then decides
/// name by name.
const ZONES_MAY_HOLD_NOTICE: &str =
    "(zones LIKE '%area%' OR zones LIKE '%zone %' OR zones LIKE '%stance%')";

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
        s.migrate()?;
        s.add_identity_columns()?;
        s.add_aa_game()?;
        s.add_encounter_difficulty()?;
        s.add_encounter_sources()?;
        s.add_sky_turnin_occurrence()?;
        s.add_claim_readings()?;
        s.add_vendor_quoted()?;
        s.add_npc_kind()?;
        s.add_drops_left_behind()?;
        s.add_source_identity()?;
        let inferred = s.inferred_group_sources()?;
        if !inferred.is_empty() || s.repairs_pending()? {
            s.back_up_before_repair(path)?;
        }
        s.reread_logs_with_notice_zones_once()?;
        s.repair_rule_notice_zones()?;
        s.drop_graded_duplicates()?;
        s.repair_inferred_group_mode(&inferred)?;
        s.reread_logs_with_drops_once()?;
        s.reread_logs_with_creatures_once()?;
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
        s.migrate()?;
        s.add_identity_columns()?;
        s.add_aa_game()?;
        s.add_encounter_difficulty()?;
        s.add_encounter_sources()?;
        s.add_sky_turnin_occurrence()?;
        s.add_claim_readings()?;
        s.add_vendor_quoted()?;
        s.add_npc_kind()?;
        s.add_drops_left_behind()?;
        s.add_source_identity()?;
        s.repair_rule_notice_zones()?;
        s.drop_graded_duplicates()?;
        Ok(s)
    }

    /// Who this store is reading and writing as.
    pub fn identity(&self) -> (&str, &str) {
        (&self.character, &self.server)
    }

    /// Characters seen in the history, as (character, server, boss kills).
    pub fn characters(&self) -> Result<Vec<(String, String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT character, server, COUNT(*) FROM boss_kills
             GROUP BY character, server ORDER BY COUNT(*) DESC",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

/// Whether a log ever names a group instance as one (`You have entered
/// Nagafen's Lair - Group 2.`), or `None` when it cannot be read. Read in
/// full, once per log; a 400 MB log takes about a second.
fn log_marks_group(path: &Path) -> Option<bool> {
    let file = std::fs::File::open(path).ok()?;
    let mut r = std::io::BufReader::with_capacity(1 << 20, file);
    let entered = memchr::memmem::Finder::new(b"] You have entered ");
    let group = memchr::memmem::Finder::new(b" - Group");
    let mut line = Vec::new();
    loop {
        line.clear();
        // As much of the line as a replay reads, so damage is not held.
        let max = crate::tail::MAX_LINE;
        if crate::tail::read_line_bounded(&mut r, &mut line, max)
            .ok()?
            .0
            == 0
        {
            return Some(false);
        }
        if let Some(i) = entered.find(&line) {
            if group.find(&line[i..]).is_some() {
                return Some(true);
            }
        }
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

/// Split a `|`-packed column back into its parts.
///
/// Empty means empty, not one empty string — which for a player's classes is
/// the difference between "`[ANONYMOUS]`, no classes stated" and "one class,
/// named the empty string".
fn split_packed(packed: &str) -> Vec<String> {
    if packed.is_empty() {
        return Vec::new();
    }
    packed.split('|').map(str::to_string).collect()
}

#[cfg(test)]
mod forage_tests;

#[cfg(test)]
mod notice_repair_tests;

#[cfg(test)]
mod graded_duplicate_tests;

#[cfg(test)]
mod inferred_group_mode_tests;

#[cfg(test)]
mod record_tests;
