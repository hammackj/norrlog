//! What a reading produces for keeping: plain rows, with no database behind
//! them. The daemon writes these to its SQLite history; anything else may
//! keep them however it likes.

use serde::{Deserialize, Serialize};

/// A boss kill worth remembering across sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredKill {
    pub timestamp: i64,
    pub boss: String,
    pub difficulty: u8,
    pub zone: String,
    pub solo: bool,
    pub build: String,
    /// Seconds the fight took, when it could be matched to an encounter.
    pub duration: i64,
    /// Your damage in that fight.
    pub your_damage: u64,
    pub your_dps: f64,
}

/// One completed fight, kept for per-raid averages.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredEncounter {
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub zone: String,
    pub duration: i64,
    pub your_damage: u64,
    pub your_dps: f64,
    pub total_damage: u64,
    pub kills: u32,
    pub deaths: u32,
    pub build: String,
    /// Instance tier from the zone name, so history can be filtered by it
    /// without re-deriving it from the zone on every query.
    #[serde(default)]
    pub difficulty: u8,
}

/// A level, with the build that earned it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredLevel {
    pub level: u32,
    pub started: i64,
    pub ended: i64,
    pub seconds: i64,
    pub kills: u32,
    pub percent: f64,
    pub build: String,
    /// Zone breakdown, as JSON, so the shape can change without a migration.
    pub zones: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredGrant {
    pub spell: String,
    /// The level gained at that moment, or 0 when none was.
    ///
    /// Both cases are grants and both are worth having, but they mean
    /// different things. A grant with a level says *this spell is given at
    /// this level*. A grant without one came from a change of invocation,
    /// which hands over everything the new classes already qualify for; it
    /// says the spell is granted, and nothing about when.
    pub level: u32,
    pub at: i64,
    pub build: String,
}
