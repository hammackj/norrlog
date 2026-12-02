//! The daemon's wire types, shared by the daemon and every client.
//!
//! The daemon serialises these and clients deserialise them, so the two cannot
//! drift: a field renamed here is renamed on both sides at once, and a client
//! built against an older copy is refused by [`API_VERSION`] rather than left
//! to misread a payload. Until this crate the API was shaped for one
//! JavaScript renderer — ninety-odd responses built with `json!` and a socket
//! that said only "something changed" — which was fine for that renderer and
//! would have meant every Rust client re-declaring the same structs by hand.
//!
//! Started with what the eqldb collector needs (see the *Daemon / collector
//! boundary* wiki page). The parser's own endpoints move onto types here as
//! each tab is ported; the untyped ones keep working meanwhile.

pub mod pidfile;

use serde::{Deserialize, Serialize};

/// What `/api/hello` names itself, so a client can tell this daemon from
/// anything else that happens to hold the port.
pub const IDENTITY: &str = "norrlogd";

/// What the daemon called itself before the rename to Norrlog. A daemon of
/// the old build may still be running, or be what an installed collector
/// starts, so it is still recognised for one release.
pub const OLD_IDENTITY: &str = "eqlparserd";

/// Bumped when a type here changes incompatibly. A client refuses a daemon
/// whose number differs from its own and says which side to update.
pub const API_VERSION: u32 = 1;

/// `GET /api/hello`: who this daemon is and what it is following.
///
/// The first thing every client asks, and the only endpoint guaranteed to keep
/// its shape across API versions — so a client too old or too new can still
/// read enough of it to say so.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    /// Always [`IDENTITY`].
    pub identity: String,
    /// The daemon's crate version.
    pub version: String,
    /// The daemon's [`API_VERSION`].
    pub api_version: u32,
    pub pid: u32,
    pub port: u16,
    /// When the daemon started, Unix seconds.
    pub started_at: i64,
    /// `everquest-legends` or `everquest`: never pool the two.
    pub game: String,
    /// The log being followed.
    pub log: String,
    /// From the log's filename; empty when it carries none.
    pub character: String,
    pub server: String,
    /// The game install, when known.
    pub game_dir: Option<String>,
    /// The client's Screenshots folder, when known — so the collector finds
    /// the pictures without configuration of its own.
    pub screenshots_dir: Option<String>,
    /// Clients holding a socket open right now (`/ws` or `/api/events`).
    pub clients: usize,
    /// Seconds the daemon waits, once the last client has gone and nothing
    /// has been asked of it, before exiting. `None` when it never does.
    pub idle_exit_secs: Option<u64>,
    /// The log's clock minus this machine's, in seconds, once a live line has
    /// been seen to measure it; `None` before. The client writes local wall
    /// time with no zone, so anything pairing a log timestamp with a file's
    /// mtime needs this --- the collector filing a screenshot taken while it
    /// was closed, for one. Added within API 1: defaulted, so a client that
    /// predates it and a daemon that predates it both still read the other.
    #[serde(default)]
    pub clock_offset: Option<i64>,
    /// Where the followed character is, as a place name: the zone with any
    /// instance mode or tier parsed off, which is how eqldb names zones.
    /// `None` before the log has said, and from daemons older than the field.
    #[serde(default)]
    pub zone: Option<String>,
    /// The game-specific parts this game has (`sky`, `lockouts`, `motes`),
    /// from [`norrlog_core::profile`]; an app hides the rest. `None` from a
    /// daemon older than the field, which an app reads as all of them, as
    /// every log was read as Legends then.
    #[serde(default)]
    pub features: Option<Vec<String>>,
    /// How far the initial parse of the log has got, while it runs; `None`
    /// once the daemon is following live, and from daemons older than the
    /// field. A daemon on its first parse answers only this: everything else
    /// waits for the parse.
    #[serde(default)]
    pub parsing: Option<ParseProgress>,
    /// The daemon was built with packet collection, so `/api/collect`
    /// answers. Release builds leave it out; `false` from daemons older than
    /// the field.
    #[serde(default)]
    pub collect: bool,
}

/// Bytes of the log the initial parse has read, of how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseProgress {
    pub read: u64,
    pub total: u64,
}

impl ParseProgress {
    /// Whole percent, 0 to 100.
    pub fn percent(&self) -> u64 {
        (self.read.min(self.total) * 100)
            .checked_div(self.total)
            .unwrap_or(0)
    }
}

impl std::fmt::Display for ParseProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const MB: u64 = 1024 * 1024;
        write!(
            f,
            "{}% ({} of {} MB)",
            self.percent(),
            self.read / MB,
            self.total.div_ceil(MB)
        )
    }
}

impl Hello {
    /// Whether this game has `feature`. All of them, when the daemon is too
    /// old to say.
    pub fn has(&self, feature: &str) -> bool {
        self.features
            .as_ref()
            .is_none_or(|f| f.iter().any(|x| x == feature))
    }
}

/// One thing that happened, pushed on `/api/events` as it happens.
///
/// Only live lines produce events. The initial parse replays the whole log,
/// and announcing three months of loot to a client that has just connected
/// would be noise, not news.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// "Taking a screenshot..." appeared in the log.
    ScreenshotTaken {
        /// The line's timestamp, in the log's clock.
        log_ts: i64,
        /// The same moment in this machine's clock — what the file's
        /// modification time will say. Converted with the offset in force
        /// when the line was seen, because the offset is remeasured on every
        /// live line.
        local_ts: i64,
    },
    /// You picked something up.
    Pickup(Pickup),
    /// A zone-in line. The parsed place name, `None` when the client's text
    /// did not parse to one.
    ZoneChanged { zone: Option<String>, raw: String },
    /// An inventory dump was folded in, so `/api/bags` has changed.
    BagsChanged,
    /// What packet collection has read or keeps changed, so
    /// `/api/collect` has: at most once a second. Only from a daemon built
    /// with collection (see [`Hello::collect`]).
    CollectChanged,
}

/// A pickup, as `/api/pickups` lists them and [`Event::Pickup`] announces them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pickup {
    /// The name as the client wrote it.
    pub item: String,
    /// When it was last picked up, in the log's clock.
    pub at: i64,
    /// How many arrived (for `/api/pickups`, inside the window asked for).
    pub count: u64,
    /// The corpse it came off, when the log named one.
    pub source: Option<String>,
    /// Whether it is still in your bags, as far as the log can tell: an item
    /// sold on pickup is gone, though its link can still be opened.
    pub held: bool,
    /// Where you were standing, parsed; `None` makes no claim.
    pub zone: Option<String>,
}

/// `GET /api/pickups?since=<log ts>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pickups {
    pub since: i64,
    pub pickups: Vec<Pickup>,
}

/// `GET /api/bags`: what the followed character's inventory dumps hold.
///
/// Read from the dump files themselves rather than the item-id record, which
/// remembers every id ever seen and so lists things long since sold. Each
/// file's age goes with it: a dump is evidence about the moment it was taken.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bags {
    pub character: String,
    pub server: String,
    pub sources: Vec<BagSource>,
    pub items: Vec<BagItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BagSource {
    pub file: String,
    pub age_seconds: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BagItem {
    /// The ungraded name, as the client wrote it.
    pub name: String,
    /// The key names are matched on: see `norrlog_core::drops::match_key`.
    pub key: String,
    /// Which grades are held: `0` for the plain item, `n` for `+n`.
    pub grades: Vec<u32>,
}

/// A panel another app asks the overlay to draw: `PUT /api/panels/{id}`.
///
/// The overlay's extension slot. The daemon stores and serves it and knows
/// nothing of what it says, so an app can put its prompt over the game
/// without the daemon taking on that app's job. A panel lapses `ttl_secs`
/// after it was last put, so an app that closes or crashes takes its panel
/// with it; an app keeps one up by putting it again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    pub title: String,
    /// A short line beside the title: counts, mostly.
    #[serde(default)]
    pub meta: String,
    pub rows: Vec<PanelRow>,
    /// Seconds the panel stays without being put again. Clamped to 5..=600.
    #[serde(default = "Panel::default_ttl")]
    pub ttl_secs: u32,
}

impl Panel {
    pub const fn default_ttl() -> u32 {
        60
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelRow {
    /// Left: the name of the thing.
    pub name: String,
    /// Right: what about it.
    #[serde(default)]
    pub value: String,
    /// An optional second line, left and right, in the quieter style.
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub note_value: Option<String>,
    /// Drawn in the highlight colour: something only you know.
    #[serde(default)]
    pub highlight: bool,
}

/// `GET /api/panels`: every panel still up, oldest put first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Panels {
    pub panels: Vec<PanelUp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelUp {
    pub id: String,
    #[serde(flatten)]
    pub panel: Panel,
}

/// `GET /api/update/latest`: the newest published release of the app, as
/// the project's GitHub releases list it. The daemon asks, because it has
/// the TLS stack the app is built without.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LatestRelease {
    /// `None` when there is no published release, or none could be read.
    pub release: Option<Release>,
    /// Why none could be read; `None` when there simply is none yet.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Release {
    /// The tag, such as `v0.2.0`.
    pub tag: String,
    pub name: String,
    /// The release notes, as written (Markdown).
    pub notes: String,
    /// The release's page, for a browser.
    pub url: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub size: u64,
}

/// `POST /api/update/fetch`: download one file of a release, and its
/// signature, for the app to check and install.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchUpdate {
    pub tag: String,
    pub asset: String,
}

/// Where a fetched update was put. Nothing about it is trusted yet: the app
/// checks the signature against the key it was built with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchedUpdate {
    pub path: String,
    /// The `.minisig` file's text.
    pub signature: String,
}

/// What a non-2xx answer carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tag is part of the contract: a client in another language reads
    /// `"type": "screenshot_taken"`, and a rename here would break it silently.
    #[test]
    fn events_are_tagged_in_snake_case() {
        let e = Event::ScreenshotTaken {
            log_ts: 10,
            local_ts: 12,
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["type"], "screenshot_taken");
        assert_eq!(v["local_ts"], 12);
        let p = Event::Pickup(Pickup {
            item: "Bone Chips".into(),
            at: 1,
            count: 1,
            source: None,
            held: true,
            zone: None,
        });
        assert_eq!(serde_json::to_value(&p).unwrap()["type"], "pickup");
        assert_eq!(
            serde_json::to_value(Event::BagsChanged).unwrap()["type"],
            "bags_changed"
        );
        // A hello from before `clock_offset` existed still reads.
        let old = r#"{"identity":"norrlogd","version":"0.1.0","api_version":1,"pid":1,"port":1,
            "started_at":0,"game":"g","log":"l","character":"","server":"","game_dir":null,
            "screenshots_dir":null,"clients":0,"idle_exit_secs":null}"#;
        assert_eq!(
            serde_json::from_str::<Hello>(old).unwrap().clock_offset,
            None
        );
        assert_eq!(serde_json::from_str::<Hello>(old).unwrap().zone, None);
        for e in [e, p, Event::BagsChanged] {
            let back: Event = serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap();
            assert_eq!(back, e);
        }
    }
}

/// `GET /api/daemon-log?since=N`: what the daemon has written to stderr,
/// from line `since` on.
///
/// Served by the daemon itself because nothing else is guaranteed to have
/// it: a daemon one app started outlives that app, and whoever opens a log
/// view later is not its parent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonLog {
    pub lines: Vec<DaemonLogLine>,
    /// Pass back as `since` to get only what came after.
    pub next: u64,
    /// Whether lines older than `since` had already been dropped.
    pub dropped: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonLogLine {
    pub seq: u64,
    pub text: String,
}

// ---- Dashboard --------------------------------------------------------------

/// `GET /api/lockouts`: the weekly and daily grid, and the void currency.
pub use norrlog_core::lockout::{LockoutCell, LockoutReport, VoidCurrency, VoidGrant, VoidTask};

/// `GET /api/session?scope=session|zone`: every fight since the session
/// began (or in this zone), merged into one.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionReply {
    pub summary: EncounterSummary,
    pub fights: usize,
    /// Seconds of combat, the denominator behind every rate in `summary`.
    pub combat_seconds: i64,
    pub session_start: i64,
}

// ---- Settings ---------------------------------------------------------------

/// `GET /api/logs`: the logs beside the followed one, and whose history is on
/// file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogsReply {
    pub dir: Option<String>,
    pub current: String,
    /// Null until the history database has been opened.
    pub following: Option<Following>,
    pub characters: Vec<KnownCharacter>,
    /// Most recently written first.
    pub logs: Vec<LogFile>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Following {
    pub character: Option<String>,
    pub server: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KnownCharacter {
    pub character: String,
    pub server: Option<String>,
    pub kills: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogFile {
    pub path: String,
    pub name: String,
    pub character: Option<String>,
    pub server: Option<String>,
    pub bytes: u64,
    /// Unix seconds.
    pub modified: i64,
    pub current: bool,
}

/// `GET /api/logs/status`: every log in the folder and how far behind each is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogsStatusReply {
    pub dir: Option<String>,
    /// Seconds between sweeps of the logs that are not followed.
    pub every: Option<u64>,
    /// Why nothing was looked at, when nothing was.
    pub why: Option<String>,
    /// Worst gap first.
    pub logs: Vec<LogStatusRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogStatusRow {
    pub path: String,
    pub name: String,
    pub player: String,
    pub server: String,
    pub followed: bool,
    pub bytes: u64,
    pub parsed: u64,
    pub behind: u64,
    pub last_seen: i64,
}

/// `GET /api/history`, as far as Settings reads it: which loadouts the kills
/// on file were made with. The kills carry more than this; it is ignored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryBrief {
    pub available: bool,
    pub reason: Option<String>,
    pub kills: Vec<KillBuild>,
    pub counts: HistoryCounts,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KillBuild {
    pub build: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryCounts {
    pub kills: u64,
    pub encounters: u64,
    pub levels: u64,
}

// ---- Encounters -----------------------------------------------------------

/// `GET /api/encounters`: one page of fights, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncounterPage {
    /// Fights matching the filters, of which this is `offset..`.
    pub total: usize,
    pub offset: usize,
    pub encounters: Vec<EncounterBrief>,
}

/// A fight as the list shows it. The daemon sends more (meters, tick series
/// and the like, empty in a list); a client reading a list needs only this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncounterBrief {
    pub id: u64,
    /// Named after whichever creature took the most damage; the rest are
    /// "+N more".
    pub title: String,
    /// Everything fought, hardest-hit first: what `title` hides, and what
    /// `search` matches.
    #[serde(default)]
    pub opponents: Vec<String>,
    pub zone: Option<String>,
    pub start: i64,
    pub end: i64,
    pub duration: i64,
    /// Both sides' damage, so not a meter's headline.
    pub total_damage: u64,
    pub damage_to_enemies: u64,
    pub your_damage: u64,
    pub your_dps: f64,
    pub your_healing: u64,
    pub your_damage_taken: u64,
    pub your_deaths: u64,
    pub kills: usize,
    pub loot_count: usize,
    pub coin_copper: u64,
    /// The class trio active at the time, e.g. "WAR/DRU/BRD".
    pub build: String,
    /// Instance tier from the zone name: 0 open world to 4 Refined.
    pub difficulty: u8,
}

/// `GET /api/mobs`: the same history, one row per creature.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MobPage {
    pub total: usize,
    pub offset: usize,
    pub mobs: Vec<MobRow>,
}

/// One creature within one fight: "how did I do against a skeletal monk".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MobRow {
    /// The fight it belongs to, so a row still opens the whole encounter.
    pub encounter_id: u64,
    pub name: String,
    pub zone: Option<String>,
    pub start: i64,
    /// The *fight's* duration. A creature inside a pull has no clock of its
    /// own: the log records when an actor last acted but never when it first
    /// did, and the timeline does not name targets. Reporting a share of the
    /// fight's seconds as "its" duration, or dividing damage by it to make a
    /// per-mob DPS, would be inventing the denominator. `shared_with` says
    /// how far off the fight's own figures are instead.
    pub duration: i64,
    pub build: String,
    pub difficulty: u8,
    pub damage_done_to_it: u64,
    pub damage_it_did: u64,
    pub kills: u32,
    pub loot: usize,
    pub resists: u64,
    /// Other creatures in the same fight. 0 means this row *is* the fight.
    pub shared_with: usize,
}

// ---------------------------------------------------------------------------
// One fight in full: `GET /api/encounters/{id}`, and the live meter in the
// snapshot. Moved here from the daemon's engine so the GPUI parser reads the
// detail through the same structs the daemon writes it with.

pub use norrlog_core::encounter::{
    AbilityStats, ActorStats, DeathRecord, Encounter, IncomingHit, LootRecord, MobBreakdown,
    Outcome, ResistTally, TimelineEffect, TimelineEvent, TimelineMark, DEATH_WINDOW,
};

/// `GET /api/procs`: how often each proc fired, per minute of combat.
pub use norrlog_core::procs::{ProcKind, ProcReport, ProcRow};
pub use norrlog_core::task::{
    Achievement, DialogueLine, StepCompletion, TaskDef, TaskRecord, TaskReport, TaskStepDef,
};

// ---------------------------------------------------------------------------
// Two parts of the snapshot (`/ws`, `GET /api/snapshot`) that the Character
// and Classes tabs read. Moved here from the daemon's engine.

/// Detected class with supporting evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassInfo {
    pub name: String,
    pub abbrev: String,
    pub score: f32,
    pub share: f32,
    pub reasons: Vec<String>,
    /// True when the game named this class (a `/who` row, or in live
    /// EverQuest the class channel) rather than it being read off the
    /// evidence. A share is how much of the evidence pointed one way;
    /// beside a line that says the word outright it is not a confidence in
    /// anything, so the apps say "stated" instead. Absent from older
    /// daemons, which read as not stated.
    #[serde(default)]
    pub stated: bool,
}

/// Career totals across every parsed encounter.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Totals {
    pub encounters: usize,
    /// Every point dealt by both sides. Includes enemies hitting you, so it is
    /// not the figure a damage meter usually wants.
    pub total_damage: u64,
    /// Damage your side put into the enemy — the meaningful headline number.
    pub damage_to_enemies: u64,
    pub your_damage: u64,
    pub your_healing: u64,
    pub your_damage_taken: u64,
    pub kills: usize,
    pub deaths: u64,
    pub items_looted: usize,
    /// Sessions seen in this log, and the seconds spent inside them. The
    /// denominator for any "per hour" figure, since the log's own span counts
    /// the days the game was closed.
    #[serde(default)]
    pub sessions: u32,
    #[serde(default)]
    pub played_seconds: i64,
    /// Coin taken directly from corpses.
    pub coin_copper: u64,
    /// Coin from items auto-sold on pickup — a large share of real income.
    pub coin_from_sales_copper: u64,
    /// Corpse coin plus sales.
    pub coin_total_copper: u64,
}

// Experience: `GET /api/experience`, `GET /api/class-levels` and `GET /api/aa`.
// The report is moved here from the daemon's engine; its parts, and the
// other two replies, are core's own types.

pub use norrlog_core::aa::{AaAbility, AaRank, AaReport};
pub use norrlog_core::classlevel::{ClassLevel, ClassLevelReport, LevelSource};
pub use norrlog_core::experience::{AaPurchase, ExpSource, LevelRecord, ZoneShare};

/// Level-progression analysis.
///
/// All experience figures are "percent of a level", because that is the only
/// unit the client reports. It is comparable across levels as *progress*, but
/// deliberately not as raw experience: 1% at level 50 is far more than 1% at
/// level 10.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExperienceReport {
    pub current_level: Option<u32>,
    /// Progress through the level: from the player's bar reading when they
    /// set one for this level, otherwise as the log counts it.
    pub current_percent: f64,
    /// As the log counts it, whatever the bar reading.
    #[serde(default)]
    pub counted_percent: f64,
    /// Whether `current_percent` starts from a bar reading.
    #[serde(default)]
    pub calibrated: bool,
    pub current_kills: u32,
    pub current_seconds: i64,
    pub rate_per_hour: f64,
    pub seconds_to_next_level: Option<i64>,
    pub average_seconds_per_level: Option<i64>,
    pub average_kills_per_level: Option<f64>,
    pub levels: Vec<LevelRecord>,
    pub best_zones: Vec<ExpSource>,
    pub best_mobs: Vec<ExpSource>,
    /// Alternate advancement ("ability points" in this client).
    pub aa_earned: u32,
    pub aa_unspent: u32,
    /// Points spent on purchases visible in the log. A floor on the
    /// character's lifetime spend: ranks bought before logging began cannot
    /// be seen, so this reads low by exactly that amount.
    pub aa_spent: u32,
    /// Ranks the character demonstrably holds but was never seen buying.
    pub aa_unlogged: Vec<AaPurchase>,
    /// The most those ranks can have cost, which bounds the gap above.
    pub aa_unlogged_cost_max: u32,
    /// Recent rate, over `aa_window_seconds`.
    pub aa_per_hour: f64,
    pub aa_window_seconds: i64,
    /// Rate across the whole period in which points were earned.
    pub aa_lifetime_per_hour: f64,
    pub aa_zones: Vec<ExpSource>,
    pub aa_purchases: Vec<AaPurchase>,
    /// Experience potions. These are charge-based rather than timed: each
    /// grants five doubled awards, and charges stack.
    pub aa_potions_used: u32,
    pub aa_potion_charges: u32,
    pub aa_potion_active: bool,
    pub aa_gains_doubled: u32,
    pub aa_gains_normal: u32,
    /// Share of awards that were doubled, 0.0–1.0.
    pub aa_doubled_share: f64,
    /// Average points per award: 1.0 with no potion, 2.0 with full coverage.
    pub aa_effective_multiplier: f64,
    /// Doubled awards from a potion that predated the log.
    pub aa_doubled_unaccounted: u32,
}

// Loot: `GET /api/loot[?session=1]` and `GET /api/loot/item?item=…`. Moved
// here from the daemon's engine, which writes them.

/// `GET /api/loot`, every item or (`?session=1`) this session's.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LootList {
    pub total: usize,
    pub items: Vec<LootTally>,
    /// When the current session began, in the log's clock; 0 before one has.
    /// Always reported, so a client can label the session from either list.
    pub session_start: i64,
    pub session_coin_copper: u64,
}

/// Coin of each kind, in copper. `income` is everything but `spent`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoinSplit {
    /// Off corpses, a group's split included.
    pub corpse: u64,
    /// Items sold as they were looted.
    pub autosold: u64,
    /// Items sold to a merchant.
    pub merchant: u64,
    /// Paid to merchants.
    pub spent: u64,
    pub income: u64,
}

/// One day's coin, for the history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoinDay {
    /// The date, `YYYY-MM-DD`, in the log's (the player's) clock.
    pub date: String,
    pub income: u64,
    pub spent: u64,
}

/// Coin made in one zone, all time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoinZone {
    pub zone: String,
    pub income: u64,
}

/// `GET /api/coin`: this session's coin and rate, and the running total
/// kept in the history.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CoinReport {
    /// When the session began and the log's clock now; 0 before a session.
    pub session_start: i64,
    pub now: i64,
    pub session: CoinSplit,
    /// Income per hour over the session, once it is five minutes old.
    pub per_hour: Option<u64>,
    /// Income in the last hour of the log's clock.
    pub last_hour: u64,
    /// Every log this character has on file, the one being read included.
    pub all_time: CoinSplit,
    /// The first coin on file, in the log's clock.
    pub since: Option<i64>,
    /// The last fourteen days with any coin, newest first.
    pub days: Vec<CoinDay>,
    /// The zones that paid best, most first.
    pub zones: Vec<CoinZone>,
}

/// Everything the log can say about one item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LootDetail {
    pub item: String,
    /// Items received. A stack of five counts as five.
    pub total: u64,
    /// Times it dropped and you took it. A stack of five counts as one.
    pub drops: u64,
    /// Times it dropped and you left it on the corpse. `drops + left` is how
    /// often it was seen at all. In live EverQuest, with no auto-sell, it is
    /// usually the larger of the two. 0 from older daemons.
    #[serde(default)]
    pub left: u64,
    pub first_seen: i64,
    pub last_seen: i64,
    /// Who dropped it, most drops first.
    pub sources: Vec<LootSource>,
    /// Where it was seen dropping: (zone, sightings, taken and left).
    pub zones: Vec<(String, u64)>,
    pub kept: u64,
    pub sold: u64,
    pub stored: u64,
    pub transmuted: u64,
    /// Sale proceeds across every time it was auto-sold.
    pub sold_total_copper: u64,
    pub sales: u64,
    pub best_sale_copper: u64,
    /// What a merchant charged you for one, if you ever bought it. Lets a drop
    /// be valued at replacement cost rather than only at what a vendor pays.
    pub buy_price_copper: Option<u64>,
    /// Stack sizes it arrived in: (size, times). Anything other than a single
    /// `(1, n)` means the item stacks, which is worth seeing.
    pub stacks: Vec<(u64, u64)>,
}

/// One creature's record of dropping an item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LootSource {
    pub mob: String,
    /// Times this creature dropped it and you took it.
    pub drops: u64,
    /// Times it dropped and you left it on the corpse. Still the creature
    /// dropping it, which is what a rate is about. 0 from older daemons.
    #[serde(default)]
    pub left: u64,
    /// Items received from it in total.
    pub quantity: u64,
    /// Times this creature died in a fight of yours — the denominator.
    pub kills: u64,
    /// `(drops + left) / kills`: sightings per kill. Both go on top, because
    /// the question is how often the creature drops the item, not how often
    /// you fancied picking it up.
    ///
    /// Not a probability, and it can exceed 1: the client writes one line per
    /// slot on the corpse, so a creature that drops two of an item yields two
    /// sightings from one kill. Two per kill is what happened, so the apps
    /// show it as "per kill", not a percentage. A floor the other way: a
    /// corpse you never opened still counts as a kill. `None` when no kill of
    /// this creature was observed, rather than a fabricated certainty.
    pub rate: Option<f64>,
    pub zones: Vec<String>,
    pub last: i64,
    /// The instance mode this row is about: `open`, `solo`, `group` or
    /// `instance`, or empty when the drop happened outside any fight with a
    /// zone, which leaves its tier unknown.
    ///
    /// A creature at two tiers is two rows. Its loot and its kill count both
    /// differ between them, and one rate over the pair would describe
    /// neither. Empty from older daemons.
    #[serde(default)]
    pub mode: String,
    /// The instance tier, 0 in the open world.
    #[serde(default)]
    pub difficulty: u8,
}

/// A looted item aggregated across the log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LootTally {
    pub item: String,
    /// Quantity actually taken. Zero for an item only ever left behind.
    pub count: u64,
    /// Times it was seen on a corpse and left there. In live EverQuest most
    /// of what drops is not picked up, so a list built on `count` alone is
    /// what you fancied carrying, not what the creatures dropped. 0 from
    /// older daemons.
    #[serde(default)]
    pub left: u64,
    pub sources: Vec<String>,
    pub last_seen: i64,
    pub sold_total_copper: u64,
    /// How many of this item met each fate. The same item is routinely both
    /// kept and auto-sold across a log, so this is a breakdown rather than a
    /// single verdict.
    pub kept: u64,
    pub sold: u64,
    pub stored: u64,
    pub transmuted: u64,
    /// Containers it was auto-routed into.
    pub stored_in: Vec<String>,
    /// Items it was combined into on pickup.
    ///
    /// Kept apart from `stored_in` because the two are different facts that
    /// happen to share a field in the log line: "Dragon Hoard" is where an
    /// item sits, "Whitened Treant Fists +2" is what it became. Two items in
    /// this log met both fates, and merging them read as nonsense.
    pub transmuted_into: Vec<String>,
}

// ---------------------------------------------------------------------------
// `GET /api/item?name=…`: an item's hover card. eqdb's answer and the copy
// bundled in the daemon ride together, and a card prefers eqdb field by
// field. Read leniently, as the spell card is: eqdb's reply is passed
// through untouched.

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemLookup {
    /// The name asked about, graded `+N` folded off.
    #[serde(default)]
    pub name: String,
    /// `eqdb`, `bundled` or `unknown` (no card).
    #[serde(default)]
    pub source: String,
    /// The eqdb origin the daemon is set to use; absent when the lookup is off.
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub eqdb: Option<EqdbItemPage>,
    #[serde(default)]
    pub wiki: Option<WikiItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EqdbItemPage {
    #[serde(default)]
    pub matches: Vec<EqdbItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EqdbItem {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub icon: Option<SpriteIcon>,
    #[serde(default)]
    pub stats: Option<EqdbItemStats>,
    /// Lists whose entries name an npc, a merchant or an item depending on
    /// the list; kept loose and read by [`EqdbItem::named`].
    #[serde(default)]
    pub sources: Vec<serde_json::Value>,
    #[serde(default)]
    pub vendors: Vec<serde_json::Value>,
    #[serde(default)]
    pub rewarded_by: Vec<serde_json::Value>,
    #[serde(default)]
    pub used_in: Vec<serde_json::Value>,
}

impl EqdbItem {
    /// What an entry in one of the lists is called: the npc for a drop, the
    /// merchant for a vendor, the name for a quest or recipe.
    pub fn named(v: &serde_json::Value) -> String {
        for k in ["npc", "merchant", "name"] {
            if let Some(s) = v.get(k).and_then(|s| s.as_str()) {
                return s.to_string();
            }
        }
        v.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| v.to_string())
    }
}

/// One cell of an icon sheet, served by `/api/item-icon?path=…`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpriteIcon {
    pub path: String,
    /// The cell's offset into the sheet, as CSS writes it: zero or negative.
    pub x: i32,
    pub y: i32,
    #[serde(default = "icon_cell")]
    pub size: u32,
}

fn icon_cell() -> u32 {
    40
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EqdbItemStats {
    /// Stat name to value, in the site's order.
    #[serde(default)]
    pub stats: serde_json::Map<String, serde_json::Value>,
}

/// The copy bundled in the daemon (`/api/wiki` holds them all).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WikiItem {
    #[serde(default)]
    pub name: String,
    /// A `data:image/png;base64,…` URI.
    #[serde(default)]
    pub icon: Option<String>,
    /// The game client's own tooltip text.
    #[serde(default)]
    pub stats: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// The 16 classes, in the order the spell file lists their levels.
pub use norrlog_core::class::{Class, CLASS_CANNOT_CAST};

// ---------------------------------------------------------------------------
// `GET /api/spell?name=…`: a spell's hover card. Read leniently: eqdb's reply
// is passed through by the daemon, so every field it might leave out is
// defaulted rather than failing the whole card.

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpellLookup {
    #[serde(default)]
    pub name: String,
    /// `eqdb`, `local` (the spell file only) or `unknown` (no card).
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub eqdb: Option<EqdbSpell>,
    #[serde(default)]
    pub local: Option<LocalSpell>,
}

/// eqdb's spell, or a page of name matches when it was asked by name.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EqdbSpell {
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mana: u64,
    #[serde(default)]
    pub endurance: u64,
    #[serde(default)]
    pub cast_time: Option<SpellTime>,
    #[serde(default)]
    pub recast: Option<SpellTime>,
    #[serde(default)]
    pub duration: Option<SpellTime>,
    #[serde(default)]
    pub classes: Vec<SpellClass>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub matches: Vec<EqdbSpell>,
}

impl EqdbSpell {
    /// The spell itself, or the first match when this is a page of them.
    pub fn resolved(&self) -> Option<&EqdbSpell> {
        if self.id.is_some() {
            Some(self)
        } else {
            self.matches.first()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpellTime {
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpellClass {
    pub class: String,
    pub level: u32,
}

/// What the daemon's own spell file says.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalSpell {
    #[serde(default)]
    pub id: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_charm: bool,
    /// Level per class in `Class::ALL` order; `CLASS_CANNOT_CAST` for never.
    #[serde(default)]
    pub classes: Vec<u8>,
}

/// `GET /api/encounters/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncounterDetail {
    pub summary: EncounterSummary,
    pub encounter: Encounter,
    /// Creatures you charmed in this fight.
    pub charmed_pets: Vec<ActorStats>,
    /// Everything that fought for you, summoned pets included. Kept beside
    /// `charmed_pets` rather than replacing it: uptime and breaks only mean
    /// something for charms.
    pub your_pets: Vec<ActorStats>,
    pub your_damage_with_pets: u64,
}

/// `GET /api/encounters/session`: every fight of this session as one, shaped
/// like a fight's detail. Rates are per second of combat.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDetail {
    #[serde(flatten)]
    pub detail: EncounterDetail,
    pub fights: usize,
    pub combat_seconds: i64,
    pub session_start: i64,
}

/// One row of a live damage meter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeterRow {
    pub name: String,
    pub key: String,
    pub damage: u64,
    pub dps: f64,
    /// Fraction of the encounter's total damage, 0.0–1.0. Drives bar widths.
    pub share: f64,
    /// Healing done, and its share of all healing in the fight.
    pub healing: u64,
    pub hps: f64,
    pub heal_share: f64,
    /// Damage absorbed, and its share of all damage absorbed.
    pub damage_taken: u64,
    pub taken_share: f64,
    pub healing_received: u64,
    /// Combined crit rate across all mechanisms. Diluted by damage shields,
    /// which never crit — prefer `crit_by_kind` when the mechanism matters.
    pub crit_rate: f64,
    /// Per-mechanism crit: (kind, hits, crits, rate).
    pub crit_by_kind: Vec<(String, u64, u64, f64)>,
    /// What produced the crits: (flag, count). `Slay Undead` is a separate
    /// mechanism from an ordinary `Critical` and the melee rate alone cannot
    /// say which one a paladin's biggest hits came from.
    pub crit_by_flag: Vec<(String, u64)>,
    /// Extra-attack and reaction flags, as (flag, swings), most frequent
    /// first — Flurry, Riposte, Rampage, Finishing Blow. Counted over hits and
    /// misses alike; see `ActorStats::swings_by_flag`.
    #[serde(default)]
    pub swings_by_flag: Vec<(String, u64)>,
    /// Killing-blow finishers — Assassinate, Headshot, Decapitate — as (flag,
    /// hits, damage), most damage first. Kept out of `swings_by_flag`: they
    /// are not extra attacks.
    #[serde(default)]
    pub finishers: Vec<(String, u64, u64)>,
    /// Melee swings, the denominator those flags are a rate against.
    #[serde(default)]
    pub melee_swings: u64,
    /// What became of this actor's own swings: (outcome, count), covering
    /// landed, missed, and each way a target turned one aside.
    #[serde(default)]
    pub offence_outcomes: Vec<(String, u64)>,
    /// The same for swings aimed at this actor — its defence.
    #[serde(default)]
    pub defence_outcomes: Vec<(String, u64)>,
    /// Heals cast and how many crit. Kept apart from `crit_rate`, which is
    /// damage: a healer who never swings would otherwise have no crit rate.
    pub heals: u64,
    pub heal_crits: u64,
    pub heal_crit_rate: f64,
    /// Overhealing, over the number of heals that stated a pre-cap figure.
    ///
    /// `over_heal_measured` is below `heals` whenever the client wrote only one
    /// number, so this is a floor: the real waste is higher by whatever the
    /// unmeasured heals spilled. The denominator travels with the figure so the
    /// UI cannot present it as a share of all healing.
    pub over_healing: u64,
    pub healing_attempted: u64,
    pub over_heal_measured: u64,
    pub accuracy: f64,
    /// True when this actor is the logging character.
    pub is_you: bool,
    /// True when the logging character has damaged this actor, i.e. it is an
    /// opponent rather than an ally.
    pub is_enemy: bool,
    /// True when this actor fought for you — charmed or summoned. Takes
    /// precedence over `is_enemy` in the UI: a charmed creature is an enemy by
    /// origin but fights for you, and its damage counts toward your total.
    pub is_pet: bool,
    /// At least two creatures in the fight answered to this name, so the row's
    /// numbers pool them and cannot be read as one creature's. See
    /// `ActorStats::name_shared`.
    #[serde(default)]
    pub name_shared: bool,
    /// When this actor last dealt or took damage, in the log's clock. Compare
    /// against the encounter's `end` for seconds since; see
    /// `ActorStats::last_action`.
    #[serde(default)]
    pub last_action: i64,
    /// Seconds this actor spent stunned in the fight, and the stuns behind it.
    /// Only ever populated for you — the client states nobody else's.
    #[serde(default)]
    pub stunned_seconds: i64,
    #[serde(default)]
    pub stuns: u32,
    #[serde(default)]
    pub stuns_avoided: u32,
    /// "charmed", "summoned", "pet", or absent when this is not a pet.
    ///
    /// Charmed and summoned are worth telling apart on screen: a charm can
    /// break and a summoned pet cannot, so they demand different amounts of
    /// attention. The plain "pet" is the honest third answer — the creature
    /// fights for you, and nothing in the log says which kind it is. A pet
    /// with a generated name that was never asked `/pet leader` lands here.
    pub pet_kind: Option<String>,
    /// The player this pet fights for, including other people's pets. Absent
    /// for anything that is not a pet.
    pub pet_owner: Option<String>,
    /// "player", "mercenary" or "pet": what this name is, by the user's mark
    /// or by what the log showed it do (`norrlog_core::roster`). Absent when
    /// nothing says, which is every creature you fought.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Whether `role` is the user's mark rather than the log's evidence.
    #[serde(default)]
    pub role_marked: bool,
    /// The class, full name ("Shadow Knight"): yours from what the log says,
    /// anyone else's from the user's mark. Absent when nobody said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// A mercenary's job as the user marked it: "healer", "tank", "melee"
    /// or "caster".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merc_type: Option<String>,
    /// Damage this actor dealt while charmed by you.
    pub pet_damage: u64,
}

/// The sixteen classes as (name, abbreviation), in the game's order, for
/// the meter's class mark and its tag.
pub const CLASSES: [(&str, &str); 16] = [
    ("Warrior", "WAR"),
    ("Cleric", "CLR"),
    ("Paladin", "PAL"),
    ("Ranger", "RNG"),
    ("Shadow Knight", "SHD"),
    ("Druid", "DRU"),
    ("Monk", "MNK"),
    ("Bard", "BRD"),
    ("Rogue", "ROG"),
    ("Shaman", "SHM"),
    ("Necromancer", "NEC"),
    ("Wizard", "WIZ"),
    ("Magician", "MAG"),
    ("Enchanter", "ENC"),
    ("Beastlord", "BST"),
    ("Berserker", "BER"),
];

/// The mercenary jobs as (stored value, menu label, tag).
pub const MERC_TYPES: [(&str, &str, &str); 4] = [
    ("healer", "Healer", "healer"),
    ("tank", "Tank", "tank"),
    ("melee", "Melee DPS", "melee dps"),
    ("caster", "Caster DPS", "caster dps"),
];

/// "ROG" for "Rogue".
pub fn class_abbrev(name: &str) -> Option<&'static str> {
    CLASSES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, a)| *a)
}

/// A compact view of one fight, for lists and the overlay.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncounterSummary {
    pub id: u64,
    pub title: String,
    /// Everything you fought, hardest-hit first. `title` names one of these
    /// and hides the rest behind "+N more"; this is what makes those findable,
    /// and it is what `search` matches against.
    #[serde(default)]
    pub opponents: Vec<String>,
    pub zone: Option<String>,
    pub start: i64,
    pub end: i64,
    pub duration: i64,
    /// Every point dealt by both sides. Includes enemies hitting you, so it is
    /// not the figure a damage meter usually wants.
    pub total_damage: u64,
    /// Damage your side put into the enemy — the meaningful headline number.
    pub damage_to_enemies: u64,
    pub your_damage: u64,
    pub your_dps: f64,
    pub your_hps: f64,
    pub your_healing: u64,
    /// Damage you absorbed. Surfaced alongside output so a fight that went
    /// badly is visible, not just one that went well.
    pub your_damage_taken: u64,
    pub your_deaths: u64,
    /// Share of the fight your charms held, 0.0–1.0.
    pub charm_uptime: f64,
    pub charm_breaks: u32,
    pub kills: usize,
    pub loot_count: usize,
    pub coin_copper: u64,
    /// The class trio active when this was fought, e.g. "WAR/DRU/BRD".
    ///
    /// Resolved per encounter rather than looked up later: a build changes over
    /// a character's life, so which one fought a given fight is only knowable
    /// from its own timestamp.
    pub build: String,
    /// Instance tier from the zone name — 0 for open world, 4 for Refined.
    pub difficulty: u8,
    /// Populated for the live encounter and on demand; empty in long lists.
    pub meter: Vec<MeterRow>,
    /// Your output grouped by mechanism, populated alongside `meter`.
    #[serde(default)]
    pub outgoing_groups: Vec<AbilityGroup>,
    /// What was shrugged off, populated alongside `meter`.
    #[serde(default)]
    pub resists: Vec<ResistTally>,
    /// Per-creature split, populated alongside `meter`.
    #[serde(default)]
    pub mobs: Vec<MobBreakdown>,
    /// The fight's damage on a time axis, one number per second.
    #[serde(default)]
    pub tick_series: TickSeries,
}

/// Damage per second of the fight, split by side.
///
/// Four runs of the same length, index 0 being the fight's first second, so a
/// reader can add them or subtract them without lining anything up. Every run
/// is zero-filled to the fight's length: a second nobody did anything in is a
/// reading, and leaving it out would draw a lull as a straight line between
/// the peaks either side of it.
///
/// Raw per-second totals, not a smoothed rate. A one-second bucket is spiky
/// enough to be unreadable on its own -- a two-handed swing lands in one
/// second and nothing lands in the next -- so the chart rolls a window over
/// it. Which window is a display choice and belongs where the display is;
/// what happened in each second is a fact and belongs here.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TickSeries {
    /// Whether these describe one continuous fight; see
    /// [`norrlog_core::encounter::Encounter::ticks_retained`].
    pub retained: bool,
    /// Your own damage.
    pub you: Vec<u32>,
    /// Your pets', charmed or summoned.
    pub pets: Vec<u32>,
    /// Everyone else on your side, and their pets.
    pub allies: Vec<u32>,
    /// What landed on you.
    pub incoming: Vec<u32>,
}

/// Your damage under one mechanism — Spell, Melee or Other.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbilityGroup {
    pub group: String,
    pub damage: u64,
    /// Share of your damage in this fight, 0.0–1.0.
    pub share: f64,
    /// This group's damage over the fight's whole length.
    ///
    /// Over the *fight*, not over the time the group was being used, so the
    /// three groups add up to `your_dps` and can be read against it and
    /// against each other. A melee figure divided by the seconds you were
    /// actually swinging would be a bigger, truer-sounding number that no
    /// longer answers "where is my damage coming from" — it would rank a
    /// weapon you drew twice above the one you held all fight.
    pub dps: f64,
    /// Abilities within the group, biggest first.
    pub abilities: Vec<GroupedAbility>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupedAbility {
    pub name: String,
    pub damage: u64,
    pub hits: u64,
    pub crits: u64,
    pub max: u64,
    pub average: f64,
    /// Times it was cast, which is not `hits`; see [`AbilityStats::casts`](norrlog_core::encounter::AbilityStats::casts).
    /// Zero for anything swung rather than cast.
    pub casts: u64,
    /// Share of its own group, so bars read within the group.
    pub share: f64,
    /// This ability's damage over the fight's whole length.
    ///
    /// Same denominator as [`AbilityGroup::dps`] and for the same reason: a
    /// group's abilities sum to the group, and the groups sum to `your_dps`.
    /// A dot's damage spread over the fight is what it contributed to the
    /// fight; spreading it over its own uptime instead would say something
    /// about the spell rather than about this pull.
    pub dps: f64,
}
// ---------------------------------------------------------------------------
// Tradeskills: `GET /api/tradeskills` is core's report; `GET /api/drops`
// supplies where a component drops. Forage: `GET /api/forage`, moved here
// from the daemon's record.

pub use norrlog_core::class_module::{CooldownState, SongState};
pub use norrlog_core::drops::{DropReport, DropSighting, ItemDrops};
pub use norrlog_core::game::Game;
pub use norrlog_core::on_others::OnOther;

/// What the class module for the character's class shows: the buffs it keeps
/// up, the abilities it times, and its own panel. Carried on the snapshot as
/// `class_panel`, absent when the class has no module or it is switched off.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClassPanel {
    pub class: String,
    pub about: String,
    #[serde(default)]
    pub buffs: Vec<WatchedBuff>,
    #[serde(default)]
    pub slots: Vec<SlotState>,
    #[serde(default)]
    pub cooldowns: Vec<CooldownRow>,
    /// Which of the panels below this class has: "melody", "backstab",
    /// "on_targets".
    #[serde(default)]
    pub panel: Option<String>,
    #[serde(default)]
    pub melody: Vec<SongState>,
    /// Your slows, malos and dots on whatever you are fighting.
    #[serde(default)]
    pub on_targets: Vec<OnOther>,
    #[serde(default)]
    pub backstab: Option<AbilityShare>,
    /// What other classes put on you, whatever yours: the bard and shaman
    /// epics.
    #[serde(default)]
    pub external: Vec<ExternalTimer>,
}

/// An effect another class's click puts on you, and when it comes next.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExternalTimer {
    /// The spell.
    pub name: String,
    /// "Bard epic".
    pub label: String,
    /// On you now.
    pub up: bool,
    /// Seconds left on you, when it is up and its length is known.
    pub remaining: Option<i64>,
    /// Who cast it last.
    pub caster: Option<String>,
    /// Seconds until that caster can click it again, by its recast; 0 when
    /// it is due. None when no cast has been seen lately.
    pub next_in: Option<i64>,
}

/// A buff the module keeps up, and whether it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WatchedBuff {
    /// As the module names it, without a rank.
    pub name: String,
    /// The buff that matched, rank and all, when one is up.
    #[serde(default)]
    pub buff: Option<String>,
    #[serde(default)]
    pub remaining: Option<i64>,
    /// Shown as a warning while it is not up.
    #[serde(default)]
    pub warn: bool,
    /// The module's note on it, such as what it does not stack with.
    #[serde(default)]
    pub note: Option<String>,
}

/// One of several buffs that run one at a time, and which is running.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SlotState {
    pub label: String,
    #[serde(default)]
    pub running: Option<String>,
    #[serde(default)]
    pub remaining: Option<i64>,
    #[serde(default)]
    pub empty: String,
}

/// An ability's timer, with the module's grouping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CooldownRow {
    #[serde(flatten)]
    pub state: CooldownState,
    #[serde(default)]
    pub group: String,
}

/// One ability's part of your damage in a fight.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AbilityShare {
    pub ability: String,
    pub damage: u64,
    pub hits: u64,
    pub crits: u64,
    /// Of your damage in the fight, 0..1.
    pub share: f64,
    /// Whether the fight is still going.
    #[serde(default)]
    pub live: bool,
    /// Of these hits, the finishers (a rogue's Assassinate): (flag, hits,
    /// damage).
    #[serde(default)]
    pub finishers: Vec<(String, u64, u64)>,
}
pub use norrlog_core::tradeskill::{
    ComponentUse, CostBasis, CostComponent, CraftRecord, ItemPrice, LearnedRecipe, RecipeCost,
    RecipeSpend, SkillCost, SkillProgress, SkillSegment, TradeskillReport, VendorPrice,
};

/// What forage has yielded, per zone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForageReport {
    pub note: String,
    pub source: String,
    pub zones: Vec<ForageZoneRow>,
    /// Attempts made before the log announced any zone.
    pub unplaced: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForageZoneRow {
    pub zone: String,
    pub game: String,
    pub attempts: u64,
    pub hits: u64,
    pub empty: u64,
    pub first_seen: i64,
    pub last_seen: i64,
    pub items: Vec<ForagedItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForagedItem {
    pub item: String,
    pub times: u64,
}

// ---------------------------------------------------------------------------
// Sky: `GET /api/sky[?refresh=1]` is core's `SkyReport` with the item site's
// account of the same quests merged in under `site`. `GET /api/item-brief`
// answers the icons and links a row needs.

pub use norrlog_core::skyquest::{
    BossKills, GiverLine, IslandProgress, SkyItemProgress, SkyQuestProgress, SkyReport,
};

/// The `/api/sky` reply: the report, and the site beside it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkyReply {
    #[serde(flatten)]
    pub report: SkyReport,
    #[serde(default)]
    pub site: Option<SkySite>,
}

/// The item site's record of the Plane of Sky, or why there is none.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkySite {
    #[serde(default)]
    pub ok: bool,
    /// Lookups are switched off.
    #[serde(default)]
    pub off: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// The site's origin, which item links are built from.
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub age_seconds: i64,
    /// Our quest names the site has no record of.
    #[serde(default)]
    pub missing: Vec<String>,
    #[serde(default)]
    pub quests: std::collections::HashMap<String, SiteQuest>,
    #[serde(default)]
    pub drops: std::collections::HashMap<String, SiteDrop>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SiteQuest {
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub disagrees: Vec<String>,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub contributors: Option<u64>,
    #[serde(default)]
    pub dialogue: Option<Vec<SiteLine>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteLine {
    #[serde(default)]
    pub speaker: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SiteDrop {
    #[serde(default)]
    pub looted: Option<u64>,
    #[serde(default)]
    pub sources: Vec<SiteDropSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteDropSource {
    pub npc: String,
    #[serde(default)]
    pub island: Option<String>,
    #[serde(default)]
    pub looted: Option<u64>,
}

/// `GET /api/item-brief?names=a|b`: per name, an icon cell, the slug and
/// whether the site has a page.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemBriefReply {
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub items: std::collections::HashMap<String, ItemBrief>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemBrief {
    #[serde(default)]
    pub icon: Option<SpriteIcon>,
    #[serde(default)]
    pub on_site: bool,
    #[serde(default)]
    pub slug: String,
}

// Tells: `GET /api/tells`, core's report.
pub use norrlog_core::tells::{Conversation, TellMessage, TellReport};

// ---------------------------------------------------------------------------
// Alerts: `GET /api/alerts`, `POST /api/alerts`, `POST /api/alerts/delete`
// and the feed, `GET /api/lines?since=N`. Fires ride on the snapshot.

pub use norrlog_core::alert::{with_you, AlertFire, AlertRule, SignalKind, Sound, Trigger};

/// `GET /api/alerts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AlertsReply {
    #[serde(default)]
    pub rules: Vec<AlertRule>,
    /// False when the daemon has no database: rules die with it.
    #[serde(default)]
    pub persisted: bool,
}

/// One line as the alerts view sees it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogLine {
    /// Monotonic, so a client can ask for only what it has not seen.
    pub seq: u64,
    pub at: i64,
    /// The line with the client's timestamp prefix removed.
    pub text: String,
}

/// `GET /api/lines?since=N`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LinesReply {
    #[serde(default)]
    pub lines: Vec<LogLine>,
    #[serde(default)]
    pub live: bool,
}

// ---------------------------------------------------------------------------
// Bestiary: `GET /api/bestiary` is core's report, merged across every log on
// file for the game being followed.

pub use norrlog_core::bestiary::{
    BestiaryReport, ConsideredLevel, CreatureKind, MeleeAgainst, NpcCast, NpcProfile,
};
pub use norrlog_core::zone::{Mode, TIER_NAMES};

// ---------------------------------------------------------------------------
// Log search: `GET /api/search`.

/// One line that matched.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    /// 1-based, counted in the file, so a later search can ask for what lies
    /// before it.
    pub line: u64,
    /// The client's timestamp, as written: `Fri Nov 13 13:36:13 2026`. Empty
    /// for a line without one.
    pub stamp: String,
    /// The rest of the line.
    pub text: String,
    /// Where the query matched in `text`, as byte ranges `[start, end)`.
    #[serde(default)]
    pub marks: Vec<[usize; 2]>,
}

/// The newest matches in one log, newest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchReply {
    #[serde(default)]
    pub hits: Vec<SearchHit>,
    /// Every match in the log (before `before`, when given), of which `hits`
    /// are the newest.
    #[serde(default)]
    pub total: u64,
    /// The file searched, by name.
    #[serde(default)]
    pub log: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub seconds: f64,
    /// Why nothing was searched: a pattern that does not compile, a log that
    /// is not there.
    #[serde(default)]
    pub error: Option<String>,
}

/// The achievements dump's types, for `GET /api/achievements`.
pub use norrlog_core::achievements;
pub use norrlog_core::questline::{LineState, Make, Need, QuestlineReport, Ready};

/// `GET /api/questlines`: the quest lines there are, and one of them
/// evaluated against the log and the bags.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestlineReply {
    /// Id and name of each.
    pub questlines: Vec<(String, String)>,
    pub report: norrlog_core::questline::QuestlineReport,
}

/// `GET /api/achievements`: this character's achievements dump, with the
/// named kills the log shows since it was written.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AchievementsReply {
    /// A dump was found for this character.
    pub read: bool,
    /// How old it is, in seconds.
    pub age_seconds: Option<u64>,
    /// Objectives the dump has open that the log shows killed since.
    pub killed_since: usize,
    pub categories: Vec<norrlog_core::achievements::Category>,
}

/// `POST /api/questlines/tick`: tick a line by hand, or take the tick off.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestlineTick {
    pub line: String,
    pub on: bool,
}

/// `GET /api/questlines/here`: what the quest lines still want from the zone
/// you are in (or `?zone=`), for the overlay's "Quest items here".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestlineHere {
    /// The place, as the client named it; `None` before the log says.
    pub zone: Option<String>,
    pub items: Vec<Need>,
}

/// `GET /api/collect`: what the packet reader is doing and what it has read
/// this session. Only a daemon built with the `collect` feature serves it.
///
/// The game's traffic is read by a separate capture helper, `norrlog-sniff`,
/// and decoded here: the items, tradeskill recipes, tasks and NPC locations
/// the server sends. With [`save`](Self::save) on, each sighting is kept in a
/// local store that eqdb and eqldb import from; nothing is sent anywhere.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectState {
    /// The helper is running and its traffic is being read.
    pub running: bool,
    /// What it is doing, or why it is not, in a sentence for the player.
    pub why: String,
    /// The capture helper in use, when one was found.
    pub helper: Option<String>,
    /// The game whose layout items are read with and whose records they
    /// become: `eq` or `eql`, as the store names them. `None` until the log
    /// being followed says, and until then nothing is saved.
    pub game: Option<String>,
    /// Keep what is read in the local store. Remembered across restarts.
    pub save: bool,
    /// Write the game's own traffic to a capture file, to read again later.
    /// Remembered across restarts. The file holds guild chat and other
    /// players' names, so it stays on this machine.
    pub record: bool,
    /// UDP datagrams seen this session, the game's or not.
    pub datagrams: u64,
    /// Connections that carried the game's protocol, and of those, the ones
    /// seen from their start, whose checksums can be checked. Fewer of the
    /// second means a connection was open before reading began; zoning
    /// fixes it.
    pub game_connections: usize,
    pub keyed_connections: usize,
    pub crc_failures: u64,
    /// Distinct items this session, and every sighting of them.
    pub items: usize,
    pub item_sightings: u64,
    /// Distinct recipes and tasks this session.
    pub recipes: usize,
    pub tasks: usize,
    /// What has been read, newest first, a few hundred of each at most.
    pub recent_items: Vec<CollectSeen>,
    pub recent_recipes: Vec<CollectSeen>,
    pub recent_tasks: Vec<CollectSeen>,
    /// The same, only what no site has yet ([`CollectSeen::new`]).
    pub new_items: Vec<CollectSeen>,
    pub new_recipes: Vec<CollectSeen>,
    pub new_tasks: Vec<CollectSeen>,
    /// How many of this session's are new altogether, beyond the lists' cap.
    pub new_item_count: usize,
    pub new_recipe_count: usize,
    pub new_task_count: usize,
    /// NPC locations read this session (EverQuest only), and in how many
    /// zones.
    pub npcs: usize,
    pub npc_zones: usize,
    pub saving: CollectSaving,
    pub recording: CollectRecording,
}

/// One item, recipe or task read this session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectSeen {
    /// The game's id for it.
    pub id: u32,
    pub name: String,
    /// What else is worth a glance: a recipe's skill and trivial, a task's
    /// levels and steps.
    pub detail: String,
    /// An item's icon number, 0 for anything else. The sites serve the
    /// sheets the icons are cut from.
    pub icon: u32,
    /// An item's main stats in short lines; a recipe's components; a task's
    /// steps.
    pub lines: Vec<String>,
    /// Sightings this session.
    pub times: u32,
    /// The last sighting, Unix seconds.
    pub last: f64,
    /// No site has it yet: not in the local store, or changed since a site
    /// took it. Rechecked every few seconds, so what a site imports drops
    /// out while the game is played. Always true while the game is unknown.
    pub new: bool,
}

/// Where keeping what is read stands.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectSaving {
    /// The store file, once opened.
    pub path: Option<String>,
    /// This session: records added, and records a sighting changed.
    pub new: usize,
    pub changed: usize,
    /// What the store holds altogether.
    pub totals: Vec<CollectTotal>,
    /// Why nothing is being kept, when saving is on but cannot happen.
    pub error: Option<String>,
}

/// Records of one kind for one game in the store.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectTotal {
    /// `eq` or `eql`.
    pub game: String,
    /// `item`, `recipe`, `task`, `npc` or `zone`.
    pub kind: String,
    pub records: i64,
    /// Not taken by a site yet.
    pub pending: i64,
}

/// Where recording the game's traffic stands.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectRecording {
    /// The file being written, or last written.
    pub path: Option<String>,
    /// Datagrams written, from how many of the game's connections, and the
    /// file's size.
    pub datagrams: u64,
    pub connections: usize,
    pub bytes: u64,
    /// Why recording stopped; switching it off and on again retries.
    pub error: Option<String>,
}

/// `PUT /api/collect/settings`: switch keeping or recording on or off. A
/// field left out is left as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectSettings {
    pub save: Option<bool>,
    pub record: Option<bool>,
}
