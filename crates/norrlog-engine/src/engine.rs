//! The analysis engine: owns every stateful piece of the pipeline and
//! publishes an immutable [`Snapshot`] for the API and overlay to read.
//!
//! Keeping all mutable state behind one struct means the HTTP layer never
//! touches a parser or tracker directly; it reads a cheap clone of the latest
//! snapshot. That keeps request handling lock-free apart from a brief read.

use norrlog_core::aa::{AaCatalog, AaReport};
use norrlog_core::alert::{AlertBook, AlertFire, AlertRule, Signal};
use norrlog_core::bestiary::{BestiaryReport, HealthSample};
use norrlog_core::class::{ClassDetector, ClassScore};
use norrlog_core::drops::DropReport;
use norrlog_core::encounter::{Encounter, EncounterTracker};
use norrlog_core::experience::{ExpTracker, LevelRecord};
use norrlog_core::feed::{Context, Observer};
use norrlog_core::game::Game;
use norrlog_core::lockout::{LockoutReport, LockoutTracker};
use norrlog_core::npc::NpcTracker;
use norrlog_core::procs::{ProcRegistry, ProcReport, ProcTracker};
use norrlog_core::roster::Role;
use norrlog_core::skyquest::{SkyQuestDef, SkyReport, SkyTracker};
use norrlog_core::spell::{BuffMark, SpellDb, SpellResolver};
use norrlog_core::task::{TaskDef, TaskReport, TaskTracker};
use norrlog_core::tells::{TellReport, TellTracker};
use norrlog_core::tradeskill::TradeskillReport;
use norrlog_core::{Event, LogEntry, Parser, SpellbookChangeKind};
use serde::Serialize;
use std::collections::VecDeque;
use std::path::Path;

pub use norrlog_api::{AbilityGroup, EncounterSummary, GroupedAbility, MeterRow, TickSeries};

/// A charm that failed to take, for the resist overlay.
#[derive(Debug, Clone, Serialize)]
pub struct CharmFailure {
    pub at: i64,
    pub target: String,
    /// "resisted", "immune" or "unaffected".
    pub kind: &'static str,
    pub spell: String,
}

/// Read back from a checkpoint with `kind` owned, then interned: a derived
/// `Deserialize` would tie a `&'static str` to the deserializer's lifetime.
impl<'de> serde::Deserialize<'de> for CharmFailure {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Read {
            at: i64,
            target: String,
            kind: String,
            spell: String,
        }
        let r = Read::deserialize(d)?;
        Ok(CharmFailure {
            at: r.at,
            target: r.target,
            kind: norrlog_core::statics::intern(&r.kind),
            spell: r.spell,
        })
    }
}

/// What the charm overlay shows.
#[derive(Debug, Clone, Serialize)]
pub struct CharmReport {
    /// Most recent failures first.
    pub failures: Vec<CharmFailure>,
    /// Creatures charmed right now.
    pub charmed: Vec<String>,
    /// Charm uptime for the fight in progress, 0.0–1.0.
    pub uptime: f64,
    pub breaks: u32,
    /// Failures within the last minute, for an at-a-glance "it is not landing".
    pub recent_failures: usize,
}

/// An active buff with its remaining time.
#[derive(Debug, Clone, Serialize)]
pub struct BuffInfo {
    pub spell_id: u32,
    pub name: String,
    pub remaining: Option<i64>,
    pub total: Option<i64>,
    /// Seconds past its listed duration, for a buff kept on by the game's
    /// overrun allowance (`Profile::buff_overrun`); `remaining` is then 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrun: Option<i64>,
    /// How sure we are this is the right spell; the UI dims low values because
    /// landing text alone is ambiguous.
    pub confidence: f32,
    /// Lasts until you zone; shown as permanent rather than counted down.
    pub permanent: bool,
    /// Self-sustaining aura (a passively recast bard song), rather than a
    /// timed buff. Reported separately so pulsing songs do not bury real timers.
    pub is_aura: bool,
    /// A user-declared classification: "aura", "permanent", or absent.
    pub mark: Option<String>,
    /// What the effect does — "heal", "buff", "cure", "damage", ... — so the
    /// UI can colour by function rather than by guessing from the name.
    pub category: String,
    /// Times this effect has re-landed. High counts are what identify an aura.
    pub refreshes: u32,
    /// False for detrimental effects, which are listed as debuffs.
    pub beneficial: bool,
}

pub use norrlog_api::{ClassInfo, ExperienceReport, LootDetail, LootSource, LootTally, Totals};

/// An item seen on a corpse and deliberately not taken.
///
/// No quantity: the client does not say how many were lying there, only that
/// the item was. Counting one would be inventing a number, and a stack left
/// behind is one sighting either way.
#[derive(serde::Deserialize, Debug, Clone, Serialize)]
pub struct LeftRecord {
    pub timestamp: i64,
    pub item: String,
    /// The corpse it was left on. Always named — the line has nowhere else to
    /// put it — but kept optional to match [`LootRecord`].
    pub source: Option<String>,
}

/// An item you picked up recently and probably still have.
///
/// Built by [`Engine::recent_pickups`], which documents why "probably" is the
/// strongest word available here.
#[derive(Debug, Clone, Serialize)]
pub struct RecentPickup {
    /// The name as the client wrote it, ungraded by construction.
    pub item: String,
    /// When it was last picked up, in the log's clock.
    pub at: i64,
    /// How many arrived inside the window.
    pub count: u64,
    /// The most recent corpse it came off, when the log named one.
    pub source: Option<String>,
    /// Whether it is still in your bags.
    ///
    /// Not a filter, a label. Something auto-sold on pickup is gone from your
    /// inventory but the client still writes a clickable item link into chat
    /// for it, and that link opens the same tooltip — so it can be
    /// photographed, just from a different place. The panel says which.
    pub held: bool,
    /// Where you were standing when the most recent copy arrived.
    ///
    /// The parsed place name, so it can be compared against the zones the item
    /// site lists for the item. `None` when the log cannot say — see
    /// [`Engine::zone_at`] — and a missing zone makes no claim either way.
    pub zone: Option<String>,
}

/// One row of an incoming-damage breakdown.
#[derive(Debug, Clone, Serialize)]
pub struct IncomingRow {
    pub name: String,
    pub total: u64,
    pub hits: u64,
    pub max: u64,
    pub avg: f64,
    pub share: f64,
}

/// What has been hitting you, and how.
#[derive(Debug, Clone, Default, Serialize)]
pub struct IncomingReport {
    pub total: u64,
    /// Melee, spell, dot, damage shield.
    pub by_kind: Vec<IncomingRow>,
    /// Which attack or spell.
    pub by_ability: Vec<IncomingRow>,
    /// Which creature.
    pub by_source: Vec<IncomingRow>,
    pub hits_taken: u64,
    pub attacks_missed: u64,
    pub attacks_avoided: u64,
    /// Share of attacks against you that failed to land.
    pub avoidance_rate: f64,
    pub deaths: u64,
    /// Largest single hit you have taken, and what caused it.
    pub biggest_hit: u64,
    pub biggest_hit_from: Option<String>,
    /// Encounters the figures cover; `None` means every encounter.
    pub encounter_id: Option<u64>,
}

/// Live experience summary carried in every snapshot.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ExpSummary {
    /// Progress through the level: what the player last read off their bar
    /// plus what the log added since, when they have set it for this level;
    /// otherwise what the log adds up to on its own.
    pub percent: f64,
    /// What the log adds up to on its own. It falls short of the bar
    /// wherever the log did not see the experience (a level begun before
    /// the log, a gain it does not print).
    pub counted_percent: f64,
    /// Whether `percent` starts from a figure the player set.
    pub calibrated: bool,
    pub kills: u32,
    /// Kills still to go at this level's experience per kill, rounded up;
    /// `None` before the level has a kill to go by.
    pub kills_to_next_level: Option<u32>,
    pub rate_per_hour: f64,
    pub seconds_to_next_level: Option<i64>,
    pub aa_earned: u32,
    pub aa_unspent: u32,
    /// Lifetime points spent. Shown rather than earned, because spent and
    /// unspent are the pair the character sheet shows and so the pair the
    /// player can check at a glance.
    pub aa_spent: u32,
    pub aa_per_hour: f64,
    /// Doubled awards remaining from experience potions.
    pub aa_potion_charges: u32,
    pub aa_potion_active: bool,
}

/// What a flush writes of the engine's history: boss kills, encounters,
/// levels, and AA purchases as (ability, rank, cost, when).
pub type HistoryRows = (
    Vec<crate::stored::StoredKill>,
    Vec<crate::stored::StoredEncounter>,
    Vec<crate::stored::StoredLevel>,
    Vec<(String, u32, u32, i64)>,
);

/// The experience bar as the player read it: `stated` percent on `level`,
/// when the log had counted `counted` of that level. The log never prints
/// the bar, only gains, so a level begun before the log, or a gain it does
/// not print, leaves the count short; this is the correction.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct XpBar {
    pub level: u32,
    pub stated: f64,
    pub counted: f64,
}

/// Everything the UI needs, as of the last processed line.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Snapshot {
    pub player: String,
    /// The character's effective level — the lowest class in the loadout,
    /// which is what `/who` reports. The last level-up message is no use here:
    /// it names no class, so after a swap it keeps reporting the level of the
    /// class that left.
    pub level: u32,
    /// The game's level cap, for the overlay's capped readout.
    pub level_cap: u32,
    /// The class earning experience, when it can be pinned down.
    pub levelling: Option<String>,
    pub zone: Option<String>,
    /// The place, with the instance mode and tier stripped off.
    ///
    /// `zone` is what the client wrote — "The Permafrost Caverns - Solo" — and
    /// that string is three facts in one, which is why [`Zone::parse`] exists.
    /// Everything filed by place uses the parsed name, so a consumer matching
    /// "where am I" against a list of zones has to compare against this one:
    /// the raw label matches nothing while you are inside an instance, which
    /// is most of the time.
    ///
    /// Carried rather than derived by the caller because the grammar has one
    /// implementation and it is the parser's. A second reading of it in the
    /// window would be a second thing to keep in step with the client's
    /// habits, and it would be wrong in exactly the cases the doc comment on
    /// [`Zone::parse`] spends forty lines on.
    ///
    /// [`Zone::parse`]: norrlog_core::zone::Zone::parse
    #[serde(default)]
    pub zone_place: Option<String>,
    pub classes: Vec<ClassInfo>,
    /// The fight in progress, if any.
    pub current: Option<EncounterSummary>,
    /// Completed fights, newest first.
    pub recent: Vec<EncounterSummary>,
    /// Motes looted this session, biggest tier last, with the total.
    ///
    /// Carried on the snapshot rather than fetched: the overlay renders from
    /// this and nothing else, and a second poll loop for one panel would be a
    /// second thing to keep in step. Kept as a running tally so the cost is a
    /// map bump per looted line rather than a walk of every item on every
    /// snapshot.
    #[serde(default)]
    pub session_motes: Vec<(String, u64)>,
    #[serde(default)]
    pub session_motes_total: u64,
    /// Seconds the current sitting has been going, so a per-hour figure can be
    /// worked out without a second request. Measured against the log's own
    /// clock — the wall clock is a timezone away from it.
    #[serde(default)]
    pub session_seconds: i64,
    pub buffs: Vec<BuffInfo>,
    /// Passively recast songs. Bards run up to five at once.
    pub auras: Vec<BuffInfo>,
    /// Detrimental effects currently on you.
    pub debuffs: Vec<BuffInfo>,
    /// Your spells running on others: heals over time, dots, slows.
    #[serde(default)]
    pub on_others: Vec<norrlog_core::on_others::OnOther>,
    /// Your newest hits, damage taken and heals, for the overlays' floating
    /// combat text. Live lines only: the initial read adds none.
    #[serde(default)]
    pub combat_text: Vec<norrlog_core::combat_text::CombatText>,
    /// The highest combat-text sequence issued, so a client that connects
    /// mid-fight starts from here rather than replaying what is listed.
    #[serde(default)]
    pub combat_seq: u64,
    /// Progress through the current level, and the rate it is moving at.
    pub exp: ExpSummary,
    pub totals: Totals,
    /// Log timestamp of the most recent line processed.
    pub log_time: i64,
    /// True once the initial backlog has been read and we are following live.
    pub live: bool,
    /// The chosen log does not exist yet. Normal before `/log on`; the
    /// daemon waits for it rather than reading nothing for ever.
    pub log_missing: bool,
    /// Alerts that recently went off, oldest first.
    ///
    /// Carried on the snapshot rather than pushed on their own channel so a
    /// client that missed a frame still catches up: play everything newer than
    /// the sequence you last played, then remember `alert_seq`.
    pub alerts: Vec<AlertFire>,
    /// The highest alert sequence issued so far. A client records this on its
    /// first snapshot without playing anything, so connecting mid-session does
    /// not replay the last few minutes at you.
    pub alert_seq: u64,
    /// The class module for the character's class, when it has one and it
    /// is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_panel: Option<norrlog_api::ClassPanel>,
}

/// How many past fires ride along on each snapshot.
///
/// Only has to cover the gap between two publishes, which is a poll interval.
const SNAPSHOT_ALERTS: u64 = 20;

/// Window for the "AA per hour" figure.
///
/// Wider than the experience window: points arrive as whole units and far less
/// often, so a short window reads zero most of the time.
/// How long a charm failure stays on the overlay.
/// Fallback session boundary, used only until a logon is seen.
///
/// The client announces each logon outright, which is what normally starts a
/// session. This covers the case where the log begins part-way through one —
/// there is no marker to find behind us, and treating the whole file as a
/// single session would be worse than guessing from its quiet stretches.
const SESSION_GAP_SECONDS: i64 = 30 * 60;

const CHARM_FAILURE_WINDOW: i64 = 300;
/// Hard cap on retained failures, so a pathological fight cannot grow the list
/// without bound.
const CHARM_FAILURE_MAX: usize = 50;

const AA_RATE_WINDOW: i64 = 2 * 3600;

/// Rank a mote tier, so the panel reads in the order they are earned.
///
/// Unknown adjectives sort last rather than first: a tier nobody has taught
/// this function about is more likely to be a new high one than a new low one.
fn mote_tier(name: &str) -> u8 {
    let n = name.to_lowercase();
    for (i, tier) in [
        "infinitesimal",
        "minor",
        "lesser",
        "intermediate",
        "greater",
        "major",
        "grand",
    ]
    .iter()
    .enumerate()
    {
        if n.contains(tier) {
            return i as u8;
        }
    }
    u8::MAX
}

/// Whether a looted item is a Mote of Potential.
///
/// Matched on the word rather than the full name because the tiers differ only
/// by their adjective — Infinitesimal, Minor, Lesser, Major — and a new one
/// would otherwise go uncounted until somebody noticed.
fn is_mote(item: &str) -> bool {
    item.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("mote"))
}

/// Wall-clock seconds since the Unix epoch.
fn system_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Everything known about one item, curated and observed kept apart.
///
/// The separation is the point. A recipe comes from a reference site and is
/// true of the game; a drop, a price or a combine count comes from one
/// character's log and is true of what that character happened to see. Merging
/// them would produce a record nobody could audit later.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ItemEntry {
    pub item: String,
    /// Which game the *observations* are from. Curated recipes carry their own
    /// game tag, since a book entry may describe a game this log is not.
    pub game: norrlog_core::game::Game,
    /// The tradeskill that makes it, when known.
    pub skill: Option<String>,
    /// Curated: recipes that produce it.
    pub made_by: Vec<norrlog_core::recipe::Recipe>,
    /// Curated: products it is a component of.
    pub used_in: Vec<String>,
    /// Curated: a tool a combine hands back rather than consumes.
    pub tool: bool,
    /// Observed: creatures it was looted from.
    pub dropped_by: Vec<norrlog_core::drops::DropSighting>,
    /// Observed: the last unit price a merchant charged, in copper.
    pub merchant_copper: Option<u64>,
    /// Observed: how many were bought.
    pub bought: u64,
    /// Observed: who sold it and where — the counterpart to `dropped_by`, and
    /// the other way an item enters the world.
    pub sold_by: Vec<norrlog_core::tradeskill::VendorPrice>,
    /// Observed: combines attempted at it, and how many succeeded.
    pub combines: u64,
    pub combine_successes: u64,
    /// Observed: how many were consumed by combines.
    pub consumed: u64,
}

/// The item database this log has contributed to.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ItemDatabase {
    /// The game the observations describe. `unknown` when the install could
    /// not be identified — see [`norrlog_core::game`].
    pub game: norrlog_core::game::Game,
    /// Whose log the observations came from.
    pub character: String,
    pub items: Vec<ItemEntry>,
    /// Creatures killed and how often, as the denominator behind every
    /// sighting count. Not a drop rate: corpses you never looted are in here
    /// too, so a rate derived from it is a floor.
    pub kills: Vec<(String, u64)>,
}

/// Owns the parsing pipeline and derives snapshots from it.
/// How long a grant waits for the level-up that explains it.
///
/// In every log on file the two share a timestamp; a second of slack costs
/// nothing and covers a log written either side of a tick.
const GRANT_WINDOW: i64 = 1;

/// The user's word on what a name in the meter is.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActorMark {
    pub role: norrlog_core::roster::Role,
    /// Whose mercenary or pet; meaningless for a player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// A mercenary's job: "healer", "tank", "melee" or "caster".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merc_type: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Engine {
    /// Where hand-made settings are read from and saved to: buff marks,
    /// actor classes and marks, class modules, task and sky-quest
    /// definitions, questline ticks. `None` keeps them in memory only.
    /// Not part of a checkpoint: it is where this run keeps them, not
    /// something the log said.
    #[serde(skip)]
    settings_dir: Option<std::path::PathBuf>,
    parser: Parser,
    tracker: EncounterTracker,
    /// Your spells running on others, for the overlay's `others` panel.
    on_others: norrlog_core::on_others::OnOthers,
    combat_text: norrlog_core::combat_text::CombatTexts,
    /// What the player read off their experience bar, if they set it.
    xp_bar: Option<XpBar>,
    /// A level-up the bar reading applied to, and where the bar truly stood
    /// before it, until the gain that caused it arrives; see
    /// [`Engine::carry_xp_bar`].
    xp_ding: Option<(i64, f64)>,
    /// The bar reading moved on by itself (carried over a level-up) since it
    /// was last saved.
    xp_bar_moved: bool,
    resolver: SpellResolver,
    /// The last bard and shaman epic casts seen: when the next is due.
    externals: norrlog_core::class_module::ExternalCasts,
    /// Who is a player and who a mercenary, as the log shows it.
    roster: norrlog_core::roster::Roster,
    /// The user's word on what a name is, and whose: it outranks `roster`.
    /// Keyed lowercase; see [`Engine::set_actor_mark`].
    actor_marks: std::collections::BTreeMap<String, ActorMark>,
    /// The user's word on someone's class, keyed lowercase. Apart from the
    /// marks because it is a separate question: a mercenary has a class too.
    actor_classes: std::collections::BTreeMap<String, norrlog_core::class::Class>,
    /// Your abilities' timers and the songs you sang, for the class module.
    cooldowns: norrlog_core::class_module::Cooldowns,
    /// The class whose reuse timers `cooldowns` was given.
    timers_for: Option<norrlog_core::class::Class>,
    melody: norrlog_core::class_module::Melody,
    /// Every class's module, and the classes whose module the player has
    /// switched off (`class-modules.json`).
    class_modules: Vec<norrlog_core::class_module::ClassModule>,
    class_modules_off: std::collections::BTreeSet<String>,
    classes: ClassDetector,
    /// The class the buffs were gathered under, in a one-class game. A
    /// different class stated means a switch, and another class's buffs.
    buff_class: Option<norrlog_core::class::Class>,
    /// Per-class levels, which the single reported level cannot express.
    class_levels: norrlog_core::classlevel::ClassLevelTracker,
    /// Classes held at once in this game (`profile::class_slots`).
    class_slots: u8,
    exp: ExpTracker,
    /// Effects that fire on their own: weapon and buff procs, and worn item
    /// procs. Which spells are procs comes from the spell file, so this knows
    /// nothing until one is loaded.
    procs: ProcTracker,
    /// Spells the game handed over, and the ones not yet attributed.
    ///
    /// Two fields because the log states the effect before the cause: the
    /// grant lines come first and the `Welcome to level 7!` that explains them
    /// comes after, so a grant cannot be filed the moment it is read.
    grants: Vec<crate::stored::StoredGrant>,
    pending_grants: Vec<(i64, String)>,
    lockouts: LockoutTracker,
    /// Tasks and Sky quests, driven as an [`Observer`]: the same collector
    /// eqldb runs, so a kill is credited to a quest by one rule.
    quests: norrlog_core::collect::QuestCollector,
    aa: AaCatalog,
    tells: TellTracker,
    npcs: NpcTracker,
    /// Recent charm failures, for the resist overlay.
    charm_failures: Vec<CharmFailure>,
    /// The last charm we tried to land, so nameless failure lines can be
    /// attributed to something.
    last_charm_attempt: Option<(String, String)>,
    /// The description line awaiting its cost, so a rank keeps its text.
    aa_pending_desc: String,
    /// Whether a `Description:` has been read and its `Cost per Level:` has
    /// not. Only inside that window does an unstamped line mean anything.
    aa_description_open: bool,
    /// Driven as an [`Observer`], the same collector eqldb runs, so there is
    /// one set of tradeskill rules rather than a copy here.
    trades: norrlog_core::collect::TradeCollector,
    /// Drops and creature profiles, driven as an [`Observer`]: the same
    /// collector eqldb runs. Drops are tagged with the game they were seen
    /// in (see [`norrlog_core::game`] for why that is not optional), and it
    /// keeps the names the client has proved are people out of both.
    combat: norrlog_core::collect::CombatCollector,
    encounters: Vec<Encounter>,
    /// Coin taken from corpses, and coin from items auto-sold on pickup.
    ///
    /// Tracked here rather than only inside encounters for the same reason as
    /// loot: coin can arrive after a fight has closed. Sales are counted
    /// separately from corpse coin because they are a distinct income stream —
    /// and omitting them understated total income by more than half.
    coin_from_corpses: u64,
    coin_from_sales: u64,
    /// When the game last paid you experience that no death has claimed yet.
    ///
    /// The game prints the experience line just before the death line of
    /// every kill it credits to you, so that line is the game's own word on
    /// whose kill it was. Participation (your damage on it in the open
    /// fight) misses every kill your group, mercenary or pet finished on a
    /// creature you never touched: Dorrak, grouped with a mercenary, had 29
    /// greater spurbones paid out and 16 counted. Each line credits one
    /// death and is spent on it.
    xp_unclaimed: Option<i64>,
    /// Whether the line being read is a death that experience paid for,
    /// handed to the observers as [`Context::paid`].
    paid_death: bool,
    /// Every loot event, recorded independently of encounters.
    ///
    /// Loot must not depend on a fight being open. Corpses are looted *after*
    /// combat ends, and on a boss that can be well past the encounter's idle
    /// timeout — a real Innoruuk kill dropped an item 22 seconds after the
    /// fight closed, and it was silently discarded. Encounters still keep their
    /// own copy for per-fight display; this list is the authoritative tally.
    all_loot: Vec<norrlog_core::encounter::LootRecord>,
    /// Where you were, over time: the place name, from the moment you arrived.
    ///
    /// Loot carries no zone of its own, and the fight it belongs to is not a
    /// reliable stand-in: a chest, a ground spawn or a forage happens with no
    /// fight open at all, and those are exactly the pickups worth asking about.
    /// Kept as arrival times rather than spans because that is what the log
    /// gives — you are somewhere until the next zone line says otherwise.
    ///
    /// The parsed place name, not the client's label, so it can be compared
    /// with a list of zones from anywhere else. See [`Snapshot::zone_place`].
    /// The label rides along for what the place name drops: the instance's
    /// mode and tier.
    zone_log: Vec<(i64, String, String)>,
    /// Typed events for `/api/events`, drained after each batch. Only live
    /// lines add to it: see [`Engine::emit`].
    events: VecDeque<norrlog_api::Event>,
    /// Items seen on a corpse and left there.
    ///
    /// The counterpart to `all_loot`, and in EverQuest not a small one. The
    /// client has no auto-sell, so junk is simply not picked up: across the
    /// sample logs 36 items were left against 42 taken, and on a real evening
    /// the ratio runs further that way. A tally built only from `all_loot`
    /// therefore describes what the player fancied carrying, not what the
    /// creatures dropped.
    ///
    /// Kept per event rather than only as a count in the drop tracker so it
    /// can be scoped to a session and attributed to a zone, exactly as loot
    /// is.
    all_left: Vec<LeftRecord>,
    player: String,
    last_timestamp: i64,
    /// When the current play session began.
    session_start: i64,
    /// Motes looted since the current session began.
    session_motes: std::collections::HashMap<String, u64>,
    /// Sessions seen so far, and the seconds inside them.
    ///
    /// A rate needs a denominator, and the log's span is the wrong one: it
    /// includes every hour the game was not running. These count only the
    /// stretches the log was being written, so "per hour" means an hour of
    /// playing rather than an hour of the calendar.
    sessions: u32,
    played_seconds: i64,
    /// Whether a logon has been seen, after which gaps stop being used.
    seen_logon: bool,
    /// Difference between log time and system time, learned once we are
    /// following the file live.
    ///
    /// EverQuest writes local time with no zone, which we parse as if it were
    /// UTC. Rather than guess the machine's offset we measure it: when tailing
    /// reaches the end of the file, the newest line is approximately "now".
    clock_offset: Option<i64>,
    live: bool,
    log_missing: bool,
    /// The six collectors that read this log for the *record* rather than for
    /// the screen — who was here, what considered at what, which faction a
    /// kill moved, how high a skill has reached, and where things stood.
    ///
    /// Nothing on any panel needs these. They ride this parse because the
    /// alternative is a second program opening the same file, which is how
    /// they were read until now. See [`crate::record`].
    record: crate::record::Record,
    /// The zone exactly as the client announced it.
    ///
    /// Distinct from [`Engine::zone_log`], which holds the *parsed* place
    /// name. The record's collectors were written against a
    /// [`Feed`](norrlog_core::feed::Feed), which passes the raw string
    /// through, and a marker filed under "Befallen" by one reader and
    /// "befallen" by another is two markers. Keeping the raw string is
    /// cheaper than teaching six collectors which spelling this one is.
    feed_zone: Option<String>,
    /// Alert rules and what they have fired.
    /// The rules come from config and are set after start, and what fired
    /// is live only: a checkpoint starts it afresh.
    #[serde(skip, default = "AlertBook::new")]
    alerts: AlertBook,
    /// The last lines to arrive, so the alerts view can offer "tell me when
    /// this happens" against something the player just watched scroll past.
    ///
    /// Live lines only: the backlog is hundreds of thousands of lines and none
    /// of it is what just happened.
    recent_lines: VecDeque<LogLine>,
    line_seq: u64,
}

pub use norrlog_api::LogLine;

/// How many recent lines are kept for the alerts view.
///
/// Combat writes tens of lines a second, so this is a few seconds of a busy
/// fight and a long while of standing still. It exists to be scrolled, not
/// searched — the log file itself is the archive.
const RECENT_LINES: usize = 400;

/// How many recent fights keep their per-event timeline.
///
/// An evening's worth of pulls, which is as far back as anyone opens a fight
/// to ask when something fired.
const TIMELINE_ENCOUNTERS: usize = 25;

impl Engine {
    /// An engine for `player`'s log, not told which game it came from.
    /// [`with_game`](Self::with_game) when you know: the daemon always does.
    pub fn new(player: String, spell_db: SpellDb) -> Engine {
        Engine::with_game(player, spell_db, Game::Unknown)
    }

    /// An engine that knows which game its log came from, so what it observes
    /// is recorded as being about that game rather than about EverQuest in
    /// general.
    pub fn with_game(player: String, spell_db: SpellDb, game: Game) -> Engine {
        let kinds = spell_db.creature_kinds();
        let mut e = Engine {
            parser: Parser::new(&player),
            tracker: EncounterTracker::new(&player),
            on_others: Default::default(),
            combat_text: Default::default(),
            xp_bar: None,
            xp_ding: None,
            xp_bar_moved: false,
            roster: Default::default(),
            actor_marks: Default::default(),
            actor_classes: Default::default(),
            cooldowns: Default::default(),
            timers_for: None,
            melody: Default::default(),
            class_modules: norrlog_core::class_module::all(),
            class_modules_off: Default::default(),
            externals: Default::default(),
            resolver: {
                let mut r = SpellResolver::new(spell_db, 1);
                r.set_overrun(norrlog_core::profile::profile(game).buff_overrun);
                r
            },
            classes: ClassDetector::with_slots(
                norrlog_core::profile::profile(game).class_slots.into(),
            ),
            class_slots: norrlog_core::profile::profile(game).class_slots,
            buff_class: None,
            class_levels: norrlog_core::classlevel::ClassLevelTracker::for_profile(
                &norrlog_core::profile::profile(game),
            ),
            exp: ExpTracker::new(),
            procs: ProcTracker::new(),
            grants: Vec::new(),
            pending_grants: Vec::new(),
            lockouts: LockoutTracker::new(),
            quests: norrlog_core::collect::QuestCollector::with(
                TaskTracker::new(),
                SkyTracker::new(),
            ),
            aa: AaCatalog::new(),
            tells: TellTracker::new(),
            npcs: NpcTracker::new(),
            charm_failures: Vec::new(),
            last_charm_attempt: None,
            aa_pending_desc: String::new(),
            aa_description_open: false,
            trades: norrlog_core::collect::TradeCollector::new(game),
            combat: norrlog_core::collect::CombatCollector::new(&player, game)
                .with_spell_kinds(kinds),
            encounters: Vec::new(),
            coin_from_corpses: 0,
            coin_from_sales: 0,
            xp_unclaimed: None,
            paid_death: false,
            all_loot: Vec::new(),
            zone_log: Vec::new(),
            events: VecDeque::new(),
            all_left: Vec::new(),
            // Hand-made state that nothing can regenerate, so it sits with the
            // buff marks in the config directory rather than beside the
            // rebuildable database. See [`Engine::with_settings_dir`].
            player,
            last_timestamp: 0,
            session_start: 0,
            session_motes: std::collections::HashMap::new(),
            sessions: 0,
            played_seconds: 0,
            seen_logon: false,
            clock_offset: None,
            live: false,
            log_missing: false,
            record: crate::record::Record::new(),
            settings_dir: None,
            feed_zone: None,
            alerts: AlertBook::new(),
            recent_lines: VecDeque::new(),
            line_seq: 0,
        };
        // Reads the proc tables out of the spell file it was just given. With
        // no spell file this leaves the tracker empty, and it says so rather
        // than reporting item procs as though they were the whole story.
        let registry = ProcRegistry::from_spells(e.resolver.db());
        e.procs.set_registry(registry);
        e
    }

    /// Keep hand-made settings in `dir` (one JSON file each), loading
    /// whatever is there now. Without it they last only as long as the
    /// engine.
    pub fn with_settings_dir(mut self, dir: Option<std::path::PathBuf>) -> Self {
        self.settings_dir = dir;
        self.load_marks();
        self.load_actor_marks();
        self.load_actor_classes();
        self.load_class_modules_off();
        self.load_task_defs();
        self.load_sky_quests();
        self
    }

    /// A named file in the settings directory, if there is one.
    fn settings_file(&self, name: &str) -> Option<std::path::PathBuf> {
        self.settings_dir.as_ref().map(|d| d.join(name))
    }

    /// Load the spell database from the game directory, if present.
    pub fn load_spell_db(game_dir: Option<&Path>) -> SpellDb {
        let Some(dir) = game_dir else {
            return SpellDb::empty();
        };
        match SpellDb::load(&dir.join("spells_us.txt"), &dir.join("spells_us_str.txt")) {
            Ok(db) => {
                eprintln!("[norrlogd] spell database loaded: {} spells", db.len());
                db
            }
            Err(e) => {
                eprintln!("[norrlogd] no spell database ({e}); buff timers disabled");
                SpellDb::empty()
            }
        }
    }

    /// Whether the log being followed is still waiting to be created.
    pub fn set_log_missing(&mut self, missing: bool) {
        self.log_missing = missing;
    }

    /// Become `saved`, an engine read back from a checkpoint, keeping from
    /// this one (built now, with the settings loaded now) what a checkpoint
    /// leaves out: the spell database and the alert rules. As after a read
    /// of the backlog, it is not live yet, and nothing it queued while live
    /// is sent again.
    pub fn adopt(&mut self, saved: Engine) {
        let mut fresh = std::mem::replace(self, saved);
        self.resolver.swap_db(&mut fresh.resolver);
        self.settings_dir = fresh.settings_dir;
        self.alerts = fresh.alerts;
        self.log_missing = fresh.log_missing;
        self.events.clear();
        self.set_live(false);
    }

    /// Mark the backlog as consumed; subsequent lines are live.
    pub fn set_live(&mut self, live: bool) {
        self.live = live;
        // Alerts are about what is happening now. Arming only once the backlog
        // is consumed is what keeps startup silent.
        self.alerts.arm(live);
        if live {
            self.calibrate_clock();
        }
    }

    /// Learn the offset between log time and system time.
    ///
    /// Re-run on every line while following live, not just once. Calibrating
    /// only at startup leaves the offset stale by however long the app sat
    /// running before play began: `now()` would then resolve to earlier than
    /// the newest line, get clamped to it, and stop advancing between lines —
    /// freezing every buff timer during exactly the lulls you would check them
    /// in. Recalibrating makes `now()` equal "newest line plus real time
    /// elapsed since it arrived", which is self-correcting.
    fn calibrate_clock(&mut self) {
        if self.last_timestamp == 0 {
            return;
        }
        self.clock_offset = Some(self.last_timestamp - system_now());
    }

    /// How far the log's clock runs ahead of this machine's, in seconds, once
    /// a live line has been seen to measure it against.
    ///
    /// The two are not the same clock and are not always the same *domain*:
    /// the client writes local wall time with no zone on it, so a log
    /// timestamp read back is out by the offset — five hours, here. Anything
    /// pairing a log line with something outside the log has to cross that,
    /// and the screenshot reader is the first thing that does: it matches a
    /// `Taking a screenshot...` against a file's mtime, and without this it
    /// looked five hours into the past and found nothing, every time.
    ///
    /// `None` until a line has arrived live, which is also when nothing has
    /// any business converting.
    pub fn clock_offset(&self) -> Option<i64> {
        self.clock_offset
    }

    /// The newest line's time, in the log's clock; 0 before any line.
    pub fn last_timestamp(&self) -> i64 {
        self.last_timestamp
    }

    /// The current zone as a place name; see `Snapshot::zone_place`.
    pub fn zone_place(&self) -> Option<String> {
        self.tracker
            .current_zone()
            .map(|z| norrlog_core::zone::Zone::parse(z).name)
            .filter(|z| !z.is_empty())
    }

    /// Current time in the log's clock domain.
    ///
    /// While following live this advances with the wall clock, so buff timers
    /// keep counting down during a quiet stretch instead of freezing on the
    /// last line seen.
    pub fn now(&self) -> i64 {
        match (self.live, self.clock_offset) {
            (true, Some(off)) => (system_now() + off).max(self.last_timestamp),
            _ => self.last_timestamp,
        }
    }

    /// Start a session at `at`, closing out the one before it.
    ///
    /// Called from both boundaries — the logon line the client states, and the
    /// long silence inferred when no logon has been seen — so the count and the
    /// played total cannot disagree about what a session is.
    fn begin_session(&mut self, at: i64) {
        self.session_start = at;
    }

    /// Seconds of play.
    ///
    /// The sum of the gaps between consecutive lines that are shorter than
    /// [`SESSION_GAP_SECONDS`]. Deliberately not derived from session starts:
    /// `session_start` stops moving once a logon line has been seen — after
    /// that the client states its own boundaries — and a log whose logons are
    /// sparse would count every night the game was closed as time played. It
    /// did: 536 hours over a 23-day log, which is 23 hours a day.
    ///
    /// Counting only the short gaps needs no notion of where a session begins,
    /// which is why it cannot drift from one.
    pub fn played_seconds(&self) -> i64 {
        self.played_seconds
    }

    /// Sittings the log covers: one, plus a break for every long silence.
    pub fn sessions(&self) -> u32 {
        self.sessions.max(1)
    }

    /// The spell file this binary loaded, for callers that need to place a
    /// name without going through the resolver's cast history.
    pub fn spell_db(&self) -> &norrlog_core::spell::SpellDb {
        self.resolver.db()
    }

    /// Feed one raw log line.
    pub fn push_line(&mut self, line: &str) {
        let Some(entry) = self.parser.parse_line(line) else {
            self.push_continuation(line);
            return;
        };
        self.push_entry(entry);
    }

    /// A line the client wrote with no timestamp of its own.
    ///
    /// The client stamps every line it writes except one: the body of a long
    /// alternate-advancement description, which it spills across as many
    /// lines as it needs and stamps only the first. Those continuations are
    /// unparseable on their own — there is no timestamp to split off and no
    /// rule that would match the prose — so they were dropped, and every
    /// description longer than a line was silently truncated to its first.
    ///
    /// It is worth 1,985 lines across the sample logs, and on the largest of
    /// them a fifth of the file. Every one sits between a `Description:` line
    /// and the `Cost per Level:` that closes it — checked, not assumed —
    /// which is exactly the window this appends into. Outside that window
    /// there is nothing sensible to do with an unstamped line, and it is
    /// dropped as before.
    fn push_continuation(&mut self, line: &str) {
        if !self.aa_description_open {
            return;
        }
        // A blank line is a paragraph break in the middle of a description,
        // not the end of one. Kept, so the text reads as it was written.
        self.aa_pending_desc.push('\n');
        self.aa_pending_desc.push_str(line.trim_end());
    }

    /// Record a live line for the alerts view and run the line-level rules.
    fn note_line(&mut self, entry: &LogEntry) {
        if !self.live {
            return;
        }
        self.note_screenshot(entry);
        // Split the borrow: the rules need the player name to render "you"
        // into something speakable, and it lives on the same struct.
        let Engine {
            alerts,
            player,
            recent_lines,
            line_seq,
            combat_text,
            ..
        } = self;
        alerts.on_line(entry.timestamp, &entry.raw, &entry.event, player);
        combat_text.on_event(entry.timestamp, &entry.event, player);
        *line_seq += 1;
        recent_lines.push_back(LogLine {
            seq: *line_seq,
            at: entry.timestamp,
            text: norrlog_core::alert::strip_timestamp(&entry.raw).to_string(),
        });
        while recent_lines.len() > RECENT_LINES {
            recent_lines.pop_front();
        }
    }

    /// Whether the backlog has been consumed and we are following the file.
    /// Until then, alerts are disarmed and no lines are retained.
    pub fn is_live(&self) -> bool {
        self.live
    }

    /// Recent lines newer than `since`, oldest first.
    pub fn lines_since(&self, since: u64) -> Vec<LogLine> {
        self.recent_lines
            .iter()
            .filter(|l| l.seq > since)
            .cloned()
            .collect()
    }

    /// Evaluate the triggers that depend on elapsed time rather than on a line
    /// arriving.
    ///
    /// Called on every publish, including the quiet ones: a buff running out
    /// while you stand still is exactly the case a warning is for, and no log
    /// line marks it.
    pub fn tick(&mut self) {
        let now = self.now();
        // A fight that ended without a kill — the mob fled, you gated out, you
        // simply stopped — is closed by silence, and `push` can only notice
        // silence when a line finally breaks it. Standing still after a pull
        // writes nothing to the log, so the fight stayed open and stayed out
        // of the history for as long as the player kept quiet: the reason the
        // last fight took "a good minute" to appear. The tick runs regardless.
        if self.live {
            if let Some(done) = self.tracker.close_if_idle(now) {
                self.encounters.push(done);
                self.trim_timelines();
            }
        }
        // Permanents have no meaningful countdown, and auras re-land every few
        // seconds by design — warning about either would be constant noise.
        let watched: Vec<(String, i64)> = self
            .resolver
            .active_buffs(now)
            .into_iter()
            .filter(|b| !b.permanent && !b.is_aura())
            .filter_map(|b| b.remaining(now).map(|r| (b.name.clone(), r)))
            .collect();
        self.alerts.on_buffs(now, &watched);
        // Abilities the class module times, as they come back.
        if let Some(m) = self.class_module() {
            let names: Vec<String> = m.cooldowns.iter().map(|c| c.name.clone()).collect();
            for name in self.cooldowns.newly_ready(now, &names) {
                self.alerts
                    .on_signal(now, Signal::AbilityReady { name: &name });
            }
        }
    }

    // ---- alert rules ---------------------------------------------------

    pub fn alert_rules(&self) -> &[AlertRule] {
        self.alerts.rules()
    }

    pub fn set_alert_rules(&mut self, rules: Vec<AlertRule>) {
        self.alerts.set_rules(rules);
    }

    pub fn put_alert_rule(&mut self, rule: AlertRule) {
        self.alerts.put(rule);
    }

    pub fn remove_alert_rule(&mut self, id: &str) {
        self.alerts.remove(id);
    }

    fn push_entry(&mut self, entry: LogEntry) {
        // The gap the record's collectors are given, taken before the session
        // logic below moves `last_timestamp` on. `None` on the very first
        // entry, as a feed reports it: there is nothing for it to be a gap
        // from.
        let record_gap = (self.last_timestamp > 0).then(|| entry.timestamp - self.last_timestamp);
        // A session starts at a logon, which the client states outright; see
        // the `LoggedOn` arm below. Until one has been seen the log may have
        // begun mid-session, so fall back to inferring a boundary from a long
        // silence.
        if !self.seen_logon {
            let long_gap = self.last_timestamp > 0
                && entry.timestamp - self.last_timestamp > SESSION_GAP_SECONDS;
            if long_gap || self.session_start == 0 {
                self.begin_session(entry.timestamp);
            }
        }
        // Time played, and how many sittings it took. A gap longer than the
        // threshold is the game being shut, so it is neither.
        if self.last_timestamp > 0 {
            let gap = entry.timestamp - self.last_timestamp;
            if gap > SESSION_GAP_SECONDS {
                self.sessions += 1;
                // A new sitting starts its own tally; the panel is "this
                // session", not "since the daemon started".
                self.session_motes.clear();
            } else if gap > 0 {
                self.played_seconds += gap;
            }
        } else {
            self.sessions = 1;
        }
        self.last_timestamp = entry.timestamp;
        // Keep the log/system clock relationship current while following live;
        // see `calibrate_clock` for why once-at-startup is not enough.
        if self.live {
            self.calibrate_clock();
        }

        // Grants waiting for an explanation that is not coming.
        //
        // A grant is followed by its `Welcome to level N!` in the same second.
        // Once the clock has moved past that, no level-up is going to claim
        // them and they are filed as what they are: spells handed over
        // without a level being gained, which is what a change of invocation
        // does -- 24 at once, every spell the new classes already qualify for.
        if entry.timestamp
            > self
                .pending_grants
                .first()
                .map_or(i64::MAX, |g| g.0 + GRANT_WINDOW)
        {
            self.file_grants(entry.timestamp, 0);
        }

        // A `/alt list` dump has no end marker; it simply stops and ordinary
        // lines resume. Any non-dump line therefore closes the run so its
        // ranks can be merged.
        if !matches!(
            entry.event,
            Event::AbilityListEntry { .. }
                | Event::AbilityListDescription { .. }
                | Event::AbilityListCost { .. }
        ) {
            self.aa.on_other();
        }

        self.roster.observe(&entry.event);
        self.observe_cooldowns(&entry);

        // Someone else's cast, or a heal naming its spell, says which of the
        // spells sharing a landing message is the one that just landed.
        match &entry.event {
            Event::CastStart { source, spell, .. } if !source.is_you() => {
                self.resolver.note_cast_by_other(entry.timestamp, spell);
                self.externals
                    .on_cast(entry.timestamp, &source.display(&self.player), spell);
                // A creature's announced cast reaches the bestiary through
                // `combat`.
            }
            Event::Heal {
                spell: Some(spell), ..
            } => self.resolver.note_cast_by_other(entry.timestamp, spell),
            // "Xeker activates Thief's Sight Rk. III." names what lands next,
            // which shares its text with your own Thief's Vision.
            Event::Activated { source, ability } if !source.is_you() => {
                self.resolver.note_cast_by_other(entry.timestamp, ability)
            }
            _ => {}
        }

        // A tick of your own heal over time or dot: still running on them.
        match &entry.event {
            Event::Heal {
                source,
                target,
                spell: Some(spell),
                over_time: true,
                ..
            } if source.is_you() && !target.is_you() => {
                let who = target.display(&self.player);
                self.on_others.ticked(entry.timestamp, spell, &who, "heal");
            }
            Event::Damage {
                source,
                target,
                kind: norrlog_core::event::DamageKind::DamageOverTime,
                ability: Some(spell),
                ..
            } if source.is_you() && !target.is_you() => {
                let who = target.display(&self.player);
                self.on_others
                    .ticked(entry.timestamp, spell, &who, "damage");
            }
            _ => {}
        }

        match &entry.event {
            // A discipline or an AA is activated, not cast, but names what is
            // about to land just the same: several of a monk's discs share
            // "You adopt the balanced ways of the tiger."
            Event::Activated {
                source: norrlog_core::event::Actor::You,
                ability,
            } => {
                self.resolver.note_cast(entry.timestamp, ability);
            }
            Event::CastStart { source, spell, .. } if source.is_you() => {
                self.resolver.note_cast(entry.timestamp, spell);
                self.observe_class_spell(entry.timestamp, spell);
                // A proc is written exactly like a cast, because the client
                // considers it one. The tracker keeps only the names the spell
                // file lists as procs and ignores the rest.
                self.procs.on_cast(entry.timestamp, spell);
                // Remember the charm being sung so a nameless failure line can
                // be attributed. The target is unknown at cast time, so the
                // creature currently being fought stands in for it.
                if self.spell_is_charm(spell) {
                    let target = self
                        .tracker
                        .current()
                        .and_then(|e| {
                            e.actors
                                .values()
                                .filter(|a| a.damaged_by_you && !a.charmed_by_you)
                                .max_by_key(|a| a.damage_taken)
                                .map(|a| a.name.clone())
                        })
                        .unwrap_or_else(|| "your target".to_string());
                    self.last_charm_attempt = Some((target, spell.clone()));
                }
                // Drinking an experience potion is logged as casting it.
                if norrlog_core::experience::is_aa_potion(spell) {
                    self.exp.on_aa_potion(entry.timestamp);
                }
            }
            Event::SpellbookChange { spell, change }
                if !matches!(change, SpellbookChangeKind::Forgotten) =>
            {
                self.resolver.note_known_spell(spell);
                self.observe_class_spell(entry.timestamp, spell);
                // Memorising a spell you already own says nothing about how
                // you got it. Only a grant does.
                if matches!(change, SpellbookChangeKind::Granted) {
                    self.pending_grants.push((entry.timestamp, spell.clone()));
                }
            }
            // Tradeskill lines go to `trades`, with the record's collectors.
            Event::SkillUp { skill, .. } => self.classes.observe_skill(entry.timestamp, skill),
            Event::Chat {
                speaker,
                channel,
                message,
            } => {
                // Quest text arrives as ordinary say-channel chat; other
                // channels are player conversation and would only be noise.
                // Tasks and Sky quests read the same lines through `quests`.
                if channel.eq_ignore_ascii_case("say") || channel.eq_ignore_ascii_case("says") {
                    if speaker.is_you() {
                        self.npcs.on_your_say(entry.timestamp, message);
                    } else {
                        self.npcs.on_npc_line(
                            entry.timestamp,
                            &speaker.display(&self.player),
                            message,
                        );
                    }
                }
            }
            Event::ItemGranted { item } => self.lockouts.on_item_granted(entry.timestamp, item),
            Event::TaskAssigned { task } => {
                self.lockouts.on_task_assigned(entry.timestamp, task);
            }
            Event::TaskUpdated { task } => {
                self.lockouts.on_task_updated(entry.timestamp, task);
            }
            Event::EffectWoreOffTarget { spell, target } => {
                // Where the span actually stops. Everything else about its
                // length is the spell file's expectation; this is the log
                // saying so.
                let who = target.display(&self.player);
                self.tracker.end_effect(entry.timestamp, &who, Some(spell));
                self.on_others.wore_off(entry.timestamp, &who, spell);
                if self.fading_effect_ends_a_charm(spell) {
                    self.tracker.set_charmed(entry.timestamp, target, false);
                    // The line names a fading spell, not a charm break; only
                    // the spell database and the tracker together know it was
                    // one. So the alert cannot come from a text rule.
                    let who = target.display(&self.player);
                    self.alerts
                        .on_signal(entry.timestamp, Signal::CharmBroken { target: &who });
                }
            }
            Event::Resisted { target, spell } => {
                // Only charm resists reach the overlay. Everything resists
                // everything constantly; the whole value of the panel is that
                // it stays quiet until the thing you care about fails.
                if self.spell_is_charm(spell) {
                    self.note_charm_failure(
                        entry.timestamp,
                        &target.display(&self.player),
                        "resisted",
                        spell,
                    );
                }
            }
            Event::CharmImmune => {
                // The line names nobody, so the target is the one we were last
                // trying to charm.
                let (t, sp) = self.last_charm_attempt.clone().unwrap_or_default();
                self.note_charm_failure(entry.timestamp, &t, "immune", &sp);
            }
            Event::EffectLandedOnTarget { target, text } => {
                let who = target.display(&self.player);
                self.note_effect_landed(entry.timestamp, &who, text);
                // The line names no spell, and eleven share this text — six
                // charms, the rest mez and damage. So it counts as a charm
                // only when a charm spell of yours landed moments earlier.
                // Guessing from the text alone would hand an enemy's damage to
                // you the instant a mez broke.
                if self.landed_effect_is_your_charm(entry.timestamp, text) {
                    self.tracker.set_charmed(entry.timestamp, target, true);
                }
            }
            Event::LoggedOn => {
                self.begin_session(entry.timestamp);
                self.seen_logon = true;
                // Buff timers stood still while you were logged out.
                if let Some(gap) = record_gap {
                    self.resolver.pause(gap);
                }
            }
            Event::Tell { from, to, message } => {
                // The counterpart is whichever end is not you.
                let outgoing = from.is_you();
                let other = if outgoing { to } else { from };
                self.tells.on_tell(
                    entry.timestamp,
                    &other.display(&self.player),
                    outgoing,
                    message,
                );
            }
            Event::TradeOffer { item, quantity, .. } => {
                self.npcs.on_offer(item, *quantity);
            }
            Event::TradeComplete { npc } => {
                self.npcs.on_trade_complete(entry.timestamp, npc);
            }
            // What it says about the creature reaches the bestiary through
            // `combat`, which keeps people out of it.
            Event::Damage {
                source,
                amount,
                ability,
                ..
            } => {
                // What your own procs actually did. Only the total: an area
                // proc writes one of these per creature it caught, so counting
                // them would report its rate as many times the truth.
                if source.is_you() {
                    if let Some(a) = ability.as_deref() {
                        self.procs.on_proc_damage(a, *amount);
                    }
                }
            }
            Event::Faction {
                faction,
                adjustment: Some(adj),
            } => self.npcs.on_faction(entry.timestamp, faction, *adj),
            Event::SpellSetLoaded { name } => {
                self.classes.observe_spell_set(entry.timestamp, name);
                // An invocation swap changes what you are, so a fight either
                // side of one is two different characters' damage.
                self.tracker.note_mark(entry.timestamp, "invocation", name);
            }
            Event::AbilityListEntry { id, ability } => {
                self.aa.on_entry(*id, ability);
                self.aa_pending_desc.clear();
                self.aa_description_open = false;
            }
            Event::AbilityListDescription { text } => {
                self.aa_pending_desc = text.clone();
                self.aa_description_open = true;
            }
            Event::AbilityListCost { cost } => {
                self.aa_description_open = false;
                let desc = std::mem::take(&mut self.aa_pending_desc);
                // Trailing blank lines are the client's spacing, not the
                // description.
                self.aa.on_cost(*cost, desc.trim_end());
            }
            Event::AchievementEarned { name } => {
                // "Druid's Combat Proficiency, Level 50" is the only line that
                // states a named class's level, and the only way to learn the
                // level of a class that capped before this log began.
                self.class_levels.on_achievement(entry.timestamp, name);
            }
            // "Targeted (Player): Dorrak", like a `/who` row, proves a person;
            // `combat` keeps that set.
            Event::ChannelRoster { channels } => {
                // EverQuest joins you to your class's channel; Legends
                // characters swap classes, so there a channel may name one
                // no longer played. One-class games only.
                if self.class_slots == 1 {
                    self.classes.observe_channels(entry.timestamp, channels);
                    self.on_class_stated(entry.timestamp);
                }
            }
            Event::WhoEntry {
                level,
                classes,
                name,
                ..
            } => {
                // Every row is a person, which `combat` notes.
                if name.eq_ignore_ascii_case(&self.player) {
                    let trio = norrlog_core::class::parse_class_list(classes);
                    if !trio.is_empty() {
                        self.class_levels.on_who(entry.timestamp, *level, &trio);
                        // The game naming your own loadout beats any inference
                        // from spell set names or cast history.
                        self.classes.observe_who(entry.timestamp, &trio);
                        self.on_class_stated(entry.timestamp);
                        // After the class: a switch empties the level, and
                        // this is the line that fills it.
                        if *level > 0 {
                            self.exp.on_level_stated(entry.timestamp, *level);
                        }
                    }
                }
            }
            Event::ItemProc { item, effect } => {
                self.procs.on_item_proc(entry.timestamp, item, effect);
            }
            Event::StanceChanged { stance } => {
                // Mid-fight it is a decision worth seeing against the damage
                // either side of it.
                self.tracker.note_mark(entry.timestamp, "stance", stance);
            }
            Event::LevelUp { level } => {
                // The grants for this level were printed a moment ago, before
                // the line that says which level it is.
                self.file_grants(entry.timestamp, *level);
                self.resolver.set_level(*level);
                let before = self.xp_bar_applies().then(|| self.xp_percent());
                self.exp.on_level_up(entry.timestamp, *level);
                if let Some(before) = before {
                    self.xp_ding = Some((entry.timestamp, before));
                    // Held at the new level from zero until the gain says
                    // how far past the ding it went.
                    self.carry_xp_bar(*level, 0.);
                }
                let trio = self.current_loadout(entry.timestamp);
                self.class_levels
                    .on_level_up(entry.timestamp, *level, &trio);
            }
            Event::Experience { percent, bonus } => {
                self.xp_unclaimed = Some(entry.timestamp);
                self.exp.on_experience(entry.timestamp, *percent, *bonus);
                // The gain that caused a level-up comes a line after it, in
                // the same second. Only the bar reading knows how much of it
                // the old level still needed; the rest is the new level's.
                if let Some((at, before)) = self.xp_ding.take() {
                    if entry.timestamp - at <= 1 {
                        let level = self.exp.current_record().level.unwrap_or(0);
                        self.carry_xp_bar(level, (before + percent - 100.).max(0.));
                    }
                }
            }
            Event::CoinLoot { coin } => self.coin_from_corpses += coin.as_copper(),
            // Selling to a vendor is income just like an auto-sale.
            Event::MerchantSale { coin, .. } => self.coin_from_sales += coin.as_copper(),
            // An item you saw and did not take. It says as much about the
            // creature as one you did, and nothing at all about your
            // inventory: `combat` files it in the drop tables, and the loot
            // list keeps it here.
            Event::LootLeft {
                item,
                source: Some(norrlog_core::event::Actor::Named(npc)),
                ..
            } => {
                if !self.is_a_player(npc) {
                    self.all_left.push(LeftRecord {
                        timestamp: entry.timestamp,
                        item: item.clone(),
                        source: Some(npc.clone()),
                    });
                }
            }
            Event::Loot {
                item,
                quantity,
                source,
                disposition,
            } => {
                // Recorded here as well as inside the encounter, because loot
                // frequently arrives after the fight has closed.
                if is_mote(item) {
                    *self.session_motes.entry(item.clone()).or_insert(0) += (*quantity).max(1);
                }

                // What came off a creature's corpse reaches the drop tables
                // through `combat`.
                let (fate, destination, sold) =
                    norrlog_core::encounter::LootFate::split(disposition);
                let record = norrlog_core::encounter::LootRecord {
                    timestamp: entry.timestamp,
                    item: item.clone(),
                    quantity: *quantity,
                    source: source.as_ref().map(|s| s.display(&self.player)),
                    sold_for_copper: sold,
                    fate,
                    destination,
                };
                if let Some(c) = record.sold_for_copper {
                    self.coin_from_sales += c;
                }
                let pickup = norrlog_api::Pickup {
                    item: record.item.trim().to_string(),
                    at: record.timestamp,
                    count: record.quantity,
                    source: record.source.clone(),
                    held: matches!(
                        record.fate,
                        norrlog_core::encounter::LootFate::Kept
                            | norrlog_core::encounter::LootFate::Stored
                    ),
                    zone: self.zone_at(record.timestamp),
                };
                self.all_loot.push(record);
                self.emit(norrlog_api::Event::Pickup(pickup));
            }
            Event::AbilityPointsGained { points, unspent } => {
                self.exp
                    .on_ability_points(entry.timestamp, *points, *unspent)
            }
            Event::AbilityPointsSpent {
                ability,
                rank,
                cost,
            } => self
                .exp
                .on_ability_spent(entry.timestamp, ability, *rank, *cost),
            Event::Death { victim, killer } => {
                if !victim.is_you() {
                    self.on_others.died(&victim.display(&self.player));
                }
                // Your own death strips your buffs. The client logs no fade
                // lines for it, so this is the only chance to notice.
                if victim.is_you() {
                    self.resolver.clear_on_death();
                }
                // Everything below is about a creature you killed, so your own
                // death is not it. Without this guard the credit check passed
                // on your death — a damage shield or thorns is enough to mark
                // you as damaged by you — and you were recorded as a creature
                // you had killed. That reached npc_kills and the bestiary, and
                // worst, experience attribution, where a death was counted as
                // a kill.
                //
                // Found by comparing CombatCollector against history.db over
                // the reference log: 580 creatures matched, plus one row for
                // the player. The collector has the check in an else already.
                else {
                    // Credit is by *participation*, not the killing blow. The game
                    // attributes the final hit to whoever landed it, which for a
                    // charming class is routinely your own charmed pet:
                    //   "Innoruuk, the Prince of Hate has been slain by Innoruuk`s Chosen!"
                    //   "Lady Vox has been slain by a priest of Nagafen!"
                    // Requiring your own killing blow silently discarded those
                    // kills from both experience attribution and boss lockouts.
                    //
                    // And participation is itself only a proxy: the game pays
                    // experience on kills you never touched when a groupmate,
                    // mercenary or pet finished them, and says so on the line
                    // before. So a fresh, unclaimed experience line credits
                    // the death too. Within a second, because coin and the
                    // corpse's last words can land between the two.
                    let paid = self
                        .xp_unclaimed
                        .take()
                        .is_some_and(|at| entry.timestamp - at <= norrlog_core::feed::PAID_WITHIN);
                    // Tasks and Sky quests take the same verdict through
                    // `quests`, which reads it from the context.
                    self.paid_death = paid;
                    let fought_it = paid
                        || self
                            .tracker
                            .current()
                            .and_then(|e| e.actors.get(&victim.key()))
                            .is_some_and(|s| s.damaged_by_you);
                    if killer.as_ref().is_some_and(|k| k.is_you()) || fought_it {
                        let name = victim.display(&self.player);
                        self.exp.on_kill(entry.timestamp, &name);
                        // The drop tables' denominator and the bestiary's
                        // health floor follow from the same verdict in
                        // `combat`.
                        // Difficulty comes from the zone, so use the zone we were
                        // in when it died, not wherever we ended up later.
                        let was_raid_target = self.lockouts.on_kill(
                            entry.timestamp,
                            &name,
                            self.tracker.current_zone(),
                        );
                        // Only raid targets. "Something died" is every other line
                        // in the log and would make the alert worthless.
                        if was_raid_target {
                            self.alerts
                                .on_signal(entry.timestamp, Signal::BossKilled { boss: &name });
                        }
                    }
                }
            }
            Event::ZoneChange { zone } => {
                // The zone as the client wrote it, for the record's
                // collectors; see the field. Set before they are dispatched
                // below, because the line announces an arrival that has
                // already happened.
                self.feed_zone = Some(zone.clone());
                // Where you are, remembered with its arrival time, so a pickup
                // can be placed later without a fight having been open.
                let place = norrlog_core::zone::Zone::parse(zone).name;
                self.emit(norrlog_api::Event::ZoneChanged {
                    zone: (!place.is_empty()).then(|| place.clone()),
                    raw: zone.clone(),
                });
                if self.zone_log.last().map(|(_, _, l)| l.as_str()) != Some(zone.as_str()) {
                    self.zone_log.push((entry.timestamp, place, zone.clone()));
                }
                // Most buffs do not survive a zone line in practice, but rather
                // than drop them we simply let them expire naturally.
                self.resolver.expire(entry.timestamp);
                self.exp.on_zone(entry.timestamp, zone);
                self.npcs.on_zone(zone);
            }
            // A handful of landing phrases are recognised as emotes — a dot
            // landing writes "a pledge familiar staggers." — so they never
            // reach the `Unknown` arm below where the rest are read.
            Event::Emote { actor, text } => {
                let who = actor.display(&self.player);
                let phrase = format!(" {text}.");
                self.note_effect_landed(entry.timestamp, &who, &phrase);
            }
            Event::Unknown => {
                // Effect flavour text is only recognisable via the spell
                // database, so it arrives here rather than as a typed event.
                let body = entry
                    .raw
                    .split_once("] ")
                    .map(|(_, b)| b)
                    .unwrap_or(&entry.raw);
                // Fade first, but only when it would end something actually
                // active. Many strings are both a landing and a wear-off
                // message, and reading a buff's expiry as a debuff landing
                // conjures effects the player never had.
                if self.resolver.is_fade_of_active(body) {
                    self.resolver.resolve_fade(entry.timestamp, body);
                } else if self.resolver.db().is_landing_text(body) {
                    self.resolver.resolve_landing(entry.timestamp, body);
                } else if self.resolver.db().is_fade_text(body) {
                    self.resolver.resolve_fade(entry.timestamp, body);
                } else {
                    // A spell landing on somebody else. Tried last, after
                    // every reading that concerns you: the strings overlap,
                    // and a buff of your own expiring must not be read as
                    // something taking hold on a creature.
                    //
                    // A charm is told apart the way the typed `'s eyes glaze
                    // over` case is: the text names no spell and several
                    // share each string, so it is a charm only when a charm
                    // of yours landed moments before. From the eqparser fork
                    // (1a3e47c), which until then could only see that one text.
                    let charmed = self
                        .resolver
                        .db()
                        .split_landing_on_other(body)
                        .filter(|(_, ids)| self.charm_among(entry.timestamp, ids))
                        .map(|(target, _)| norrlog_core::event::Actor::parse(target));
                    if let Some(target) = charmed {
                        self.tracker.set_charmed(entry.timestamp, &target, true);
                    }
                    // A slow deals no damage, so nothing about it ever reached
                    // the timeline; this is where it gets there.
                    self.note_effect_on_target(entry.timestamp, body);
                }
            }
            // A few spells land with a line shaped like a notice: a monk's
            // "You have entered the Drunken Monkey stance adequately." is
            // read as one so that it does not end the fight as a zone would,
            // and is still the stance taking hold.
            Event::System { text } => {
                if self.resolver.is_fade_of_active(text) {
                    self.resolver.resolve_fade(entry.timestamp, text);
                } else if self.resolver.db().is_landing_text(text) {
                    self.resolver.resolve_landing(entry.timestamp, text);
                }
            }
            _ => {}
        }

        // The record's collectors, on exactly the terms a feed gives them: the
        // zone as announced, and the fight as it stood *before* this line is
        // pushed. Before the push matters — a death is judged against the
        // encounter that was open when it was written, and pushing first
        // closes the fight and turns "did you fight this" into no.
        {
            let game = self.combat.drop_tracker().game();
            let Engine {
                record,
                trades,
                quests,
                combat,
                tracker,
                player,
                feed_zone,
                paid_death,
                ..
            } = self;
            let cx = Context {
                player,
                game,
                zone: feed_zone.as_deref(),
                gap: record_gap,
                encounter: tracker.current(),
                paid: std::mem::take(paid_death),
            };
            record.on_entry(&entry, &cx);
            trades.on_entry(&entry, &cx);
            quests.on_entry(&entry, &cx);
            combat.on_entry(&entry, &cx);
        }

        if let Some(done) = self.tracker.push(&entry) {
            // A fresh context, for the same reason the feed builds one: the
            // borrow above held the encounter that has just closed, and what
            // an observer wants here is the state the next line is read
            // against.
            {
                let game = self.combat.drop_tracker().game();
                let Engine {
                    record,
                    tracker,
                    player,
                    feed_zone,
                    ..
                } = self;
                let cx = Context {
                    player,
                    game,
                    zone: feed_zone.as_deref(),
                    gap: record_gap,
                    encounter: tracker.current(),
                    paid: false,
                };
                record.on_encounter_end(&done, &cx);
            }
            self.encounters.push(done);
            self.trim_timelines();
        }

        // Loot picked up after its fight closed. This runs *after* the tracker
        // sees the line, because the tracker closes a stale encounter lazily on
        // the next event — checking beforehand would still see it as open and
        // the loot would be lost from the per-fight view.
        if matches!(entry.event, Event::Loot { .. }) && self.tracker.current().is_none() {
            if let Some(rec) = self.all_loot.last().cloned() {
                if let Some(last) = self.encounters.last_mut() {
                    let within_grace =
                        rec.timestamp - last.end <= norrlog_core::encounter::LOOT_GRACE_SECONDS;
                    let already = last
                        .loot
                        .iter()
                        .any(|l| l.timestamp == rec.timestamp && l.item == rec.item);
                    if within_grace && !already {
                        last.loot.push(rec);
                    }
                }
            }
        }

        // Coin picked up after its fight closed, on the same grace as the loot
        // above. This used to be a rare case, because a fight stayed open long
        // after its last corpse hit the floor; now that the killing blow ends
        // it, the coin off that corpse nearly always arrives to a closed
        // encounter, and the tracker's own arm would silently drop it.
        if let Event::CoinLoot { coin } = &entry.event {
            if self.tracker.current().is_none() {
                if let Some(last) = self.encounters.last_mut() {
                    if entry.timestamp - last.end <= norrlog_core::encounter::LOOT_GRACE_SECONDS {
                        last.coin_copper += coin.as_copper();
                    }
                }
            }
        }

        // Alerts see the line *after* the trackers have digested it, so a rule
        // and the panels can never disagree about whether something happened.
        // Conclusions no single line states — a charm coming loose, a raid
        // target dying — are raised as signals from the arms above.
        self.note_line(&entry);
    }

    /// Release the per-event timeline of all but the most recent fights.
    ///
    /// Every encounter in the log stays in memory, and a full log holds
    /// thousands of them. Their summaries are small; a per-event list is not.
    /// The fights whose timeline anyone opens are the recent ones, so older
    /// fights keep their totals and give up their detail — and say so, rather
    /// than presenting an empty timeline as a quiet fight.
    fn trim_timelines(&mut self) {
        if self.encounters.len() <= TIMELINE_ENCOUNTERS {
            return;
        }
        let cut = self.encounters.len() - TIMELINE_ENCOUNTERS;
        for e in &mut self.encounters[..cut] {
            if e.timeline_retained {
                e.timeline = Vec::new();
                e.timeline_retained = false;
            }
        }
    }

    /// File every grant still waiting, against the level that explains them.
    ///
    /// `level` is 0 when nothing does. That is not a missing value to be
    /// filled in later: a spell granted on a change of invocation was granted
    /// because the character already met its requirement, so the level it
    /// arrived at says nothing about the level it is given at. Recording a 0
    /// keeps the two cases apart; guessing would merge them.
    fn file_grants(&mut self, _now: i64, level: u32) {
        for (at, spell) in std::mem::take(&mut self.pending_grants) {
            let build = self.build_label(at);
            self.grants.push(crate::stored::StoredGrant {
                spell,
                level,
                at,
                build,
            });
        }
    }

    /// Every grant read so far, with the still-unexplained ones filed as
    /// having no level. Called at a flush, where waiting longer is not an
    /// option: the log may simply end here.
    pub fn grants_to_persist(&self) -> Vec<crate::stored::StoredGrant> {
        let mut out = self.grants.clone();
        for (at, spell) in &self.pending_grants {
            out.push(crate::stored::StoredGrant {
                spell: spell.clone(),
                level: 0,
                at: *at,
                build: self.build_label(*at),
            });
        }
        out
    }

    /// In a one-class game, a different class stated is a switch: the buffs
    /// gathered so far belong to the other class, and the client drops them
    /// without a fade line. Five-day combat stances from a Warrior session
    /// otherwise sat on a Shaman's buff list.
    fn on_class_stated(&mut self, at: i64) {
        let Some(now) = self.classes.stated_class(at) else {
            return;
        };
        if self.buff_class.is_some_and(|was| was != now) {
            self.resolver.clear_buffs();
            // A persona has its own level; the last one's progress is not
            // this one's.
            self.exp.on_class_switch(at);
        }
        self.buff_class = Some(now);
    }

    fn observe_class_spell(&mut self, timestamp: i64, spell: &str) {
        if let Some(levels) = self.resolver.db().class_levels_for_name(spell) {
            self.classes.observe_spell(timestamp, spell, &levels);
        }
    }

    pub fn encounters(&self) -> &[Encounter] {
        &self.encounters
    }

    /// Declare how an effect should be classified, and persist it.
    ///
    /// Held by the daemon rather than the GUI so the overlay — which has no
    /// access to GUI config — classifies identically.
    pub fn set_buff_mark(&mut self, name: &str, mark: Option<BuffMark>) {
        self.resolver.set_mark(name, mark);
        self.save_marks();
    }

    pub fn buff_marks(&self) -> Vec<(String, BuffMark)> {
        self.resolver.marks()
    }

    /// Where declarations are stored between runs.
    fn marks_path(&self) -> Option<std::path::PathBuf> {
        // Hand-made state, not derived: this is a correction nothing can
        // regenerate, so it goes to the config directory rather than beside
        // the rebuildable database. See [`Engine::with_settings_dir`].
        self.settings_file("buff-marks.json")
    }

    fn save_marks(&self) {
        let Some(path) = self.marks_path() else {
            return;
        };
        let map: std::collections::BTreeMap<String, BuffMark> =
            self.resolver.marks().into_iter().collect();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(&map) {
            let _ = std::fs::write(&path, json);
        }
    }

    fn load_marks(&mut self) {
        let Some(path) = self.marks_path() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(map) = serde_json::from_str::<std::collections::BTreeMap<String, BuffMark>>(&text)
        else {
            eprintln!("[norrlogd] buff-marks.json is unreadable; ignoring it");
            return;
        };
        for (name, mark) in map {
            self.resolver.set_mark(&name, Some(mark));
        }
    }

    // -- Actor marks --------------------------------------------------------

    /// Say what `name` is, and whose: "player", "mercenary" or "pet", with
    /// the owner for the last two. `None` takes the mark back, and the log's
    /// own evidence applies again. Saved at once, and applied to every fight,
    /// past ones included, since the meter reads it when it is built.
    pub fn set_actor_mark(&mut self, name: &str, mark: Option<ActorMark>) {
        let key = name.trim().to_lowercase();
        if key.is_empty() {
            return;
        }
        match mark {
            Some(m) => {
                self.actor_marks.insert(key, m);
            }
            None => {
                self.actor_marks.remove(&key);
            }
        }
        self.save_actor_marks();
    }

    /// Say what class `name` is, or take it back with `None`. Saved at once
    /// and applied to every fight, as the marks are.
    pub fn set_actor_class(&mut self, name: &str, class: Option<norrlog_core::class::Class>) {
        let key = name.trim().to_lowercase();
        if key.is_empty() {
            return;
        }
        match class {
            Some(c) => {
                self.actor_classes.insert(key, c);
            }
            None => {
                self.actor_classes.remove(&key);
            }
        }
        let Some(path) = self.settings_file("actor-classes.json") else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let named: std::collections::BTreeMap<&str, &str> = self
            .actor_classes
            .iter()
            .map(|(k, c)| (k.as_str(), c.name()))
            .collect();
        if let Ok(json) = serde_json::to_string_pretty(&named) {
            let _ = std::fs::write(&path, json);
        }
    }

    fn load_actor_classes(&mut self) {
        let Some(text) = self
            .settings_file("actor-classes.json")
            .and_then(|p| std::fs::read_to_string(p).ok())
        else {
            return;
        };
        match serde_json::from_str::<std::collections::BTreeMap<String, String>>(&text) {
            Ok(map) => {
                self.actor_classes = map
                    .into_iter()
                    .filter_map(|(k, c)| Some((k, norrlog_core::class::parse_class_name(&c)?)))
                    .collect();
            }
            Err(_) => eprintln!("[norrlogd] actor-classes.json is unreadable; ignoring it"),
        }
    }

    /// The class to show for a meter row: yours as the log says it, anyone
    /// else's as you marked it.
    fn class_of(&self, key: &str, name: &str) -> Option<String> {
        let class = if key == "you" {
            self.active_class()
        } else {
            self.actor_classes.get(&name.to_lowercase()).copied()
        };
        class.map(|c| c.name().to_string())
    }

    pub fn actor_marks(&self) -> Vec<(String, ActorMark)> {
        self.actor_marks
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// What `name` is: the user's mark, else what the log showed.
    pub fn actor_role(&self, name: &str) -> (Option<norrlog_core::roster::Role>, Option<String>) {
        match self.actor_marks.get(&name.to_lowercase()) {
            Some(m) => (Some(m.role), m.owner.clone()),
            None => (self.roster.role(name), None),
        }
    }

    fn actor_marks_path(&self) -> Option<std::path::PathBuf> {
        // Hand-made, like the buff marks: a correction nothing regenerates.
        self.settings_file("actor-marks.json")
    }

    fn save_actor_marks(&self) {
        let Some(path) = self.actor_marks_path() else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.actor_marks) {
            let _ = std::fs::write(&path, json);
        }
    }

    fn load_actor_marks(&mut self) {
        let Some(path) = self.actor_marks_path() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        match serde_json::from_str(&text) {
            Ok(map) => self.actor_marks = map,
            Err(_) => eprintln!("[norrlogd] actor-marks.json is unreadable; ignoring it"),
        }
    }

    // -- Class modules ------------------------------------------------------

    /// Feed the ability timers and the melody.
    fn observe_cooldowns(&mut self, entry: &LogEntry) {
        let at = entry.timestamp;
        let class = self.active_class();
        if class != self.timers_for {
            self.timers_for = class;
            let timers = class.map(|c| self.class_timers(c)).unwrap_or_default();
            self.cooldowns.set_timers(timers);
        }
        match &entry.event {
            Event::Activated {
                source: norrlog_core::event::Actor::You,
                ability,
            } => {
                let recast = self.spell_recast(ability);
                self.cooldowns.used(at, ability, recast);
            }
            Event::CastStart {
                source,
                spell,
                singing,
            } if source.is_you() => {
                let recast = self.spell_recast(spell);
                self.cooldowns.used(at, spell, recast);
                // A song with a recast of its own (Lyrical Prankster) is timed
                // with the abilities, not sung in the melody.
                if *singing && recast.is_none() {
                    let duration = self.spell_duration(spell);
                    self.melody.sang(at, spell, duration);
                }
            }
            Event::AbilityCooldown { ability, remaining } => {
                self.cooldowns
                    .reported(at, ability, i64::try_from(*remaining).unwrap_or(i64::MAX));
            }
            _ => {}
        }
    }

    /// The reuse timer of every ability `class` has, from the spell file, by
    /// ability name without its rank. Where one name sits on two timers
    /// (NPC spells share player names), the class's own highest-level one.
    fn class_timers(
        &self,
        class: norrlog_core::class::Class,
    ) -> std::collections::HashMap<String, u32> {
        let mut best: std::collections::HashMap<String, (u8, u32)> =
            std::collections::HashMap::new();
        for s in self.resolver.db().all() {
            let level = s.class_levels[class.index()];
            if s.timer == 0 || level == norrlog_core::class::CLASS_CANNOT_CAST {
                continue;
            }
            let k = norrlog_core::class_module::ability_key(&s.name);
            match best.get(&k) {
                Some(&(l, _)) if l >= level => {}
                _ => {
                    best.insert(k, (level, s.timer));
                }
            }
        }
        best.into_iter().map(|(k, (_, t))| (k, t)).collect()
    }

    /// The spells called `name`, by its full name and failing that without
    /// its rank.
    fn spells_named(&self, name: &str) -> Vec<&norrlog_core::spell::Spell> {
        let db = self.resolver.db();
        let mut ids = db.candidates_for_name(name);
        if ids.is_empty() {
            ids = db.candidates_for_name(norrlog_core::spell::base_spell_name(name));
        }
        ids.iter().filter_map(|id| db.get(*id)).collect()
    }

    /// A spell's recast in seconds, when the spell file gives one. An AA's
    /// spell gives 0; the tracker learns those.
    fn spell_recast(&self, name: &str) -> Option<i64> {
        self.spells_named(name)
            .iter()
            .map(|s| i64::from(s.recast_ms / 1000))
            .max()
            .filter(|&r| r > 0)
    }

    fn spell_duration(&self, name: &str) -> Option<i64> {
        let level = self.resolver.level();
        self.spells_named(name)
            .iter()
            .map(|s| s.duration_seconds(level))
            .max()
            .filter(|&d| d > 0)
    }

    /// The class the character is playing: what it last stated, failing
    /// that the strongest evidence.
    fn active_class(&self) -> Option<norrlog_core::class::Class> {
        let now = self.now();
        self.classes.stated_class(now).or_else(|| {
            self.classes
                .current_trio(now, 24 * 3600)
                .into_iter()
                .next()
                .map(|c| c.class)
        })
    }

    /// The module for the class being played, unless it is switched off.
    pub fn class_module(&self) -> Option<&norrlog_core::class_module::ClassModule> {
        let class = self.active_class()?;
        self.class_modules
            .iter()
            .find(|m| m.class == class)
            .filter(|m| !self.class_modules_off.contains(m.class.name()))
    }

    /// Every module, whether it is on, and whether it is the one in use.
    pub fn class_modules(&self) -> serde_json::Value {
        let active = self.active_class();
        let list: Vec<serde_json::Value> = self
            .class_modules
            .iter()
            .map(|m| {
                let mut v = serde_json::to_value(m).unwrap_or_default();
                if let Some(o) = v.as_object_mut() {
                    o.insert(
                        "enabled".into(),
                        (!self.class_modules_off.contains(m.class.name())).into(),
                    );
                    o.insert("active".into(), (active == Some(m.class)).into());
                    o.insert("class".into(), m.class.name().into());
                }
                v
            })
            .collect();
        serde_json::json!({ "modules": list })
    }

    /// Switch a class's module on or off. False when no class has that name.
    pub fn set_class_module(&mut self, class: &str, enabled: bool) -> bool {
        let Some(m) = self
            .class_modules
            .iter()
            .find(|m| m.class.name().eq_ignore_ascii_case(class))
        else {
            return false;
        };
        let name = m.class.name().to_string();
        if enabled {
            self.class_modules_off.remove(&name);
        } else {
            self.class_modules_off.insert(name);
        }
        self.save_class_modules_off();
        true
    }

    fn class_panel(
        &self,
        now: i64,
        buffs: &[BuffInfo],
        auras: &[BuffInfo],
    ) -> Option<norrlog_api::ClassPanel> {
        use norrlog_core::class_module::buff_matches;
        let up = |name: &str| {
            buffs
                .iter()
                .chain(auras)
                .find(|b| buff_matches(name, &b.name))
        };
        let external = self.external_timers(now, &up);
        let Some(m) = self.class_module() else {
            // No module for this class, or it is off: the epics alone, once
            // one has been seen, under the class's name.
            if external.iter().all(|x| !x.up && x.next_in.is_none()) {
                return None;
            }
            return Some(norrlog_api::ClassPanel {
                class: self
                    .active_class()
                    .map_or("From others".to_string(), |c| c.name().to_string()),
                about: "What other classes put on you.".into(),
                external,
                ..Default::default()
            });
        };
        let watched = m
            .buffs
            .iter()
            .map(|w| {
                // The first of the line that is up, named as it is.
                let (name, b) = std::iter::once(&w.name)
                    .chain(&w.also)
                    .find_map(|n| up(n).map(|b| (n, Some(b))))
                    .unwrap_or((&w.name, None));
                norrlog_api::WatchedBuff {
                    name: name.clone(),
                    buff: b.map(|b| b.name.clone()),
                    remaining: b.and_then(|b| b.remaining),
                    warn: w.warn,
                    note: w.note.clone(),
                }
            })
            .collect();
        let slots = m
            .slots
            .iter()
            .map(|s| {
                let b = s.any_of.iter().find_map(|n| up(n));
                norrlog_api::SlotState {
                    label: s.label.clone(),
                    running: b.map(|b| b.name.clone()),
                    remaining: b.and_then(|b| b.remaining),
                    empty: s.empty.clone(),
                }
            })
            .collect();
        let cooldowns = m
            .cooldowns
            .iter()
            .map(|c| norrlog_api::CooldownRow {
                state: {
                    let s = self.cooldowns.state(&c.name, now);
                    // The module's name, without the rank: shorter, and the
                    // same whichever rank the character has trained. An
                    // upgrade with a name of its own is named as used, so
                    // "Assault X" is not shown as Mayhem.
                    let upgrade = norrlog_core::class_module::ability_key(&s.name)
                        != norrlog_core::class_module::ability_key(&c.name);
                    norrlog_core::class_module::CooldownState {
                        name: if upgrade {
                            s.name.clone()
                        } else {
                            c.name.clone()
                        },
                        ..s
                    }
                },
                group: c.group.clone(),
            })
            .collect::<Vec<_>>();
        // One row per timer: two of the module's names on one timer are one
        // row, and every other timer you have used gets a row of its own.
        let mut seen = std::collections::HashSet::new();
        let mut cooldowns: Vec<norrlog_api::CooldownRow> = cooldowns
            .into_iter()
            .filter(|r| r.state.timer.is_none_or(|t| seen.insert(t)))
            .collect();
        for (timer, name) in self.cooldowns.used_timers() {
            if seen.insert(timer) {
                cooldowns.push(norrlog_api::CooldownRow {
                    state: self.cooldowns.state(&name, now),
                    group: "other".into(),
                });
            }
        }
        let panel = m.panel.clone();
        let mut out = norrlog_api::ClassPanel {
            class: m.class.name().to_string(),
            about: m.about.clone(),
            buffs: watched,
            slots,
            cooldowns,
            panel: panel.clone(),
            external,
            ..Default::default()
        };
        match panel.as_deref() {
            Some("melody") => out.melody = self.melody.state(now),
            Some("on_targets") => {
                out.on_targets = self
                    .on_others
                    .report(now)
                    .into_iter()
                    .filter(|o| o.category == "detrimental" || o.category == "damage")
                    .collect();
            }
            Some("backstab") => out.backstab = self.ability_share("backstab"),
            _ => {}
        }
        Some(out)
    }

    /// The bard and shaman epics: on you now, and when the next is due by
    /// the last caster's recast. A cast lands on the group at once, so when
    /// it was only seen landing, the landing stands in for the cast.
    fn external_timers<'a>(
        &self,
        now: i64,
        up: &impl Fn(&str) -> Option<&'a BuffInfo>,
    ) -> Vec<norrlog_api::ExternalTimer> {
        use norrlog_core::class_module::{EXTERNALS, EXTERNAL_STALE};
        EXTERNALS
            .iter()
            .map(|x| {
                let on = up(x.name);
                let landed = on.and_then(|b| Some(now - (b.total? - b.remaining?)));
                let cast = self.externals.last(x.name);
                // The landing follows its cast by the cast time; a landing
                // well after the last cast seen is someone else's click.
                let at = match (cast.map(|c| c.0), landed) {
                    (Some(c), Some(l)) if l - c <= 15 => Some(c),
                    (Some(c), Some(l)) => Some(c.max(l)),
                    (c, l) => c.or(l),
                };
                norrlog_api::ExternalTimer {
                    name: x.name.to_string(),
                    label: x.label.to_string(),
                    up: on.is_some(),
                    remaining: on.and_then(|b| b.remaining),
                    caster: cast.map(|c| c.1.to_string()),
                    next_in: at
                        .filter(|t| now - t <= EXTERNAL_STALE)
                        .map(|t| (t + x.recast - now).max(0)),
                }
            })
            .collect()
    }

    /// One ability's part of your damage in the fight going on, or failing
    /// that the last one.
    fn ability_share(&self, ability: &str) -> Option<norrlog_api::AbilityShare> {
        let (enc, live) = match self.tracker.current() {
            Some(e) => (e, true),
            None => (self.encounters.last()?, false),
        };
        let you = enc.actors.get("you")?;
        let a = you.by_ability.get(ability)?;
        Some(norrlog_api::AbilityShare {
            ability: ability.to_string(),
            damage: a.total,
            hits: a.hits,
            crits: a.crits,
            share: if you.damage_done > 0 {
                a.total as f64 / you.damage_done as f64
            } else {
                0.0
            },
            live,
            finishers: {
                let mut v: Vec<_> = a
                    .finishers
                    .iter()
                    .map(|(f, (n, d))| (f.clone(), *n, *d))
                    .collect();
                v.sort_by_key(|a| std::cmp::Reverse(a.2));
                v
            },
        })
    }

    fn class_modules_path(&self) -> Option<std::path::PathBuf> {
        self.settings_file("class-modules.json")
    }

    fn save_class_modules_off(&self) {
        let Some(path) = self.class_modules_path() else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let json = serde_json::json!({ "off": self.class_modules_off });
        if let Ok(text) = serde_json::to_string_pretty(&json) {
            let _ = std::fs::write(&path, text);
        }
    }

    fn load_class_modules_off(&mut self) {
        let Some(path) = self.class_modules_path() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        #[derive(serde::Deserialize)]
        struct Saved {
            #[serde(default)]
            off: std::collections::BTreeSet<String>,
        }
        match serde_json::from_str::<Saved>(&text) {
            Ok(s) => self.class_modules_off = s.off,
            Err(_) => eprintln!("[norrlogd] class-modules.json is unreadable; ignoring it"),
        }
    }

    // -- Screenshot marks ---------------------------------------------------

    /// The line the client writes when it takes a picture.
    ///
    /// Matched on the text rather than given an `Event` variant because it is
    /// not an event about the game — nothing in the world happened, and every
    /// consumer of `Event` would have to learn to ignore it. It is a fact
    /// about the *client*. It goes out as `Event::ScreenshotTaken`, which is
    /// how the eqldb collector learns there is a picture to read.
    const TOOK_A_SHOT: &'static str = "Taking a screenshot...";

    fn note_screenshot(&mut self, entry: &LogEntry) {
        // The whole line after the timestamp, not a suffix of it. A player
        // typing the phrase into say or a tell ends a line with it too, and
        // ending on it is the only thing a suffix test can tell you.
        if norrlog_core::alert::strip_timestamp(&entry.raw).trim() != Self::TOOK_A_SHOT {
            return;
        }
        if let Some(off) = self.clock_offset {
            self.emit(norrlog_api::Event::ScreenshotTaken {
                log_ts: entry.timestamp,
                local_ts: entry.timestamp - off,
            });
        }
    }

    /// How many undrained events to keep. A client that stops reading loses
    /// the oldest, as a lagging broadcast receiver does; it never holds the
    /// engine's memory hostage.
    const MOST_PENDING_EVENTS: usize = 1024;

    /// Queue an event for `/api/events` — if the engine is live.
    ///
    /// The initial parse replays the whole log, and announcing months of loot
    /// to a client that has just connected would be noise, not news. The
    /// clock offset is set by the first live line and never by a backlog one,
    /// so it is the test.
    fn emit(&mut self, e: norrlog_api::Event) {
        if self.clock_offset.is_none() {
            return;
        }
        self.events.push_back(e);
        while self.events.len() > Self::MOST_PENDING_EVENTS {
            self.events.pop_front();
        }
    }

    /// Take every event queued since this was last called.
    pub fn take_events(&mut self) -> Vec<norrlog_api::Event> {
        self.events.drain(..).collect()
    }

    /// Items picked up since `since` that you could still photograph.
    ///
    /// Two filters, each of which exists because the answer is useless
    /// without it:
    ///
    /// * **Ungraded only.** A `+1` is a different tooltip from the item it is
    ///   a roll of, so a screenshot of one is not a screenshot of the other.
    ///   Everywhere else in this program a grade is folded away as noise;
    ///   here it disqualifies the drop outright.
    /// * **Recent.** Bags fill and chat scrolls; an item looted this morning
    ///   is a guess, not a fact. The caller picks the window.
    ///
    /// # What is deliberately *not* filtered
    ///
    /// Fate. This once dropped everything auto-sold or transmuted on pickup,
    /// on the reasoning that you cannot photograph what you no longer have.
    /// That was wrong about the game: the client writes a clickable item link
    /// into chat as it sells, and the link opens the same tooltip. On a
    /// character with auto-sell running it was also almost the whole list —
    /// 111 of the 148 wanted items in one real log had only ever been sold, so
    /// the panel stayed empty through exactly the sessions it existed for.
    ///
    /// [`RecentPickup::held`] carries the distinction instead, because it
    /// changes where you point the camera rather than whether you can.
    ///
    /// One entry per item, carrying the most recent sighting.
    pub fn recent_pickups(&self, since: i64) -> Vec<RecentPickup> {
        use norrlog_core::encounter::LootFate;
        use std::collections::HashMap;
        let mut map: HashMap<String, RecentPickup> = HashMap::new();
        for l in self.all_loot.iter().filter(|l| l.timestamp >= since) {
            if norrlog_core::drops::split_grade(&l.item).1.is_some() {
                continue;
            }
            let key = norrlog_core::drops::match_key(&l.item);
            if key.is_empty() {
                continue;
            }
            let e = map.entry(key).or_insert_with(|| RecentPickup {
                item: l.item.trim().to_string(),
                at: 0,
                count: 0,
                source: None,
                held: false,
                zone: None,
            });
            e.count += l.quantity;
            // Held if any copy inside the window is still yours: two dropped
            // and one auto-sold means you have one to point at.
            e.held |= matches!(l.fate, LootFate::Kept | LootFate::Stored);
            if l.timestamp >= e.at {
                e.at = l.timestamp;
                // The most recent corpse it came off, so the panel names one
                // that is probably still on the ground next to you.
                if l.source.is_some() {
                    e.source = l.source.clone();
                }
                // The place that copy came from, which is the one you can
                // still walk back to and photograph in.
                e.zone = self.zone_at(l.timestamp);
            }
        }
        let mut v: Vec<RecentPickup> = map.into_values().collect();
        v.sort_by_key(|p| std::cmp::Reverse(p.at));
        v
    }

    /// What has been hitting you, aggregated across every fight or one of them.
    ///
    /// Built from the *receiving* side, so a mob that split its attention only
    /// contributes what actually landed on you.
    pub fn incoming_report(&self, encounter_id: Option<u64>) -> IncomingReport {
        use std::collections::HashMap;
        let mut by_kind: HashMap<String, (u64, u64, u64)> = HashMap::new();
        let mut by_ability: HashMap<String, (u64, u64, u64)> = HashMap::new();
        let mut by_source: HashMap<String, (u64, u64, u64)> = HashMap::new();
        let mut r = IncomingReport {
            encounter_id,
            ..Default::default()
        };

        // The open encounter is searched alongside the closed ones. Asking for
        // a fight by id and getting nothing back because it is the one you are
        // still in makes this unusable for anything live — which is the moment
        // you most want to know what is hitting you.
        let selected: Vec<&Encounter> = match encounter_id {
            Some(id) => self
                .encounters
                .iter()
                .chain(self.tracker.current())
                .filter(|e| e.id == id)
                .collect(),
            None => self
                .encounters
                .iter()
                .chain(self.tracker.current())
                .collect(),
        };

        for e in selected {
            let Some(you) = e.actors.get("you") else {
                continue;
            };
            r.total += you.damage_taken;
            r.hits_taken += you.damage_taken_hits();
            r.attacks_missed += you.attacks_missed;
            r.attacks_avoided += you.avoided;
            r.deaths += you.deaths;

            for (k, v) in &you.damage_taken_by_kind {
                by_kind.entry(k.clone()).or_default().0 += v;
            }
            for (k, a) in &you.damage_taken_by_ability {
                let e = by_ability.entry(k.clone()).or_default();
                e.0 += a.total;
                e.1 += a.hits;
                e.2 = e.2.max(a.max);
                if a.max > r.biggest_hit {
                    r.biggest_hit = a.max;
                    r.biggest_hit_from = Some(k.clone());
                }
            }
            for (k, v) in &you.damage_taken_by_source {
                by_source.entry(k.clone()).or_default().0 += v;
            }
        }

        let total = r.total.max(1) as f64;
        let to_rows = |m: HashMap<String, (u64, u64, u64)>| -> Vec<IncomingRow> {
            let mut v: Vec<IncomingRow> = m
                .into_iter()
                .map(|(name, (t, hits, max))| IncomingRow {
                    name,
                    total: t,
                    hits,
                    max,
                    avg: if hits > 0 {
                        t as f64 / hits as f64
                    } else {
                        0.0
                    },
                    share: t as f64 / total,
                })
                .collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.total));
            v
        };
        r.by_kind = to_rows(by_kind);
        r.by_ability = to_rows(by_ability);
        r.by_source = to_rows(by_source);

        let swings = r.hits_taken + r.attacks_missed + r.attacks_avoided;
        r.avoidance_rate = if swings > 0 {
            (r.attacks_missed + r.attacks_avoided) as f64 / swings as f64
        } else {
            0.0
        };
        r
    }

    /// The class trio in effect at `now`, as "WAR/DRU/BRD".
    ///
    /// Empty until the detector has three classes' worth of evidence, so early
    /// kills stay honestly unattributed rather than being credited to whatever
    /// build the character later became.
    /// A day either side, matching the window the live class panel uses.
    ///
    /// Narrower windows read as more precise but are not: a build changes
    /// every few days at most, while the evidence for a class that casts
    /// nothing — Warrior, whose skills are long since capped and therefore
    /// silent — arrives only every few hours. Too tight a window simply loses
    /// it, and a shared-spell class takes the slot instead.
    pub fn build_label(&self, at: i64) -> String {
        let trio = self.current_loadout(at);
        if trio.len() < 3 {
            return String::new();
        }
        trio.iter()
            .map(|c| c.abbrev())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// The classes believed active at a moment, in canonical order.
    ///
    /// Canonical order, not the order the evidence happened to arrive in. The
    /// label built from this is a grouping key: a spell set named
    /// "WAR / BRD / DRU" and another named "WAR / DRU / BRD - Buffs" describe
    /// the same build, and ordering by whichever was loaded last split one
    /// build into two in the kill history.
    ///
    /// A declared spell set answers first. `trio_around` reaches the same
    /// verdict when one exists — it consults the same table — but gets there
    /// by tallying every piece of class evidence ever recorded, cloning a
    /// reason string per entry, to attach scores and reasons that neither
    /// caller here ever reads. On this character that is a full scan of tens
    /// of thousands of observations, and `summarise` runs it once per row: a
    /// 300-fight page cost two seconds, a build-filtered query forty-five,
    /// all of it under the engine lock that the live tail also wants.
    fn current_loadout(&self, at: i64) -> Vec<norrlog_core::class::Class> {
        let mut trio = self
            .classes
            .declared_trio(at, 24 * 3600)
            .unwrap_or_else(|| {
                // Nothing declared near this moment: fall back to weighing the
                // evidence, which is what the scores exist for.
                self.classes
                    .trio_around(at, 24 * 3600)
                    .into_iter()
                    .map(|c| c.class)
                    .collect()
            });
        trio.sort_by_key(|c| c.index());
        trio
    }

    /// Apply levels the player entered, from the history database.
    pub fn set_stated_level(&mut self, class: norrlog_core::class::Class, level: u32, at: i64) {
        self.class_levels.set_stated(class, level, at);
    }

    /// Tell the bestiary what level the character was before this log opened.
    ///
    /// Nothing in a log states your level; it is only ever learned from a
    /// level-up line. So the first log the daemon reads is fine, and every log
    /// after a roll is not — the client opens a new file mid-session and the
    /// character will not level again for hours, during which every swing
    /// would be filed against level 0.
    ///
    /// That matters more now that these rows persist. Filed at 0 they do not
    /// merely read wrong, they key wrong: `(character, level, stance)` is the
    /// pairing, so the same fights split into an "unknown level" row that no
    /// later log will ever join up with. Seeding from what the store already
    /// knows keeps one pairing one row across a roll.
    /// Set what the experience bar shows now, or clear it with `None`.
    /// Returns what was recorded, for the caller to save.
    pub fn set_xp_bar(&mut self, stated: Option<f64>) -> Option<XpBar> {
        self.xp_ding = None;
        self.xp_bar_moved = false;
        self.xp_bar = stated.map(|stated| XpBar {
            level: self.exp.current_record().level.unwrap_or(0),
            stated: stated.clamp(0., 100.),
            counted: self.exp.current_percent(),
        });
        self.xp_bar
    }

    /// Move the bar reading on to `level`, standing at `stated` with the
    /// log's count as it is now. A reading made once then holds level after
    /// level: the log's own count starts every level at the gain that
    /// crossed it, which it can only split by guessing where the old level
    /// stood, and came out 0.162% short on live EQ.
    fn carry_xp_bar(&mut self, level: u32, stated: f64) {
        self.xp_bar = Some(XpBar {
            level,
            stated: stated.clamp(0., 100.),
            counted: self.exp.current_percent(),
        });
        self.xp_bar_moved = true;
    }

    /// The bar reading, when it has moved on by itself since this was last
    /// asked, for the caller to save.
    pub fn take_moved_xp_bar(&mut self) -> Option<Option<XpBar>> {
        std::mem::take(&mut self.xp_bar_moved).then_some(self.xp_bar)
    }

    /// Kills to the next level at this level's experience per kill.
    fn kills_to_next_level(&self) -> Option<u32> {
        let r = self.exp.current_record();
        let per_kill = r.percent_per_kill();
        (per_kill > 0.).then(|| ((100. - self.xp_percent()).max(0.) / per_kill).ceil() as u32)
    }

    /// A bar reading saved earlier, as [`Engine::set_xp_bar`] recorded it.
    pub fn restore_xp_bar(&mut self, bar: XpBar) {
        self.xp_bar = Some(bar);
    }

    /// Whether the bar reading is about the level now in progress. A level
    /// gained since starts from zero, where the log's own count is right.
    fn xp_bar_applies(&self) -> bool {
        self.xp_bar
            .is_some_and(|b| b.level == self.exp.current_record().level.unwrap_or(0))
    }

    /// Progress through the level, from the bar reading when it applies.
    fn xp_percent(&self) -> f64 {
        let counted = self.exp.current_percent();
        match self.xp_bar {
            Some(b) if self.xp_bar_applies() => (b.stated + counted - b.counted).clamp(0., 100.),
            _ => counted,
        }
    }

    /// Time to the next level at the current rate, from the bar reading
    /// when it applies: the log's own count would promise a level too late.
    fn seconds_to_next_level(&self, now: i64) -> Option<i64> {
        if !self.xp_bar_applies() {
            return self.exp.seconds_to_next_level(now);
        }
        let rate = self.exp.current_rate_per_hour(now);
        (rate > 0.).then(|| ((100. - self.xp_percent()).max(0.) / rate * 3600.) as i64)
    }

    pub fn set_known_level(&mut self, level: u32) {
        if level > 0 {
            self.combat.bestiary_mut().on_level(level);
        }
    }

    /// Per-class levels, and whether a `/who` would settle anything.
    /// This game's level cap.
    pub fn level_cap(&self) -> u32 {
        self.class_levels.cap()
    }

    pub fn class_level_report(&self) -> norrlog_core::classlevel::ClassLevelReport {
        self.class_levels.report(
            &self.current_loadout(self.now()),
            &self.classes.classes_ever_declared(),
        )
    }

    /// Every class with evidence in the last day, ranked, including the ones
    /// the trio selection rejected.
    pub fn class_ranking(&self) -> Vec<norrlog_core::class::ClassScore> {
        let now = self.now();
        self.classes.ranked_in_window(now - 24 * 3600, now)
    }

    /// History worth keeping between sessions.
    ///
    /// Only boss kills, the fights that contained them, levels and AA are
    /// persisted. Ordinary trash fights are deliberately left out: there are
    /// thousands, they are re-derivable from the log, and none of them backs a
    /// build guide. Each kill is matched to the encounter it happened in so
    /// the stored row carries the fight's duration and your damage, which is
    /// what per-raid averages are built from.
    pub fn history_to_persist(&self) -> HistoryRows {
        let mut kills = Vec::new();
        let mut encs = Vec::new();

        for k in self.lockouts.kills() {
            let summary = self
                .encounter_containing(k.timestamp)
                .map(|e| self.summarise(e, false));
            let (duration, your_damage, your_dps) = summary
                .as_ref()
                .map(|s| (s.duration, s.your_damage, s.your_dps))
                .unwrap_or((0, 0, 0.0));
            let build = self.build_label(k.timestamp);
            kills.push(crate::stored::StoredKill {
                timestamp: k.timestamp,
                boss: k.boss.clone(),
                difficulty: k.difficulty,
                zone: k.zone.clone(),
                solo: k.solo,
                build: build.clone(),
                duration,
                your_damage,
                your_dps,
            });
        }

        // Every fight, not only the ones that happened to contain a boss.
        // Encounters used to reach the store solely as a boss kill's companion,
        // which meant the build that fought an ordinary fight was lost on
        // restart and none of it could be searched by class combination.
        for e in self
            .encounters
            .iter()
            .chain(self.tracker.current())
            .filter(|e| e.is_significant() && e.involves_you())
            .map(|e| self.summarise(e, false))
        {
            encs.push(crate::stored::StoredEncounter {
                start: e.start,
                end: e.end,
                title: e.title,
                zone: e.zone.unwrap_or_default(),
                duration: e.duration,
                your_damage: e.your_damage,
                your_dps: e.your_dps,
                total_damage: e.damage_to_enemies,
                kills: e.kills as u32,
                deaths: e.your_deaths as u32,
                build: e.build,
                difficulty: e.difficulty,
            });
        }

        let levels = self
            .levels_with_build()
            .into_iter()
            .filter(|l| l.level.is_some() && l.complete)
            .map(|l| crate::stored::StoredLevel {
                level: l.level.unwrap_or(0),
                started: l.started,
                ended: l.ended.unwrap_or(0),
                seconds: l.seconds,
                kills: l.kills,
                percent: l.percent,
                build: l.build.clone(),
                zones: serde_json::to_string(&l.zones).unwrap_or_else(|_| "[]".into()),
            })
            .collect();

        // The stored rank is the *client* ladder position, not the rank the
        // player has. Nothing here reads it back — the table exists for eqdb,
        // which lines these up against the wiki's per-rank price list, and the
        // wiki numbers a toggle's ladder the way the client does: ten entries
        // for five ranks. Storing the real rank would land every observation
        // on the wrong rung of that ladder.
        let aa = self
            .exp
            .aa_purchases()
            .into_iter()
            .map(|p| (p.ability, p.client_rank, p.spent, p.last_seen))
            .collect();

        (kills, encs, levels, aa)
    }

    /// The completed encounter a timestamp falls inside, if any.
    fn encounter_containing(&self, ts: i64) -> Option<&Encounter> {
        self.encounters
            .iter()
            .find(|e| ts >= e.start && ts <= e.end + norrlog_core::encounter::LOOT_GRACE_SECONDS)
    }

    /// Where you were at a given moment, as a place name.
    ///
    /// The zone line you last walked through before then, and nothing else.
    /// The fight a moment belongs to is not a second opinion — an encounter
    /// takes its zone from the same lines this does — so a log whose head
    /// predates any zone line answers `None` here rather than reaching for the
    /// zone you happen to be standing in now. A pickup that cannot be placed
    /// should make no claim about where it came from.
    pub fn zone_at(&self, ts: i64) -> Option<String> {
        self.zone_log
            .iter()
            .rev()
            .find(|(at, _, _)| *at <= ts)
            .map(|(_, z, _)| z.clone())
    }

    /// [`Engine::zone_at`] as the client wrote it, mode and tier included.
    fn zone_label_at(&self, ts: i64) -> Option<String> {
        self.zone_log
            .iter()
            .rev()
            .find(|(at, _, _)| *at <= ts)
            .map(|(_, _, l)| l.clone())
    }

    /// Whether a named effect wearing off a creature ends its charm.
    ///
    /// True for a charm spell, and also when the database has never heard of
    /// the spell — without the data to rule it out, ending the charm is the
    /// safer error, since the alternative credits an enemy's own damage to
    /// you. A spell that is known and is not a charm leaves the charm alone.
    fn fading_effect_ends_a_charm(&self, spell: &str) -> bool {
        let db = self.resolver.db();
        let base = norrlog_core::spell::base_spell_name(spell);
        let candidates = db.candidates_for_name(base);
        if candidates.is_empty() {
            return true;
        }
        candidates
            .iter()
            .filter_map(|id| db.get(*id))
            .any(|sp| sp.is_charm)
    }

    /// Whether a spell name, with or without its rank, is a charm.
    fn spell_is_charm(&self, spell: &str) -> bool {
        let db = self.resolver.db();
        db.candidates_for_name(norrlog_core::spell::base_spell_name(spell))
            .iter()
            .filter_map(|id| db.get(*id))
            .any(|sp| sp.is_charm)
    }

    fn note_charm_failure(&mut self, at: i64, target: &str, kind: &'static str, spell: &str) {
        self.charm_failures.push(CharmFailure {
            at,
            target: target.to_string(),
            kind,
            spell: spell.to_string(),
        });
        // Bound the list, but do not age it here: pruning against the newest
        // failure's own timestamp means a lone entry never expires, because
        // nothing later ever arrives to push it out. Age is applied when the
        // report is read, against the current time.
        if self.charm_failures.len() > CHARM_FAILURE_MAX {
            let excess = self.charm_failures.len() - CHARM_FAILURE_MAX;
            self.charm_failures.drain(0..excess);
        }
        // Two of the three failure lines name nobody and no spell, so a text
        // rule on them could not say what failed. This one can.
        self.alerts
            .on_signal(at, Signal::CharmResisted { target, how: kind });
    }

    /// You, or a name the client has positively said is a person; see
    /// [`norrlog_core::collect::CombatCollector::is_person`].
    fn is_a_player(&self, name: &str) -> bool {
        self.combat.is_person(name)
    }

    /// Charm state and recent failures.
    pub fn charm_report(&self) -> CharmReport {
        let now = self.now();
        let cur = self.tracker.current();
        // Aged here rather than on insert: the overlay must go quiet on its
        // own after a fight, not sit showing a resist from hours ago because
        // it happened to be the last one.
        let mut failures: Vec<CharmFailure> = self
            .charm_failures
            .iter()
            .filter(|f| now - f.at <= CHARM_FAILURE_WINDOW)
            .cloned()
            .collect();
        failures.reverse();
        CharmReport {
            recent_failures: failures.iter().filter(|f| now - f.at <= 60).count(),
            // The live set, not the encounter's `charmed_by_you` flag: that one
            // is sticky on purpose, so reading it here listed every creature
            // charmed during the fight and cleared none of them on a break.
            charmed: self.tracker.charmed_now(),
            uptime: cur.map(|e| e.charm_uptime()).unwrap_or(0.0),
            breaks: cur.map(|e| e.charm_breaks()).unwrap_or(0),
            failures,
        }
    }

    /// Record a duration effect of yours landing on a creature.
    ///
    /// The phrase alone is not enough to name the spell — several share one,
    /// which is the whole reason charm detection pairs the text with a cast —
    /// so the same pairing is required here: the spell must be one you cast
    /// within the resolver's association window. Without that a mob slowing
    /// itself, or a groupmate's slow, would be recorded as yours.
    ///
    /// Only effects with a real duration are kept. An instant detrimental has
    /// no span to draw, and drawing it as a zero-length bar would say the
    /// opposite of what it means.
    fn note_effect_on_target(&mut self, timestamp: i64, body: &str) {
        let Some((target, span)) =
            self.resolver
                .db()
                .split_landing_on_other(body)
                .and_then(|(t, ids)| {
                    self.resolve_span(timestamp, ids)
                        .map(|s| (t.to_string(), s))
                })
        else {
            return;
        };
        let (name, seconds, category) = span;
        self.tracker
            .note_effect(timestamp, timestamp + seconds, &name, &target, &category);
        self.on_others
            .landed(timestamp, timestamp + seconds, &name, &target, &category);
    }

    /// The same, for lines the parser already split for us.
    ///
    /// Most landing phrases never reach [`Self::note_effect_on_target`],
    /// because they are not `Unknown`: `staggers` is one of a handful the
    /// parser recognises as an emote, and `'s eyes glaze over.` has a rule of
    /// its own for charm detection. They are landings all the same.
    fn note_effect_landed(&mut self, timestamp: i64, target: &str, phrase: &str) {
        // With and without the leading space: the spell file keeps it on some
        // phrases (`'s eyes glaze over.`) and not others (`staggers.`), and an
        // emote hands us the words with neither the space nor the full stop.
        let db = self.resolver.db();
        let ids = [phrase, phrase.trim_start()]
            .into_iter()
            .map(|p| db.candidates_for_landing_on_other(p))
            .find(|ids| !ids.is_empty())
            .unwrap_or(&[]);
        let Some((name, seconds, category)) = self.resolve_span(timestamp, ids) else {
            return;
        };
        self.tracker
            .note_effect(timestamp, timestamp + seconds, &name, target, &category);
        self.on_others
            .landed(timestamp, timestamp + seconds, &name, target, &category);
    }

    /// Pick the spell behind a landing, and how long it should run.
    ///
    /// The phrase alone is not enough to name the spell — `staggers.` belongs
    /// to nearly six hundred of them, which is the whole reason charm
    /// detection pairs the text with a cast — so the same pairing is required
    /// here: the spell must be one you cast within the resolver's association
    /// window. Without that, a mob slowing itself or a groupmate's slow would
    /// be recorded as yours.
    ///
    /// The order of the tests is load-bearing. Six hundred candidates on a
    /// line that appears thousands of times over a log is enough for this to
    /// matter: the two field comparisons reject nearly all of them and cost
    /// nothing, `cast_recently` searches, and building the category string is
    /// left until there is a winner to build it for.
    fn resolve_span(&self, timestamp: i64, ids: &[u32]) -> Option<(String, i64, String)> {
        let db = self.resolver.db();
        let level = self.resolver.level();
        // The rank you cast, when it is among the candidates, is the one that
        // landed, and its siblings are out even if they last longer: "Harm
        // Touch VI" is instant and "Harm Touch XII" is a 36 s dot under the
        // same phrase, and matching on the base name drew a 36 s bar for a
        // spell with no duration at the rank cast. Found from the few recent
        // casts rather than by testing every candidate. `ids` is sorted.
        let exact: Vec<u32> = self
            .resolver
            .recent_cast_names(timestamp)
            .flat_map(|n| db.candidates_for_name(n).iter().copied())
            .filter(|id| ids.binary_search(id).is_ok())
            .collect();
        let pool: &[u32] = if exact.is_empty() { ids } else { &exact };
        let best = pool
            .iter()
            .filter_map(|id| db.get(*id))
            // Only effects with a real duration. An instant has no span to
            // draw, and a zero-length bar would say the opposite of what it
            // means; a permanent has no end worth drawing on one fight.
            .filter(|sp| sp.is_timed_buff() && !sp.is_permanent())
            .filter(|sp| !exact.is_empty() || self.resolver.cast_recently(timestamp, &sp.name))
            // Longest of the candidates you cast: ranks of one spell share a
            // phrase, and the one still in your book is the longer. Candidates
            // are in id order, so a tie goes the same way every run.
            .max_by_key(|sp| sp.duration_seconds(level))?;
        let seconds = best.duration_seconds(level);
        if seconds <= 0 {
            return None;
        }
        let category = serde_json::to_value(best.category())
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "other".to_string());
        Some((best.name.clone(), seconds, category))
    }

    /// Whether a landing on someone else was a charm you cast.
    ///
    /// Requires both that the text belongs to a charm spell and that you cast
    /// that same spell within the resolver's association window — the pairing
    /// is what disambiguates a charm from a mez sharing the phrase.
    fn landed_effect_is_your_charm(&self, timestamp: i64, text: &str) -> bool {
        self.charm_among(
            timestamp,
            self.resolver.db().candidates_for_landing_on_other(text),
        )
    }

    /// Whether any of these spells is a charm you cast within the resolver's
    /// association window.
    fn charm_among(&self, timestamp: i64, ids: &[u32]) -> bool {
        ids.iter()
            .filter_map(|id| self.resolver.db().get(*id))
            .any(|sp| sp.is_charm && self.resolver.cast_recently(timestamp, &sp.name))
    }

    /// The AA catalogue from `/alt list`, matched against what has been bought.
    pub fn aa_report(&self) -> AaReport {
        let owned: std::collections::HashMap<String, (u32, u32)> = self
            .exp
            .aa_purchases()
            .into_iter()
            // The client rank, because the `/alt list` ladder is numbered that
            // way — a toggle's rank 5 sits at position 10 in the dump.
            .map(|p| (p.ability.to_lowercase(), (p.client_rank, p.spent)))
            .collect();
        self.aa.report(&owned)
    }

    /// Private conversations, threaded by correspondent.
    pub fn tell_report(&self) -> TellReport {
        self.tells.report()
    }

    /// Plane of Sky quest progress, flagged against the character's classes.
    /// Sky turn-ins seen in this log, for the history database.
    pub fn sky_turn_ins(&self) -> Vec<(String, i64)> {
        self.quests.sky_tracker().turn_in_log()
    }

    /// Fold stored turn-in counts into a report.
    ///
    /// The tracker only knows the log in front of it. Counts kept in history
    /// span every log ever parsed, so where history knows more it wins — a
    /// quest turned in five times last week should not read as new because
    /// the log rotated.
    pub fn apply_stored_turn_ins(report: &mut SkyReport, stored: &[(String, u32, i64)]) {
        for q in report.quests.iter_mut() {
            if let Some((_, count, last)) = stored.iter().find(|(n, _, _)| n == &q.name) {
                if *count > q.completed {
                    q.completed = *count;
                    q.last_completed = Some(*last);
                }
            }
        }
    }

    pub fn sky_report(&self) -> SkyReport {
        let now = self.current_class_names();
        // Every class ever put in a loadout, so a respec does not hide the
        // sets you were part-way through collecting for the old one.
        let mut played: Vec<String> = self
            .classes
            .classes_ever_declared()
            .into_iter()
            .map(|c| c.name().to_string())
            .collect();
        for c in &now {
            if !played.contains(c) {
                played.push(c.clone());
            }
        }
        self.quests.sky_tracker().report_for(&now, &played)
    }

    /// The character's current classes by full name, for matching against
    /// data keyed on class ("Warrior", not "WAR").
    fn current_class_names(&self) -> Vec<String> {
        self.classes
            .current_trio(self.now(), 24 * 3600)
            .into_iter()
            .map(|c| c.class.name().to_string())
            .collect()
    }

    /// Add or replace a Sky quest definition, and persist the catalogue.
    pub fn define_sky_quest(&mut self, def: SkyQuestDef) {
        self.quests.sky_tracker_mut().define(def);
        self.save_sky_quests();
    }

    fn sky_path(&self) -> Option<std::path::PathBuf> {
        // Hand-made state, not derived: this is a correction nothing can
        // regenerate, so it goes to the config directory rather than beside
        // the rebuildable database. See [`Engine::with_settings_dir`].
        self.settings_file("sky-quests.json")
    }

    fn save_sky_quests(&self) {
        let Some(path) = self.sky_path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(self.quests.sky_tracker().definitions()) {
            let _ = std::fs::write(&path, json);
        }
    }

    fn load_sky_quests(&mut self) {
        let Some(path) = self.sky_path() else { return };
        let Ok(text) = std::fs::read_to_string(&path) else {
            // No file yet: keep the seeded table.
            return;
        };
        match serde_json::from_str::<Vec<SkyQuestDef>>(&text) {
            Ok(defs) => self.quests.sky_tracker_mut().set_definitions(defs),
            Err(_) => {
                eprintln!("[norrlogd] sky-quests.json is unreadable; using the built-in table")
            }
        }
    }

    /// What the log has said that the quest lines can use.
    /// Everything the log shows dying at or after `since`, in your fights,
    /// as [`norrlog_core::questline::kill_key`]s.
    pub fn killed_since(&self, since: i64) -> std::collections::HashSet<String> {
        self.encounters
            .iter()
            .chain(self.tracker.current())
            .filter(|e| e.end >= since)
            .flat_map(|e| &e.deaths)
            .filter(|d| d.timestamp >= since)
            .map(|d| norrlog_core::questline::kill_key(&d.victim))
            .collect()
    }

    pub fn questline_evidence(&self) -> norrlog_core::questline::Evidence {
        self.quests.questline_evidence().clone()
    }

    /// Quest-line lines ticked by hand, by character then line id. A tick is
    /// the player's word and nothing can regenerate it, so it goes to the
    /// config directory. See [`Engine::with_settings_dir`].
    fn questline_ticks_path(&self) -> Option<std::path::PathBuf> {
        self.settings_file("questline-ticks.json")
    }

    fn read_questline_ticks(
        &self,
    ) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
        self.questline_ticks_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// This character's hand ticks.
    pub fn questline_ticks(&self) -> std::collections::BTreeSet<String> {
        self.read_questline_ticks()
            .remove(&self.player.to_lowercase())
            .unwrap_or_default()
    }

    /// Tick or untick a line for this character.
    pub fn set_questline_tick(&self, line: &str, on: bool) -> anyhow::Result<()> {
        let path = self
            .questline_ticks_path()
            .ok_or_else(|| anyhow::anyhow!("no config directory to keep ticks in"))?;
        let mut all = self.read_questline_ticks();
        let mine = all.entry(self.player.to_lowercase()).or_default();
        if on {
            mine.insert(line.to_string());
        } else {
            mine.remove(line);
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&all)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Tasks and achievements.
    pub fn task_report(&self) -> TaskReport {
        self.quests.task_tracker().report()
    }

    /// Seed a task's objectives, and persist them.
    pub fn define_task(&mut self, def: TaskDef) {
        self.quests.task_tracker_mut().define(def);
        self.save_task_defs();
    }

    /// Where hand-seeded task definitions live between runs.
    ///
    /// Separate from the log entirely: the client never states a task's
    /// objectives, so this is knowledge the player supplies and we must not
    /// lose on restart.
    fn task_defs_path(&self) -> Option<std::path::PathBuf> {
        // Hand-made state, not derived: this is a correction nothing can
        // regenerate, so it goes to the config directory rather than beside
        // the rebuildable database. See [`Engine::with_settings_dir`].
        self.settings_file("tasks.json")
    }

    fn save_task_defs(&self) {
        let Some(path) = self.task_defs_path() else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.quests.task_tracker().definitions()) {
            let _ = std::fs::write(&path, json);
        }
    }

    fn load_task_defs(&mut self) {
        let Some(path) = self.task_defs_path() else {
            return;
        };
        let defs: Vec<TaskDef> = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(d) => d,
                Err(_) => {
                    eprintln!("[norrlogd] tasks.json is unreadable; using defaults");
                    Vec::new()
                }
            },
            // No file yet: ship the known task so a fresh install is useful.
            Err(_) => norrlog_core::task::seed_definitions(),
        };
        for d in defs {
            self.quests.task_tracker_mut().define(d);
        }
    }

    /// Tradeskill activity: skill progress, combines and components.
    pub fn tradeskill_report(&self) -> TradeskillReport {
        // Tagged with the game by the collector.
        self.trades.report()
    }

    /// Where items were seen coming from, and how often.
    pub fn drop_report(&self) -> DropReport {
        self.combat.drop_tracker().report()
    }

    /// Creature profiles, keyed by zone, mode and difficulty.
    /// What considers in this log said, keyed to join the bestiary.
    pub fn considers_seen(&self) -> norrlog_core::bestiary::ConsiderSeen {
        let mut out = norrlog_core::bestiary::ConsiderSeen::new();
        for c in self.record.considered().values() {
            let e = out
                .entry(norrlog_core::bestiary::consider_key(&c.name))
                .or_default();
            for (&level, &times) in &c.levels {
                *e.0.entry(level).or_default() += times;
            }
            e.1 |= c.rare;
        }
        out
    }

    pub fn bestiary_report(&self) -> BestiaryReport {
        self.combat.bestiary().report()
    }

    /// Every health measurement this log produced, one row per death.
    ///
    /// Separate from the report because it is evidence rather than a summary:
    /// the store keeps these so a median can be taken across every log, which
    /// no amount of per-log spreads would allow.
    pub fn bestiary_health_samples(&self) -> Vec<HealthSample> {
        self.combat.bestiary().health_samples()
    }

    /// Which game this engine's log is from.
    pub fn game(&self) -> Game {
        self.combat.drop_tracker().game()
    }

    /// The record as it stands, settled but not disturbed.
    ///
    /// See [`crate::record`] for why this clones rather than finishing the
    /// live collectors in place.
    pub fn record(&self) -> crate::record::Settled {
        self.record.settle(
            &self.player,
            self.combat.drop_tracker().game(),
            self.feed_zone.as_deref(),
        )
    }

    /// Every record report, filed under `source`.
    ///
    /// `source` is the log's stem, which is the tag these rows have always
    /// carried.
    pub fn record_reports(&self, source: &str) -> crate::record::Reports {
        self.record().reports(source)
    }

    /// Everything known about the items this log has touched, gathered into
    /// one record per item.
    ///
    /// This is the shape a reference site wants: an item, what makes it, what
    /// it goes into, what drops it, what it sells for — with the observed
    /// parts kept apart from the curated ones, so a reader can always tell a
    /// recipe someone typed in from a drop this character actually saw.
    pub fn item_database(&self) -> ItemDatabase {
        let book = norrlog_core::recipe::RecipeBook::embedded();
        let trades = self.trades.report();
        let drops = self.combat.drop_tracker().report();

        let game = drops.game;
        let mut items: std::collections::BTreeMap<String, ItemEntry> =
            std::collections::BTreeMap::new();
        macro_rules! entry {
            ($name:expr) => {
                items
                    .entry($name.to_lowercase())
                    .or_insert_with(|| ItemEntry {
                        item: $name.to_string(),
                        game,
                        ..Default::default()
                    })
            };
        }

        // Curated: every recipe in the book, indexed both ways — what makes
        // this item, and what this item goes into.
        for r in &book.recipes {
            entry!(r.product).made_by.push(r.clone());
            for c in r.components.iter().flatten() {
                let u = entry!(c.item);
                if !u.used_in.iter().any(|p| p.eq_ignore_ascii_case(&r.product)) {
                    u.used_in.push(r.product.clone());
                }
            }
        }
        for t in &book.tools {
            entry!(t).tool = true;
        }

        // Observed: drops, merchant prices, and combines attempted.
        for d in &drops.items {
            entry!(d.item).dropped_by = d.sources.clone();
        }
        for p in &trades.prices {
            let e = entry!(p.item);
            e.merchant_copper = Some(p.unit_copper);
            e.bought = p.bought;
            e.sold_by = p.vendors.clone();
        }
        for c in &trades.crafts {
            let e = entry!(c.item);
            e.combines = c.attempts() as u64;
            e.combine_successes = c.successes as u64;
            if e.skill.is_none() {
                e.skill = c.skill.clone();
            }
        }
        for cu in &trades.components {
            entry!(cu.item).consumed = cu.used;
        }

        let mut items: Vec<ItemEntry> = items.into_values().collect();
        for e in &mut items {
            if e.skill.is_none() {
                e.skill = e.made_by.first().map(|r| r.skill.clone());
            }
            e.used_in.sort();
        }
        items.sort_by_key(|a| a.item.to_lowercase());

        ItemDatabase {
            game: drops.game,
            character: self.player.clone(),
            items,
            kills: drops.kills,
        }
    }

    /// Weekly and daily boss lockout grid.
    pub fn lockout_report(&self, now: i64) -> LockoutReport {
        let mut r = self.lockouts.report(now);
        r.current_build = self.build_label(now);
        r
    }

    /// Completed levels, each labelled with the build that earned it.
    ///
    /// The label is derived here rather than stamped at level-up so it can use
    /// evidence from the whole log, including after the level ended. Taken
    /// from the level's midpoint, which is more representative than either
    /// edge — a level that straddles a respec is reported as whichever build
    /// it mostly was, and the neighbouring levels show the change.
    fn levels_with_build(&self) -> Vec<LevelRecord> {
        self.exp
            .completed_levels()
            .iter()
            .cloned()
            .map(|mut r| {
                let mid = r
                    .ended
                    .map_or(r.started, |e| r.started + (e - r.started) / 2);
                r.build = self.build_label(mid);
                r
            })
            .collect()
    }

    /// Everything that fired on its own, rated per minute of combat.
    ///
    /// The denominator is combat time — the summed length of every fight —
    /// rather than the span of the log, for the same reason the session meter
    /// uses it: an evening is mostly running and buffing, and a proc rate
    /// charged for that describes nothing. Both figures are returned so the UI
    /// can show which one it divided by.
    pub fn proc_report(&self) -> ProcReport {
        let mut combat = 0i64;
        for e in &self.encounters {
            combat += e.duration();
        }
        if let Some(open) = self.tracker.current() {
            combat += open.duration();
        }
        // The character's own classes, so a proc one of them can cast is set
        // aside instead of being counted as something that fired by itself.
        let loadout: Vec<(norrlog_core::class::Class, u32)> = self
            .classes
            .classes_ever_declared()
            .into_iter()
            .map(|c| {
                let level = self
                    .class_levels
                    .level_of(c)
                    .unwrap_or_else(|| self.resolver.level());
                (c, level)
            })
            .collect();
        self.procs.report(&loadout, combat, self.played_seconds)
    }

    /// Full experience report: per-level history plus the best zones and mobs.
    pub fn experience_report(&self, now: i64) -> ExperienceReport {
        let rate = self.exp.current_rate_per_hour(now);
        let cur = self.exp.current_record();
        ExperienceReport {
            current_level: self.exp.current_level(),
            current_percent: self.xp_percent(),
            counted_percent: cur.percent,
            calibrated: self.xp_bar_applies(),
            current_kills: cur.kills,
            current_seconds: cur.seconds,
            rate_per_hour: rate,
            seconds_to_next_level: self.seconds_to_next_level(now),
            average_seconds_per_level: self.exp.average_seconds_per_level(),
            average_kills_per_level: self.exp.average_kills_per_level(),
            levels: self.levels_with_build(),
            // A zone visited only briefly yields a rate built on noise.
            best_zones: self.exp.zones_by_rate(10 * 60),
            best_mobs: self.exp.mobs_by_exp_per_kill(5),
            aa_earned: self.exp.aa_earned(),
            aa_unspent: self.exp.aa_unspent(),
            aa_spent: self.exp.aa_spent_total(),
            aa_unlogged: self.exp.aa_unlogged().0,
            aa_unlogged_cost_max: self.exp.aa_unlogged().1,
            aa_per_hour: self.exp.aa_per_hour(now, AA_RATE_WINDOW),
            aa_window_seconds: AA_RATE_WINDOW,
            aa_lifetime_per_hour: self.exp.aa_lifetime_per_hour(),
            aa_zones: self.exp.zones_by_aa_rate(10 * 60),
            aa_purchases: self.exp.aa_purchases(),
            aa_potions_used: self.exp.aa_potions_used(),
            aa_potion_charges: self.exp.aa_potion_charges(),
            aa_potion_active: self.exp.aa_potion_likely_active(),
            aa_gains_doubled: self.exp.aa_gains_doubled(),
            aa_gains_normal: self.exp.aa_gains_normal(),
            aa_doubled_share: self.exp.aa_doubled_share(),
            aa_effective_multiplier: self.exp.aa_effective_multiplier(),
            aa_doubled_unaccounted: self.exp.aa_doubled_unaccounted(),
        }
    }

    /// Look up a completed encounter by id.
    pub fn encounter(&self, id: u64) -> Option<&Encounter> {
        self.encounters.iter().find(|e| e.id == id)
    }

    pub fn session_start(&self) -> i64 {
        self.session_start
    }

    /// Every fight of the current session as one meter, plus the fight in
    /// progress.
    ///
    /// The same panels the dashboard shows for a single pull, asked of the
    /// whole session — which is the only way to see what a build actually does
    /// over an evening rather than over one lucky burn.
    ///
    /// Rate is per second **of combat**, not of wall clock. An evening is
    /// mostly running, buffing and sitting; dividing an evening's damage by an
    /// evening's seconds produces a number that describes nothing. The count
    /// of fights and the combat time come back alongside so the UI can say
    /// what the denominator was.
    pub fn session_summary(&self, zone_only: bool) -> (EncounterSummary, usize, i64) {
        let (_, summary, fights, combat) = self.session_merged(zone_only);
        (summary, fights, combat)
    }

    /// [`Self::session_summary`] with the merged encounter it was taken from,
    /// for the Encounters tab, which opens the session like one fight.
    pub fn session_merged(&self, zone_only: bool) -> (Encounter, EncounterSummary, usize, i64) {
        let zone = self.tracker.current_zone();
        let in_session = |e: &&Encounter| {
            e.start >= self.session_start && (!zone_only || e.zone.as_deref() == zone)
        };
        let mut merged = Encounter {
            id: 0,
            // Deliberately not merged: a span belongs to the fight it was cast
            // in, and a session-wide roll-up has no timeline to draw it on.
            effects: Vec::new(),
            zone: zone.map(str::to_string),
            start: 0,
            end: 0,
            actors: std::collections::HashMap::new(),
            deaths: Vec::new(),
            loot: Vec::new(),
            coin_copper: 0,
            resists: std::collections::HashMap::new(),
            timeline: Vec::new(),
            // A merged view spans many fights, so a mark from one of them
            // would sit at a moment the merged chart does not have.
            marks: Vec::new(),
            timeline_dropped: 0,
            timeline_retained: false,
            // Same reason as the marks above, and `merge_from` clears these
            // anyway: the buckets are indexed from `start`, and a session's
            // start is the evening's, not any fight's.
            dealt_ticks: std::collections::HashMap::new(),
            taken_ticks: Vec::new(),
            ticks_retained: false,
        };
        let mut fights = 0usize;
        let mut combat = 0i64;
        for e in self.encounters.iter().filter(in_session) {
            merged.merge_from(e);
            fights += 1;
            combat += e.duration();
        }
        if let Some(open) = self.tracker.current().filter(|e| in_session(e)) {
            merged.merge_from(open);
            fights += 1;
            combat += open.duration();
        }

        let combat = combat.max(1);
        let mut summary = self.summarise(&merged, true);
        // Re-base every rate on combat time. `summarise` divided by the span
        // from the first pull to the last, which includes everything that was
        // not a fight.
        let span = merged.duration().max(1) as f64;
        let scale = span / combat as f64;
        summary.duration = combat;
        summary.your_dps *= scale;
        summary.your_hps *= scale;
        for row in &mut summary.meter {
            row.dps *= scale;
            row.hps *= scale;
        }
        for g in &mut summary.outgoing_groups {
            g.dps *= scale;
            for a in &mut g.abilities {
                a.dps *= scale;
            }
        }
        summary.title = match (zone_only, zone) {
            (true, Some(z)) => z.to_string(),
            (true, None) => "this zone".to_string(),
            _ => "This session".to_string(),
        };
        (merged, summary, fights, combat)
    }

    /// Every coin this log has moved, by day, zone and kind.
    pub fn coin(&self) -> &norrlog_core::collect::CoinCollector {
        self.record.coin()
    }

    /// Coin taken from corpses during the current session.
    pub fn session_coin(&self) -> u64 {
        self.encounters
            .iter()
            .filter(|e| e.start >= self.session_start)
            .map(|e| e.coin_copper)
            .sum()
    }

    /// Aggregate every looted item across the log, most recent first.
    /// The whole log's loot. The server always asks for a window, so this
    /// unbounded form exists for the tests.
    #[cfg(test)]
    pub fn loot_tally(&self) -> Vec<LootTally> {
        self.loot_tally_since(None)
    }

    /// Aggregate looted items, most recent first.
    ///
    /// `since` bounds it to one play session; `None` covers the whole log.
    /// Everything known about one item: who dropped it, how often against how
    /// many kills, where, and what it was worth.
    ///
    /// The drop rate's denominator is deaths of that creature inside your own
    /// encounters. That is the honest denominator available — it counts corpses
    /// you were present for, which is what a drop rate from a personal log can
    /// mean. It is not the game's underlying loot table, and a corpse left
    /// unlooted still counts as a kill, so a rate reads low rather than wrong.
    pub fn loot_detail(&self, item: &str) -> Option<LootDetail> {
        use norrlog_core::encounter::LootFate;
        use std::collections::HashMap;
        /// An instance mode and tier, or `None` where no zone was known.
        type Tier = Option<(norrlog_core::zone::Mode, u8)>;

        let wanted = item.to_lowercase();
        let drops: Vec<_> = self
            .all_loot
            .iter()
            .filter(|l| l.item.to_lowercase() == wanted)
            .collect();
        let left: Vec<_> = self
            .all_left
            .iter()
            .filter(|l| l.item.to_lowercase() == wanted)
            .collect();
        // An item never picked up still has a page. It is a normal outcome
        // here — the client has no auto-sell, so most of what drops is left
        // where it fell — and refusing to open it made every such row in the
        // list a dead end.
        if drops.is_empty() && left.is_empty() {
            return None;
        }

        // Deaths per creature in your fights, keyed with the article stripped
        // so "a scaled wolf tracker" from a death line meets the drop
        // tracker's "scaled wolf tracker". Built once, not per source.
        //
        // Counted per tier as well as in all, because a source row is per
        // tier: an Awakened and a Refined goblin are different creatures with
        // different loot, and the rate for each needs its own kills.
        let tier_of = |zone: Option<&String>| {
            zone.map(|z| {
                let z = norrlog_core::zone::Zone::parse(z);
                (z.mode, z.difficulty)
            })
        };
        let mut deaths: HashMap<String, u64> = HashMap::new();
        let mut deaths_in: HashMap<(String, Tier), u64> = HashMap::new();
        for enc in self.encounters.iter().chain(self.tracker.current()) {
            let tier = tier_of(enc.zone.as_ref());
            for d in &enc.deaths {
                if !d.victim.eq_ignore_ascii_case(&self.player) {
                    let key = norrlog_core::drops::canonical_npc(&d.victim).to_lowercase();
                    *deaths_in.entry((key.clone(), tier)).or_default() += 1;
                    *deaths.entry(key).or_default() += 1;
                }
            }
        }

        // Times this item was seen on a corpse and left there, per creature,
        // and where. Keyed with the client's article stripped so it meets the
        // loot rows; the zone is the one the sighting happened in, found the
        // way a pickup's is.
        // Per zone, sightings either way: an item only ever left still
        // dropped somewhere, and a zone count of 0 beside a creature row
        // naming the zone contradicted itself.
        let mut zones: HashMap<String, u64> = HashMap::new();
        let mut left_behind: HashMap<(String, Tier), (String, u64, Vec<String>)> = HashMap::new();
        for l in &left {
            if let Some(src) = &l.source {
                let zone = self.zone_label_at(l.timestamp);
                let e = left_behind
                    .entry((
                        norrlog_core::drops::canonical_npc(src).to_lowercase(),
                        tier_of(zone.as_ref()),
                    ))
                    .or_insert_with(|| (src.clone(), 0, Vec::new()));
                e.1 += 1;
                if let Some(z) = zone {
                    *zones.entry(z.clone()).or_default() += 1;
                    if !e.2.contains(&z) {
                        e.2.push(z);
                    }
                }
            }
        }

        let mut by_mob: HashMap<(String, Tier), LootSource> = HashMap::new();
        let mut stacks: HashMap<u64, u64> = HashMap::new();
        let (mut kept, mut sold, mut stored, mut transmuted) = (0u64, 0u64, 0u64, 0u64);
        let (mut sold_total, mut sales, mut best_sale) = (0u64, 0u64, 0u64);

        for l in &drops {
            *stacks.entry(l.quantity.max(1)).or_default() += 1;
            match l.fate {
                LootFate::Kept => kept += l.quantity,
                LootFate::Sold => sold += l.quantity,
                LootFate::Stored => stored += l.quantity,
                LootFate::Transmuted => transmuted += l.quantity,
            }
            if let Some(c) = l.sold_for_copper {
                sold_total += c;
                sales += 1;
                best_sale = best_sale.max(c);
            }
            // The zone you were in, whether or not a fight was open: the
            // last fight's corpse is looted before that fight closes.
            let zone = self.zone_label_at(l.timestamp);
            if let Some(z) = &zone {
                *zones.entry(z.clone()).or_default() += 1;
            }
            if let Some(src) = &l.source {
                // Keyed the way `left_behind` and `kills` are, article
                // stripped, or a creature both looted and left on would meet
                // itself as two rows.
                let tier = tier_of(zone.as_ref());
                let e = by_mob
                    .entry((norrlog_core::drops::canonical_npc(src).to_lowercase(), tier))
                    .or_insert_with(|| LootSource {
                        mob: src.clone(),
                        drops: 0,
                        left: 0,
                        quantity: 0,
                        kills: 0,
                        rate: None,
                        zones: Vec::new(),
                        last: 0,
                        mode: String::new(),
                        difficulty: 0,
                    });
                e.drops += 1;
                e.quantity += l.quantity;
                e.last = e.last.max(l.timestamp);
                if let Some(z) = zone {
                    if !e.zones.contains(&z) {
                        e.zones.push(z);
                    }
                }
            }
        }

        // A creature you saw drop this and never looted from has no entry in
        // the loot log at all, so it would be missing from a table headed
        // "Dropped by" — which is the very omission this is here to fix.
        for (key, (npc, left, seen_in)) in &left_behind {
            if !by_mob.contains_key(key) {
                by_mob.insert(
                    key.clone(),
                    LootSource {
                        mob: npc.clone(),
                        drops: 0,
                        left: *left,
                        quantity: 0,
                        kills: 0,
                        rate: None,
                        // Where this item was seen on this creature: with no
                        // loot behind the row, every one of them is a sighting
                        // left on the corpse.
                        zones: seen_in.clone(),
                        last: 0,
                        mode: String::new(),
                        difficulty: 0,
                    },
                );
            }
        }

        let mut sources: Vec<LootSource> = by_mob
            .into_iter()
            .map(|((key, tier), mut s)| {
                // The larger of two counts that see different kills. Deaths
                // in your fights include a groupmate's kill you never hit,
                // whose corpse you could still loot; the drop tracker counts
                // only kills you took part in, but also one made outside any
                // open encounter, which the fights never see (the eqparser
                // fork's case, fc4e21b). On the Legends reference log the
                // first runs larger (108 against 75 for one skeleton), so
                // taking the tracker's alone would shrink the denominator and
                // inflate the figure. The larger keeps it a floor.
                //
                // Per tier where the tier is known, from the bestiary, which
                // counts kills by zone variant as the tracker does by name.
                // Where it is not (a drop outside any fight with a zone), the
                // row is about the creature at large and takes the pooled
                // counts, as every row did before tiers were split.
                s.kills = match tier {
                    Some((mode, difficulty)) => deaths_in
                        .get(&(key.clone(), tier))
                        .copied()
                        .unwrap_or(0)
                        .max(self.combat.bestiary().kills_in_tier(&key, mode, difficulty)),
                    None => deaths
                        .get(key.as_str())
                        .copied()
                        .unwrap_or(0)
                        .max(self.combat.drop_tracker().kills_of(&key)),
                };
                if let Some((mode, difficulty)) = tier {
                    s.mode = mode.as_str().to_string();
                    s.difficulty = difficulty;
                }
                // The times you walked away from it are in the drop tracker,
                // not in the loot log — the loot log only ever records what
                // you actually took.
                s.left = left_behind
                    .get(&(key.clone(), tier))
                    .map(|(_, n, _)| *n)
                    .unwrap_or(0);
                s.rate = (s.kills > 0).then(|| (s.drops + s.left) as f64 / s.kills as f64);
                s.zones.sort();
                s
            })
            .collect();
        sources.sort_by(|a, b| {
            (b.drops + b.left)
                .cmp(&(a.drops + a.left))
                .then_with(|| a.mob.cmp(&b.mob))
        });

        let mut zones: Vec<(String, u64)> = zones.into_iter().collect();
        zones.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut stacks: Vec<(u64, u64)> = stacks.into_iter().collect();
        stacks.sort_by_key(|s| s.0);

        Some(LootDetail {
            // Whichever list has it. An item only ever left behind has no
            // loot row to take the spelling from.
            item: drops
                .first()
                .map(|l| l.item.clone())
                .unwrap_or_else(|| left[0].item.clone()),
            total: drops.iter().map(|l| l.quantity).sum(),
            drops: drops.len() as u64,
            left: left.len() as u64,
            // Both lists bound the span. An item picked up once and walked
            // past ten times was seen over the whole of that stretch, and
            // dating it only by the pickup would say it was seen once.
            first_seen: drops
                .iter()
                .map(|l| l.timestamp)
                .chain(left.iter().map(|l| l.timestamp))
                .min()
                .unwrap_or(0),
            last_seen: drops
                .iter()
                .map(|l| l.timestamp)
                .chain(left.iter().map(|l| l.timestamp))
                .max()
                .unwrap_or(0),
            sources,
            zones,
            kept,
            sold,
            stored,
            transmuted,
            sold_total_copper: sold_total,
            sales,
            best_sale_copper: best_sale,
            buy_price_copper: self
                .trades
                .report()
                .prices
                .iter()
                .find(|p| p.item.eq_ignore_ascii_case(item))
                .map(|p| p.unit_copper),
            stacks,
        })
    }

    pub fn loot_tally_since(&self, since: Option<i64>) -> Vec<LootTally> {
        use std::collections::HashMap;
        let mut map: HashMap<String, LootTally> = HashMap::new();
        {
            for l in self
                .all_loot
                .iter()
                .filter(|l| since.is_none_or(|s| l.timestamp >= s))
            {
                let t = map.entry(l.item.clone()).or_insert_with(|| LootTally {
                    item: l.item.clone(),
                    count: 0,
                    left: 0,
                    sources: Vec::new(),
                    last_seen: 0,
                    sold_total_copper: 0,
                    kept: 0,
                    sold: 0,
                    stored: 0,
                    transmuted: 0,
                    stored_in: Vec::new(),
                    transmuted_into: Vec::new(),
                });
                t.count += l.quantity;
                t.last_seen = t.last_seen.max(l.timestamp);
                t.sold_total_copper += l.sold_for_copper.unwrap_or(0);
                use norrlog_core::encounter::LootFate;
                match l.fate {
                    LootFate::Kept => t.kept += l.quantity,
                    LootFate::Sold => t.sold += l.quantity,
                    LootFate::Stored => t.stored += l.quantity,
                    LootFate::Transmuted => t.transmuted += l.quantity,
                }
                if let Some(d) = &l.destination {
                    let bucket = match l.fate {
                        LootFate::Transmuted => &mut t.transmuted_into,
                        _ => &mut t.stored_in,
                    };
                    if !bucket.contains(d) {
                        bucket.push(d.clone());
                    }
                }
                if let Some(src) = &l.source {
                    if !t.sources.contains(src) {
                        t.sources.push(src.clone());
                    }
                }
            }
        }
        // Items left on a corpse, folded in on the same key. An item never
        // picked up gets a row of its own: it is something the log saw drop,
        // and leaving it out is what made this list describe the player's
        // taste rather than the creatures' loot.
        for l in self
            .all_left
            .iter()
            .filter(|l| since.is_none_or(|s| l.timestamp >= s))
        {
            let t = map.entry(l.item.clone()).or_insert_with(|| LootTally {
                item: l.item.clone(),
                count: 0,
                left: 0,
                sources: Vec::new(),
                last_seen: 0,
                sold_total_copper: 0,
                kept: 0,
                sold: 0,
                stored: 0,
                transmuted: 0,
                stored_in: Vec::new(),
                transmuted_into: Vec::new(),
            });
            t.left += 1;
            t.last_seen = t.last_seen.max(l.timestamp);
            if let Some(src) = &l.source {
                if !t.sources.contains(src) {
                    t.sources.push(src.clone());
                }
            }
        }

        let mut v: Vec<LootTally> = map.into_values().collect();
        // Newest first; a chest's items all land in the same second, so the
        // name breaks the tie, or the order is the HashMap's and changes on
        // every start.
        v.sort_by(|a, b| {
            b.last_seen
                .cmp(&a.last_seen)
                .then_with(|| a.item.cmp(&b.item))
        });
        v
    }

    /// Build the meter rows for an encounter.
    ///
    /// Includes every actor that did *anything* — dealt damage, healed, or took
    /// damage — rather than only damage dealers, so the same row set can back a
    /// damage meter, a healing meter, and a damage-taken meter. Each panel
    /// filters and sorts client-side; shares are precomputed per metric so bar
    /// widths are correct in all three.
    fn meter_for(&self, enc: &Encounter) -> Vec<MeterRow> {
        let total_dmg = enc.total_damage().max(1) as f64;
        let total_heal: u64 = enc.actors.values().map(|s| s.healing_done).sum();
        let total_taken: u64 = enc.actors.values().map(|s| s.damage_taken).sum();
        let total_heal_f = total_heal.max(1) as f64;
        let total_taken_f = total_taken.max(1) as f64;
        let dur = enc.duration() as f64;

        enc.active_actors()
            .into_iter()
            .map(|(key, s)| {
                // What this name is: the user's mark, else the log's evidence,
                // else what the tracker already knows of pets.
                let marked = key != "you" && self.actor_marks.contains_key(key);
                let (role, mark_owner) = if key == "you" {
                    (Some(Role::Player), None)
                } else {
                    self.actor_role(&s.name)
                };
                let role = role.or((s.summoned || s.is_yours()).then_some(Role::Pet));
                let ally = matches!(role, Some(Role::Mercenary | Role::Player))
                    || (marked && role == Some(Role::Pet));
                MeterRow {
                    name: s.name.clone(),
                    key: key.to_string(),
                    damage: s.damage_done,
                    dps: enc.dps(key),
                    share: s.damage_done as f64 / total_dmg,
                    healing: s.healing_done,
                    hps: s.healing_done as f64 / dur,
                    heal_share: s.healing_done as f64 / total_heal_f,
                    damage_taken: s.damage_taken,
                    taken_share: s.damage_taken as f64 / total_taken_f,
                    healing_received: s.healing_received,
                    crit_rate: s.crit_rate(),
                    swings_by_flag: {
                        // Crit flags are already reported on their own, and a
                        // "Critical" here would sit beside Flurry as though they
                        // answered the same question.
                        let mut v: Vec<(String, u64)> = s
                            .swings_by_flag
                            .iter()
                            .filter(|(f, _)| {
                                !["Critical", "Crippling Blow", "Deadly Strike", "Slay Undead"]
                                    .iter()
                                    .chain(norrlog_core::event::FINISHERS)
                                    .any(|k| f.eq_ignore_ascii_case(k))
                            })
                            .map(|(f, n)| (f.clone(), *n))
                            .collect();
                        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                        v
                    },
                    // Two ledgers of the same shape: what happened to the swings
                    // this actor threw, and to the swings thrown at it. A plain
                    // miss is kept apart from a parry on purpose — one is failing
                    // to connect, the other is the target succeeding, and a
                    // defence that eats a third of your swings is a different
                    // problem from poor accuracy.
                    offence_outcomes: {
                        let stopped: u64 = s.swings_stopped_by.values().sum();
                        let mut v = vec![
                            ("landed".to_string(), s.hits),
                            ("missed".to_string(), s.misses.saturating_sub(stopped)),
                        ];
                        // By name after the first two: a map's order differs
                        // from run to run.
                        let mut by: Vec<(String, u64)> = s
                            .swings_stopped_by
                            .iter()
                            .map(|(k, n)| (k.clone(), *n))
                            .collect();
                        by.sort();
                        v.extend(by);
                        v.retain(|(_, n)| *n > 0);
                        v
                    },
                    defence_outcomes: {
                        let avoided: u64 = s.avoided_by.values().sum();
                        let mut v = vec![
                            ("landed".to_string(), s.damage_taken_hits()),
                            (
                                "missed".to_string(),
                                s.attacks_missed.saturating_sub(avoided),
                            ),
                        ];
                        // By name after the first two: a map's order differs
                        // from run to run.
                        let mut by: Vec<(String, u64)> =
                            s.avoided_by.iter().map(|(k, n)| (k.clone(), *n)).collect();
                        by.sort();
                        v.extend(by);
                        v.retain(|(_, n)| *n > 0);
                        v
                    },
                    melee_swings: s.hits_by_kind.get("melee").copied().unwrap_or(0) + s.misses,
                    crit_by_kind: s
                        .crit_breakdown()
                        .into_iter()
                        .map(|(k, h, c, r)| (k.to_string(), h, c, r))
                        .collect(),
                    crit_by_flag: s.crit_causes(),
                    finishers: s.finishers(),
                    heals: s.heals,
                    heal_crits: s.heal_crits,
                    heal_crit_rate: s.heal_crit_rate(),
                    over_healing: s.over_healing,
                    healing_attempted: s.healing_attempted,
                    over_heal_measured: s.heals_measured_for_overheal,
                    accuracy: s.accuracy(),
                    is_you: key == "you",
                    is_enemy: s.damaged_by_you && !s.charmed_by_you && !s.summoned && !ally,
                    is_pet: s.is_yours(),
                    name_shared: s.name_shared,
                    last_action: s.last_action,
                    stunned_seconds: s.stunned_seconds,
                    stuns: s.stuns,
                    stuns_avoided: s.stuns_avoided,
                    pet_kind: match (role, s.summoned, s.charm_seen, s.is_yours()) {
                        (Some(Role::Mercenary), ..) => Some("mercenary"),
                        (Some(Role::Player), ..) if marked => None,
                        (_, true, _, _) => Some("summoned"),
                        (_, false, true, _) => Some("charmed"),
                        // Ours, but the log never said how. Saying "charmed" here
                        // would invent a spell that was never cast.
                        (_, false, false, true) => Some("pet"),
                        // Marked a pet, by someone who knows; summoned is the
                        // only kind that has an owner other than you.
                        (Some(Role::Pet), ..) if marked => Some("summoned"),
                        _ => None,
                    }
                    .map(str::to_string),
                    pet_owner: match role {
                        Some(Role::Player) if marked => None,
                        _ => mark_owner.clone().or_else(|| s.owner.clone()),
                    },
                    role: role.map(|r| r.as_str().to_string()),
                    role_marked: marked,
                    class: self.class_of(key, &s.name),
                    merc_type: (role == Some(Role::Mercenary))
                        .then(|| self.actor_marks.get(&s.name.to_lowercase()))
                        .flatten()
                        .and_then(|m| m.merc_type.clone()),
                    // What this pet contributed to your total, which for a charmed
                    // mob is only the part it dealt while held and for anything
                    // else of yours is all of it. Reading `damage_while_charmed`
                    // directly reported zero for a summoned pet. Gated on the row
                    // being a pet at all, since the figure is meaningless — and
                    // equal to the whole of its output — for an enemy.
                    pet_damage: if s.is_yours() { s.credited_damage() } else { 0 },
                }
            })
            .collect()
    }

    pub fn summarise(&self, enc: &Encounter, with_meter: bool) -> EncounterSummary {
        let you = enc.actors.get("you");
        EncounterSummary {
            id: enc.id,
            title: enc.title(),
            opponents: enc.opponents(),
            zone: enc.zone.clone(),
            start: enc.start,
            end: enc.end,
            duration: enc.duration(),
            total_damage: enc.total_damage(),
            damage_to_enemies: enc.damage_to_enemies(),
            your_damage: you.map(|s| s.damage_done).unwrap_or(0),
            your_dps: enc.dps("you"),
            your_hps: enc.hps("you"),
            your_healing: you.map(|s| s.healing_done).unwrap_or(0),
            your_damage_taken: enc.your_damage_taken(),
            your_deaths: you.map(|s| s.deaths).unwrap_or(0),
            charm_uptime: enc.charm_uptime(),
            charm_breaks: enc.charm_breaks(),
            kills: enc
                .deaths
                .iter()
                .filter(|d| d.killer.as_deref() == Some(self.player.as_str()))
                .count(),
            loot_count: enc.loot.len(),
            coin_copper: enc.coin_copper,
            // From the fight's own midpoint: a fight that straddles a respec is
            // labelled whichever build it mostly was, matching how levels do it.
            build: self.build_label(enc.start + (enc.end - enc.start) / 2),
            difficulty: enc
                .zone
                .as_deref()
                .map(norrlog_core::lockout::difficulty_of)
                .unwrap_or(0),
            meter: if with_meter {
                self.meter_for(enc)
            } else {
                Vec::new()
            },
            // These travel with the meter: they are detail-view data, and
            // computing them for every row of a thousand-fight list would cost
            // more than the list itself.
            outgoing_groups: if with_meter {
                Self::group_outgoing(enc)
            } else {
                Vec::new()
            },
            resists: if with_meter {
                enc.resist_tallies()
            } else {
                Vec::new()
            },
            mobs: if with_meter {
                enc.per_mob()
            } else {
                Vec::new()
            },
            tick_series: if with_meter {
                Self::tick_series(enc)
            } else {
                TickSeries::default()
            },
        }
    }

    /// Fold the fight's per-actor buckets into the four sides the chart draws.
    ///
    /// The side each actor is on is decided here, from the same three flags
    /// [`Self::meter_for`] reads, and not when the hit landed. That is the
    /// whole reason `dealt_ticks` is kept per actor: `damaged_by_you` — which
    /// is what makes a creature an enemy — is set *by* hits, so a mob's side
    /// is not yet known at the moment of its first swing, and a chart that
    /// decided as it went would put the first ten seconds of a mob's damage
    /// on the ally line and the rest on the enemy one.
    ///
    /// A charmed pet's damage counts as yours for the whole fight here, where
    /// the meter counts only what it dealt while held. The difference is
    /// deliberate and small: the meter is apportioning credit, and this is
    /// drawing what was happening. A charm that breaks mid-pull is a spike on
    /// the incoming line at the same moment, which is the more useful way to
    /// see it than a silent gap in the pet line.
    fn tick_series(enc: &Encounter) -> TickSeries {
        let seconds = enc
            .dealt_ticks
            .values()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .max(enc.taken_ticks.len())
            // The fight's own length, so a pull that ends in ten seconds of
            // nobody hitting anything draws those ten seconds rather than
            // stopping at the last swing and looking shorter than it was.
            .max(if enc.ticks_retained {
                enc.duration() as usize
            } else {
                0
            })
            .min(norrlog_core::encounter::TICKS_MAX_SECONDS);
        if !enc.ticks_retained || seconds == 0 {
            return TickSeries::default();
        }
        let mut out = TickSeries {
            retained: true,
            you: vec![0; seconds],
            pets: vec![0; seconds],
            allies: vec![0; seconds],
            incoming: vec![0; seconds],
        };
        let add = |into: &mut Vec<u32>, from: &[u32]| {
            for (i, v) in from.iter().enumerate().take(into.len()) {
                into[i] = into[i].saturating_add(*v);
            }
        };
        for (key, run) in &enc.dealt_ticks {
            let Some(st) = enc.actors.get(key) else {
                continue;
            };
            let lane = if key == "you" {
                &mut out.you
            } else if st.is_yours() || st.summoned {
                &mut out.pets
            } else if st.damaged_by_you {
                // An enemy. Its output is on the incoming line only insofar
                // as it landed on you, which `taken_ticks` already holds --
                // what it did to everybody else is not this chart's subject.
                continue;
            } else {
                &mut out.allies
            };
            add(lane, run);
        }
        add(&mut out.incoming, &enc.taken_ticks);
        out
    }

    /// Split your output into Spell / Melee / Other, biggest group first and
    /// biggest ability first within each.
    ///
    /// Thirty ability rows in one flat list does not answer "where is my damage
    /// coming from"; three groups do, and the detail is still there inside them.
    fn group_outgoing(enc: &Encounter) -> Vec<AbilityGroup> {
        let Some(you) = enc.actors.get("you") else {
            return Vec::new();
        };
        // The fight's own length, which is what `enc.dps("you")` divides by.
        // Sharing the denominator is the whole point: the groups then sum to
        // the DPS already on the card, and a reader can subtract.
        let seconds = enc.duration() as f64;
        let mut groups: std::collections::HashMap<&'static str, Vec<GroupedAbility>> =
            std::collections::HashMap::new();
        for (name, a) in &you.by_ability {
            if a.total == 0 {
                continue;
            }
            groups
                .entry(norrlog_core::encounter::ability_group(
                    &a.kind,
                    a.self_inflicted,
                ))
                .or_default()
                .push(GroupedAbility {
                    name: name.clone(),
                    damage: a.total,
                    hits: a.hits,
                    crits: a.crits,
                    max: a.max,
                    average: a.average(),
                    casts: a.casts,
                    share: 0.0,
                    dps: a.total as f64 / seconds,
                });
        }
        let total: u64 = you.by_ability.values().map(|a| a.total).sum();
        let mut out: Vec<AbilityGroup> = groups
            .into_iter()
            .map(|(group, mut abilities)| {
                abilities.sort_by(|a, b| b.damage.cmp(&a.damage).then_with(|| a.name.cmp(&b.name)));
                let damage: u64 = abilities.iter().map(|a| a.damage).sum();
                for a in abilities.iter_mut() {
                    a.share = if damage == 0 {
                        0.0
                    } else {
                        a.damage as f64 / damage as f64
                    };
                }
                AbilityGroup {
                    group: group.to_string(),
                    damage,
                    share: if total == 0 {
                        0.0
                    } else {
                        damage as f64 / total as f64
                    },
                    dps: damage as f64 / seconds,
                    abilities,
                }
            })
            .collect();
        out.sort_by_key(|g| std::cmp::Reverse(g.damage));
        out
    }

    /// Produce the current snapshot.
    ///
    /// `recent_limit` bounds the encounter list; the historical browser pages
    /// through the full set via the REST API instead.
    pub fn snapshot(&self, recent_limit: usize) -> Snapshot {
        let now = self.now();

        let stated = self.classes.stated_class(now);
        let classes = self
            .classes
            .current_trio(now, 24 * 3600)
            .into_iter()
            .map(|c: ClassScore| ClassInfo {
                stated: stated == Some(c.class),
                name: c.class.name().to_string(),
                abbrev: c.class.abbrev().to_string(),
                score: c.score,
                share: c.share,
                reasons: c.top_reasons,
            })
            .collect();

        let to_info = |b: norrlog_core::ActiveBuff| BuffInfo {
            spell_id: b.spell_id,
            remaining: b.remaining(now),
            total: b.expires.map(|e| e - b.started),
            overrun: b.overrun(now),
            confidence: b.confidence,
            permanent: b.permanent,
            is_aura: b.is_aura(),
            category: serde_json::to_value(b.category)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "other".to_string()),
            mark: b.mark.map(|m| match m {
                BuffMark::Aura => "aura".to_string(),
                BuffMark::Permanent => "permanent".to_string(),
            }),
            refreshes: b.refreshes,
            beneficial: b.beneficial,
            name: b.name,
        };
        let buffs: Vec<BuffInfo> = self
            .resolver
            .active_buffs(now)
            .into_iter()
            .map(to_info)
            .collect();
        let auras: Vec<BuffInfo> = self
            .resolver
            .active_auras(now)
            .into_iter()
            .map(to_info)
            .collect();
        let debuffs = self
            .resolver
            .active_debuffs(now)
            .into_iter()
            .map(to_info)
            .collect();
        let class_panel = self.class_panel(now, &buffs, &auras);

        // Include the fight in progress. Counting only completed encounters
        // leaves every headline figure frozen for the whole of a long boss
        // fight — exactly when they are being watched.
        let in_progress = self.tracker.current();
        let mut totals = Totals {
            encounters: self.encounters.len() + usize::from(in_progress.is_some()),
            ..Default::default()
        };
        totals.sessions = self.sessions();
        totals.played_seconds = self.played_seconds();
        totals.coin_copper = self.coin_from_corpses;
        totals.coin_from_sales_copper = self.coin_from_sales;
        totals.coin_total_copper = self.coin_from_corpses + self.coin_from_sales;
        for e in self.encounters.iter().chain(in_progress) {
            totals.total_damage += e.total_damage();
            totals.damage_to_enemies += e.damage_to_enemies();

            totals.items_looted += e.loot.len();
            totals.kills += e
                .deaths
                .iter()
                .filter(|d| d.killer.as_deref() == Some(self.player.as_str()))
                .count();
            if let Some(you) = e.actors.get("you") {
                totals.your_damage += you.damage_done;
                totals.your_healing += you.healing_done;
                totals.your_damage_taken += you.damage_taken;
                totals.deaths += you.deaths;
            }
        }

        // The newest encounter carries its meter so the overlay's idle mode can
        // keep the last fight on screen between pulls; the rest stay light,
        // since a full meter per row would bloat every push.
        let recent = self
            .encounters
            .iter()
            .rev()
            .take(recent_limit)
            .enumerate()
            .map(|(i, e)| self.summarise(e, i == 0))
            .collect();

        Snapshot {
            player: self.player.clone(),
            level: {
                let r = self.class_level_report();
                r.effective.unwrap_or_else(|| self.resolver.level())
            },
            level_cap: self.class_levels.cap(),
            levelling: self.class_level_report().levelling,
            zone: self.tracker.current_zone().map(str::to_string),
            zone_place: self
                .tracker
                .current_zone()
                .map(|z| norrlog_core::zone::Zone::parse(z).name),
            classes,
            current: self.tracker.current().map(|e| self.summarise(e, true)),
            recent,
            session_motes: {
                // Cheapest tier first, which is the order they are earned in
                // and the order the desktop panel uses.
                let mut v: Vec<(String, u64)> = self
                    .session_motes
                    .iter()
                    .map(|(k, n)| (k.clone(), *n))
                    .collect();
                v.sort_by(|a, b| mote_tier(&a.0).cmp(&mote_tier(&b.0)).then(a.0.cmp(&b.0)));
                v
            },
            session_motes_total: self.session_motes.values().sum(),
            session_seconds: (self.last_timestamp - self.session_start).max(0),
            buffs,
            auras,
            debuffs,
            on_others: self.on_others.report(now),
            combat_text: self.combat_text.recent(),
            combat_seq: self.combat_text.seq(),
            exp: ExpSummary {
                percent: self.xp_percent(),
                counted_percent: self.exp.current_percent(),
                calibrated: self.xp_bar_applies(),
                kills: self.exp.current_record().kills,
                kills_to_next_level: self.kills_to_next_level(),
                rate_per_hour: self.exp.current_rate_per_hour(now),
                seconds_to_next_level: self.seconds_to_next_level(now),
                aa_earned: self.exp.aa_earned(),
                aa_spent: self.exp.aa_spent_total(),
                aa_unspent: self.exp.aa_unspent(),
                aa_per_hour: self.exp.aa_per_hour(now, AA_RATE_WINDOW),
                aa_potion_charges: self.exp.aa_potion_charges(),
                aa_potion_active: self.exp.aa_potion_likely_active(),
            },
            totals,
            log_time: self.last_timestamp,
            live: self.live,
            log_missing: self.log_missing,
            alerts: self
                .alerts
                .since(self.alerts.seq().saturating_sub(SNAPSHOT_ALERTS)),
            alert_seq: self.alerts.seq(),
            class_panel,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norrlog_core::bestiary::CreatureKind;

    fn engine() -> Engine {
        Engine::new("Tharn".to_string(), SpellDb::empty())
    }

    fn feed(e: &mut Engine, lines: &[&str]) {
        for l in lines {
            e.push_line(l);
        }
    }

    /// An engine whose spell file says Spirit of the Puma grants Puma Maw,
    /// which is the whole basis on which a proc is told from a cast.
    fn proc_engine() -> Engine {
        use norrlog_core::class::{CLASS_CANNOT_CAST, CLASS_COUNT};
        use norrlog_core::spell::Spell;
        let mut proc = Spell {
            id: 6908,
            name: "Puma Maw".into(),
            cast_time_ms: 0,
            recovery_ms: 0,
            recast_ms: 0,
            duration_formula: 0,
            duration_cap: 0,
            mana: 0,
            landed_on_you: None,
            landed_on_other: None,
            fades: None,
            class_levels: [CLASS_CANNOT_CAST; CLASS_COUNT],
            good_effect: 0,
            category_id: 3,
            timer: 0,
            is_charm: false,
            restricted_to: None,
            linked: Vec::new(),
            procs: Vec::new(),
        };
        let mut buff = proc.clone();
        buff.id = 6906;
        buff.name = "Spirit of the Puma".into();
        buff.procs = vec![norrlog_core::spell::ProcGrant {
            spell: 6908,
            on_melee: true,
        }];
        proc.procs = Vec::new();
        let mut m = std::collections::HashMap::new();
        m.insert(buff.id, buff);
        m.insert(proc.id, proc);
        Engine::new("Tharn".to_string(), SpellDb::from_spells(m))
    }

    /// Dump one fight from a real log as JSON, so the chart can be looked at
    /// against data nobody invented.
    ///
    /// The fixtures above prove the axis and the sides; only a real fight
    /// shows whether the thing is *readable* — and the two cases look nothing
    /// alike, which is why `NORRLOG_PICK` exists. Solo, "you + pet + group" is
    /// you, and the first version drew that line exactly underneath your own
    /// where it could not be seen. Grouped, four lines have to stay apart.
    ///
    ///     NORRLOG_SLICE=/path/to/slice.log cargo test -p norrlogd \
    ///         dump_a_real_fight -- --ignored --nocapture
    ///
    /// `NORRLOG_PICK=group` picks the fight with the most damage from somebody
    /// else instead of the one where you did the most.
    #[test]
    #[ignore]
    fn dump_a_real_fight() {
        let path = std::env::var("NORRLOG_SLICE")
            .expect("NORRLOG_SLICE=/path/to/slice.log — a slice of a real log to read");
        let text = std::fs::read_to_string(&path).expect("the slice");
        let mut e = engine();
        for l in text.lines() {
            e.push_line(l);
        }
        let best = e
            .encounters()
            .iter()
            .chain(e.tracker.current())
            .max_by_key(|x| {
                if std::env::var("NORRLOG_PICK").as_deref() == Ok("group") {
                    x.actors
                        .iter()
                        .filter(|(k, st)| {
                            k.as_str() != "you"
                                && !st.is_yours()
                                && !st.summoned
                                && !st.damaged_by_you
                        })
                        .map(|(_, st)| st.damage_done)
                        .sum::<u64>()
                } else {
                    x.actors.get("you").map(|s| s.damage_done).unwrap_or(0)
                }
            })
            .expect("a fight");
        let s = e.summarise(best, true);
        println!(
            "@@{}@@",
            serde_json::json!({
                "summary": s,
                "marks": best.marks,
                "start": best.start,
                "end": best.end,
            })
        );
    }

    /// The DPS-over-time series: one number per second, on the fight's axis,
    /// with each side on its own line.
    ///
    /// The two properties worth pinning are the axis and the sides. A curve
    /// whose index does not mean "seconds since the fight started" cannot be
    /// read against the timeline under it, and a second nobody acted in has
    /// to be a zero rather than a missing entry -- otherwise a lull is drawn
    /// as a straight line between the peaks either side of it, which is the
    /// opposite of what happened.
    #[test]
    fn the_tick_series_puts_each_side_on_the_fights_own_seconds() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 300 points of damage.",
                // Second 1 is deliberately empty: nothing at 14:00:01.
                "[Tue Jul 28 14:00:02 2026] A giant hits YOU for 90 points of damage.",
                "[Tue Jul 28 14:00:03 2026] Grix slashes a giant for 40 points of damage.",
                "[Tue Jul 28 14:00:04 2026] You slash a giant for 100 points of damage.",
            ],
        );
        let enc = e.tracker.current().expect("a fight");
        let t = e.summarise(enc, true).tick_series;
        assert!(t.retained);

        // Five seconds, 0 through 4, and every line is that long.
        assert_eq!(t.you.len(), 5, "the axis is the fight, not the last swing");
        assert_eq!(t.you.len(), t.incoming.len());
        assert_eq!(t.you.len(), t.allies.len());
        assert_eq!(t.you.len(), t.pets.len());

        assert_eq!(
            t.you,
            vec![300, 0, 0, 0, 100],
            "your damage is not on the fight's seconds"
        );
        // The empty second is a zero, not a hole.
        assert_eq!(t.you[1], 0);
        assert_eq!(
            t.incoming,
            vec![0, 0, 90, 0, 0],
            "what landed on you is misplaced"
        );
        assert_eq!(
            t.allies,
            vec![0, 0, 0, 40, 0],
            "another player is not on the ally line"
        );
        // The giant is an enemy -- you hit it -- so its output is on the
        // incoming line only for the part that reached you, and nowhere else.
        assert_eq!(t.pets.iter().sum::<u32>(), 0, "no pets in this fight");
        assert_eq!(
            t.allies.iter().sum::<u32>(),
            40,
            "the giant's damage leaked onto the ally line"
        );

        // And the axis agrees with the totals the card shows.
        let s = e.summarise(enc, true);
        assert_eq!(t.you.iter().map(|v| *v as u64).sum::<u64>(), s.your_damage);
    }

    /// A session roll-up draws no curve, and says so rather than drawing a
    /// flat one.
    ///
    /// `merge_from` spans the gaps between pulls, so an evening's best burn
    /// and an hour of standing in the bank share one axis. The buckets are
    /// indexed from `start`, which the merge moves.
    #[test]
    fn a_merged_view_keeps_no_tick_series() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 300 points of damage.",
                "[Tue Jul 28 14:00:04 2026] You slash a giant for 100 points of damage.",
            ],
        );
        let (s, _fights, _combat) = e.session_summary(false);
        assert!(
            !s.tick_series.retained,
            "a session drew a curve across its own gaps"
        );
        assert!(s.tick_series.you.is_empty());
    }

    /// The outgoing breakdown's DPS, at both levels, against the one figure
    /// it has to agree with.
    ///
    /// The property is not "the arithmetic is right" -- it is that the parts
    /// reconcile with the whole. `your_dps` is already on the card, and a
    /// breakdown whose groups sum to something else is worse than no
    /// breakdown: it makes the reader distrust both numbers and gives them
    /// no way to tell which one is lying. It holds because both sides divide
    /// by `enc.duration()`, and this is what stops somebody "improving" the
    /// denominator to time-on-target for one of them.
    #[test]
    fn the_outgoing_groups_dps_adds_up_to_your_dps() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                // Ten seconds, so the division is a number that can be read.
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 300 points of damage.",
                "[Tue Jul 28 14:00:05 2026] You kick a giant for 200 points of damage.",
                "[Tue Jul 28 14:00:05 2026] You hit a giant for 500 points of prismatic damage by Inferno Shock.",
                "[Tue Jul 28 14:00:10 2026] You slash a giant for 300 points of damage.",
            ],
        );
        // The live fight: nothing has ended it, and a breakdown is read
        // mid-pull as often as after one.
        let enc = e.tracker.current().expect("a fight");
        let s = e.summarise(enc, true);
        assert_eq!(s.duration, 10, "the fixture's length is the denominator");
        assert_eq!(s.your_damage, 1300);

        let melee = s
            .outgoing_groups
            .iter()
            .find(|g| g.group == "Melee")
            .expect("melee");
        let spell = s
            .outgoing_groups
            .iter()
            .find(|g| g.group == "Spell")
            .expect("spell");
        assert_eq!(melee.damage, 800);
        assert_eq!(spell.damage, 500);
        assert!(
            (melee.dps - 80.0).abs() < 1e-9,
            "melee dps was {}",
            melee.dps
        );
        assert!(
            (spell.dps - 50.0).abs() < 1e-9,
            "spell dps was {}",
            spell.dps
        );

        // The whole point: the groups reconcile with the headline.
        let summed: f64 = s.outgoing_groups.iter().map(|g| g.dps).sum();
        assert!(
            (summed - s.your_dps).abs() < 1e-9,
            "the groups sum to {summed} and the card says {}",
            s.your_dps
        );

        // And each group's abilities reconcile with their group -- which is
        // what makes "per melee type" a breakdown rather than a second,
        // differently-scaled list. Slash was swung twice and kick once, so
        // the two rows are distinguishable.
        for g in &s.outgoing_groups {
            let inner: f64 = g.abilities.iter().map(|a| a.dps).sum();
            assert!(
                (inner - g.dps).abs() < 1e-9,
                "{} splits into {inner}, not {}",
                g.group,
                g.dps
            );
        }
        let slash = melee
            .abilities
            .iter()
            .find(|a| a.name.contains("lash"))
            .expect("slash");
        let kick = melee
            .abilities
            .iter()
            .find(|a| a.name.contains("ick"))
            .expect("kick");
        assert!(
            (slash.dps - 60.0).abs() < 1e-9,
            "slash dps was {}",
            slash.dps
        );
        assert!((kick.dps - 20.0).abs() < 1e-9, "kick dps was {}", kick.dps);
    }

    /// The whole pipeline: a proc's cast line counts, an ordinary cast does
    /// not, an area proc's damage lines add damage without adding procs, and a
    /// worn item's own line needs no spell data at all.
    #[test]
    fn procs_are_counted_from_cast_lines_and_rated_by_combat_time() {
        let mut e = proc_engine();
        feed(
            &mut e,
            &[
                // One unbroken twenty-second fight: swings closer together
                // than the idle timeout, so combat time is a known quantity.
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 500 points of damage.",
                "[Tue Jul 28 14:00:00 2026] You begin casting Puma Maw II.",
                // One proc, two creatures caught by it.
                "[Tue Jul 28 14:00:00 2026] You hit a giant for 154 points of prismatic damage by Puma Maw.",
                "[Tue Jul 28 14:00:00 2026] You hit a rat for 154 points of prismatic damage by Puma Maw.",
                "[Tue Jul 28 14:00:05 2026] You begin casting Puma Maw II.",
                // Not a proc: nothing in the spell file grants it.
                "[Tue Jul 28 14:00:08 2026] You begin casting Inferno Shock VI.",
                "[Tue Jul 28 14:00:10 2026] You slash a giant for 500 points of damage.",
                "[Tue Jul 28 14:00:15 2026] Your Platinum Armband (Exaltation) flickers with a pale light.",
                "[Tue Jul 28 14:00:20 2026] You slash a giant for 500 points of damage.",
            ],
        );

        let r = e.proc_report();
        assert!(r.have_spell_data);
        let puma = r
            .rows
            .iter()
            .find(|p| p.name == "Puma Maw")
            .expect("the proc");
        assert_eq!(puma.count, 2, "two cast lines, two procs");
        assert_eq!(puma.hits, 2, "both creatures the first one caught");
        assert_eq!(puma.damage, 308);
        assert_eq!(puma.sources, vec!["Spirit of the Puma"]);

        let band = r
            .rows
            .iter()
            .find(|p| p.sources == vec!["Platinum Armband"])
            .expect("the item proc");
        assert_eq!(band.name, "Exaltation");
        assert_eq!(band.count, 1);

        assert!(
            !r.rows.iter().any(|p| p.name.contains("Inferno")),
            "a spell you cast is not a proc"
        );
        assert_eq!(r.total, 3);
        // Twenty seconds of fighting: three procs is nine a minute.
        assert_eq!(r.combat_seconds, 20);
        assert!((r.per_minute - 9.0).abs() < 0.01, "got {}", r.per_minute);
    }

    /// With no spell file the weapon procs simply cannot be identified, and
    /// the report has to say so rather than let item procs read as the total.
    #[test]
    fn without_a_spell_file_only_item_procs_are_claimed() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You begin casting Puma Maw II.",
                "[Tue Jul 28 14:00:50 2026] Your Platinum Armband (Exaltation) flickers with a pale light.",
            ],
        );
        let r = e.proc_report();
        assert!(!r.have_spell_data, "and the UI warns on this");
        assert_eq!(r.rows.len(), 1);
        assert_eq!(r.rows[0].name, "Exaltation");
    }

    /// The log states the effect before the cause.
    ///
    /// Three grants, then the line saying which level they came with. Filing
    /// each grant as it is read would attribute all three to level 3 -- the
    /// level the character was still on -- and be wrong by one everywhere.
    #[test]
    fn a_grant_is_filed_against_the_level_that_follows_it() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 15:03:13 2026] You have been granted the following spell: Gate.",
                "[Tue Jul 28 15:03:13 2026] You have been granted the following spell: Invisibility.",
                "[Tue Jul 28 15:03:13 2026] Your spellbook has been updated!",
                "[Tue Jul 28 15:03:13 2026] You have gained a level! Welcome to level 4!",
            ],
        );
        let grants = e.grants_to_persist();
        assert_eq!(grants.len(), 2);
        assert!(grants.iter().all(|g| g.level == 4), "{grants:?}");
        assert_eq!(grants[0].spell, "Gate");
    }

    /// A change of invocation hands over every spell the new classes already
    /// qualify for -- two dozen at once, with no level gained. Those are
    /// grants too, and the missing level is the answer rather than a gap:
    /// they say the spell is given, and nothing about when.
    #[test]
    fn a_grant_with_no_level_up_keeps_no_level() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 20:32:07 2026] You have been granted the following spell: Snare.",
                "[Tue Jul 28 20:32:07 2026] You have been granted the following spell: Harmony.",
                "[Tue Jul 28 20:32:08 2026] Your spellbook has been updated!",
                // Far enough past for no level-up to be coming.
                "[Tue Jul 28 20:33:00 2026] You slash a giant spider for 10 points of damage.",
            ],
        );
        let grants = e.grants_to_persist();
        assert_eq!(grants.len(), 2);
        assert!(grants.iter().all(|g| g.level == 0), "{grants:?}");
    }

    /// Memorising a spell into a gem is not being given one.
    #[test]
    fn memorising_a_spell_is_not_a_grant() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 15:00:00 2026] You have finished memorizing Gate."],
        );
        assert!(e.grants_to_persist().is_empty());
    }

    #[test]
    fn snapshot_reports_live_encounter_and_meter() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a lesser mummy for 100 points of damage.",
                "[Tue Jul 28 14:00:10 2026] A lesser mummy hits YOU for 20 points of damage.",
            ],
        );
        let s = e.snapshot(10);
        assert_eq!(s.player, "Tharn");
        let cur = s.current.expect("an encounter should be open");
        assert_eq!(cur.total_damage, 120);
        assert_eq!(cur.your_damage, 100);
        assert_eq!(cur.meter.len(), 2);
        assert_eq!(cur.meter[0].name, "Tharn");
        assert!(cur.meter[0].is_you);
        assert!((cur.meter[0].share - 100.0 / 120.0).abs() < 1e-9);
        // The mummy is an enemy because we damaged it.
        assert!(cur.meter.iter().any(|r| r.is_enemy && !r.is_you));
    }

    /// Headline totals must move during a fight, not only once it closes.
    #[test]
    fn totals_include_the_fight_in_progress() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 500 points of damage.",
                "[Tue Jul 28 14:00:01 2026] A giant hits YOU for 90 points of damage.",
                "[Tue Jul 28 14:00:02 2026] You healed Tharn for 40 hit points by Healing Water.",
            ],
        );
        let s = e.snapshot(5);
        assert!(s.current.is_some(), "fight should still be open");
        assert_eq!(s.totals.your_damage, 500, "in-progress damage must count");
        assert_eq!(s.totals.your_damage_taken, 90);
        assert_eq!(s.totals.your_healing, 40);
        assert_eq!(s.totals.encounters, 1, "the open fight counts as one");
    }

    /// ...and must not be double counted once it closes.
    #[test]
    fn in_progress_totals_are_not_double_counted_on_close() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 500 points of damage.",
                // Long gap closes the fight and opens a new one.
                "[Tue Jul 28 15:00:00 2026] You slash a rat for 7 points of damage.",
            ],
        );
        let s = e.snapshot(5);
        assert_eq!(
            s.totals.your_damage, 507,
            "closed 500 + open 7, counted once each"
        );
        assert_eq!(s.totals.encounters, 2);
    }

    #[test]
    fn completed_encounters_feed_totals() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a lesser mummy for 100 points of damage.",
                "[Tue Jul 28 14:00:01 2026] You have slain a lesser mummy!",
                "[Tue Jul 28 14:00:02 2026] You receive 1 platinum from the corpse.",
                // Long gap closes the encounter.
                "[Tue Jul 28 14:30:00 2026] You slash a rat for 5 points of damage.",
            ],
        );
        let s = e.snapshot(10);
        // One closed fight plus the one still open.
        assert_eq!(s.totals.encounters, 2);
        assert_eq!(s.totals.your_damage, 105, "100 closed + 5 in progress");
        assert_eq!(s.totals.kills, 1);
        assert_eq!(s.totals.coin_copper, 1000);
        // `recent` lists only completed fights; the open one is `current`.
        assert_eq!(s.recent.len(), 1);
        assert_eq!(s.recent[0].title, "a lesser mummy");
        assert!(s.current.is_some());
    }

    /// A database with one charm song and one mez song that share a landing
    /// phrase — the exact ambiguity the real data contains — plus a pair of
    /// body-restricted spells for the bestiary.
    fn charm_db() -> SpellDb {
        use norrlog_core::class::{CLASS_CANNOT_CAST, CLASS_COUNT};
        use norrlog_core::spell::Spell;
        let mk = |id: u32, name: &str, is_charm: bool| Spell {
            id,
            name: name.into(),
            cast_time_ms: 0,
            recovery_ms: 0,
            recast_ms: 0,
            duration_formula: 0,
            duration_cap: 0,
            mana: 0,
            landed_on_you: None,
            landed_on_other: Some("'s eyes glaze over.".into()),
            fades: None,
            class_levels: [CLASS_CANNOT_CAST; CLASS_COUNT],
            good_effect: 0,
            category_id: 0,
            timer: 0,
            is_charm,
            restricted_to: None,
            linked: Vec::new(),
            procs: Vec::new(),
        };
        let restricted = |id: u32, name: &str, to: CreatureKind| Spell {
            restricted_to: Some(to),
            ..mk(id, name, false)
        };
        let mut m = std::collections::HashMap::new();
        m.insert(1, mk(1, "Solon's Bewitching Bravura", true));
        m.insert(2, mk(2, "Crission's Pixie Strike", false));
        m.insert(3, restricted(3, "Expel Undead", CreatureKind::Undead));
        // Two ranks of one spell, as the real file holds them: the log names
        // neither rank, so both have to agree before anything is claimed.
        m.insert(4, restricted(4, "Dismiss Summoned", CreatureKind::Summoned));
        m.insert(
            5,
            restricted(5, "Dismiss Summoned Rk. II", CreatureKind::Summoned),
        );
        // A name shared by a restricted spell and an unrestricted one, which
        // must therefore prove nothing.
        m.insert(6, restricted(6, "Ambiguous Word", CreatureKind::Undead));
        m.insert(7, mk(7, "Ambiguous Word", false));
        SpellDb::from_spells(m)
    }

    /// A Warrior's stance lasts days by the spell file. When the character
    /// switches to Shaman (the class channel says so) it must go, and a
    /// camp must not count down what a buff has left.
    #[test]
    fn a_class_switch_clears_buffs_and_a_camp_pauses_them() {
        use norrlog_core::class::{CLASS_CANNOT_CAST, CLASS_COUNT};
        use norrlog_core::spell::Spell;
        let mk = |id: u32, name: &str, lands: &str, cap: u32| Spell {
            id,
            name: name.into(),
            cast_time_ms: 0,
            recovery_ms: 0,
            recast_ms: 0,
            duration_formula: 3,
            duration_cap: cap,
            mana: 0,
            landed_on_you: Some(lands.into()),
            landed_on_other: None,
            fades: None,
            class_levels: [CLASS_CANNOT_CAST; CLASS_COUNT],
            good_effect: 1,
            category_id: 0,
            timer: 0,
            is_charm: false,
            restricted_to: None,
            linked: Vec::new(),
            procs: Vec::new(),
        };
        let mut m = std::collections::HashMap::new();
        // Formula 50, as the real stance has: the spell file calls it
        // permanent.
        m.insert(
            1,
            Spell {
                duration_formula: 50,
                ..mk(
                    1,
                    "Defensive Proficiency I",
                    "You stand ready for incoming attacks.",
                    0,
                )
            },
        );
        m.insert(
            2,
            mk(
                2,
                "Granitebark Blessing",
                "Your skin takes on a granitebark blessing.",
                1000,
            ),
        );
        let mut e = Engine::with_game("Garrow".into(), SpellDb::from_spells(m), Game::EverQuest);
        let names = |e: &Engine| -> Vec<String> {
            e.snapshot(5).buffs.iter().map(|b| b.name.clone()).collect()
        };
        feed(
            &mut e,
            &[
                "[Tue Nov 10 17:00:00 2026] Welcome to EverQuest!",
                "[Tue Nov 10 17:00:01 2026] Channels: 1=General(378), 2=Warrior(23)",
                "[Tue Nov 10 17:05:38 2026] You stand ready for incoming attacks.",
            ],
        );
        assert_eq!(names(&e), ["Defensive Proficiency I"]);

        // Camped for two days; back as a Shaman, as the channel says.
        feed(
            &mut e,
            &[
                "[Tue Nov 10 17:10:00 2026] You slash a rat for 1 point of damage.",
                "[Thu Nov 12 17:54:30 2026] Welcome to EverQuest!",
            ],
        );
        assert_eq!(
            names(&e),
            ["Defensive Proficiency I"],
            "a camp keeps buffs, so the switch is what removes it"
        );
        feed(
            &mut e,
            &["[Thu Nov 12 17:54:31 2026] Channels: 1=General(378), 2=Shaman(42)"],
        );
        assert!(
            names(&e).is_empty(),
            "another class's buffs: {:?}",
            names(&e)
        );

        // A buff with time left keeps it across a night logged out.
        feed(
            &mut e,
            &[
                "[Thu Nov 12 18:00:00 2026] Your skin takes on a granitebark blessing.",
                "[Thu Nov 12 18:01:00 2026] You slash a rat for 1 point of damage.",
            ],
        );
        let left = |e: &Engine| e.snapshot(5).buffs[0].remaining.unwrap();
        let before = left(&e);
        feed(
            &mut e,
            &[
                "[Fri Nov 13 09:00:00 2026] Welcome to EverQuest!",
                "[Fri Nov 13 09:00:01 2026] Channels: 1=General(378), 2=Shaman(42)",
            ],
        );
        assert!(
            (left(&e) - before).abs() <= 1,
            "{} left before the camp, {} after",
            before,
            left(&e)
        );
    }

    /// Two ranks under one landing phrase, as the real file has them: VI is
    /// instant, XII a 36 s dot. Casting VI once drew a 36 s bar named after
    /// a rank never cast, and which one depended on HashMap order.
    fn harm_touch_db() -> SpellDb {
        use norrlog_core::class::{CLASS_CANNOT_CAST, CLASS_COUNT};
        use norrlog_core::spell::Spell;
        let mk = |id: u32, name: &str, formula: u32, cap: u32| Spell {
            id,
            name: name.into(),
            cast_time_ms: 0,
            recovery_ms: 0,
            recast_ms: 0,
            duration_formula: formula,
            duration_cap: cap,
            mana: 0,
            landed_on_you: None,
            landed_on_other: Some(" writhes in the grip of agony.".into()),
            fades: None,
            class_levels: [CLASS_CANNOT_CAST; CLASS_COUNT],
            good_effect: 0,
            category_id: 0,
            timer: 0,
            is_charm: false,
            restricted_to: None,
            linked: Vec::new(),
            procs: Vec::new(),
        };
        let mut m = std::collections::HashMap::new();
        m.insert(10, mk(10, "Harm Touch VI", 0, 0));
        m.insert(20, mk(20, "Harm Touch XII", 3, 6));
        m.insert(30, mk(30, "Harm Touch XXXIII", 3, 6));
        SpellDb::from_spells(m)
    }

    /// Three rogue AAs that land with one line. Yours is named by "You
    /// activate", another rogue's by "Xeker activates", which is what blocks
    /// yours when theirs is the higher rank.
    fn thief_db() -> SpellDb {
        use norrlog_core::class::{CLASS_CANNOT_CAST, CLASS_COUNT};
        use norrlog_core::spell::Spell;
        let mk = |id: u32, name: &str| Spell {
            id,
            name: name.into(),
            cast_time_ms: 0,
            recovery_ms: 0,
            recast_ms: 0,
            duration_formula: 3,
            duration_cap: 10,
            mana: 0,
            landed_on_you: Some("You begin to see the weaknesses in your opponents.".into()),
            landed_on_other: Some("'s eyes gleam.".into()),
            fades: Some("Your battle sense falters.".into()),
            class_levels: [CLASS_CANNOT_CAST; CLASS_COUNT],
            good_effect: 1,
            category_id: 0,
            timer: 0,
            is_charm: false,
            restricted_to: None,
            linked: Vec::new(),
            procs: Vec::new(),
        };
        let mut m = std::collections::HashMap::new();
        for (id, name) in [
            (8001, "Thief's Eyes"),
            (40294, "Thief's Vision"),
            (65359, "Thief's Sight Rk. III"),
        ] {
            m.insert(id, mk(id, name));
        }
        SpellDb::from_spells(m)
    }

    /// A backstab that assassinates is counted with its damage, on the rogue
    /// panel and on the meter, and is not listed as an extra attack.
    #[test]
    fn assassinates_are_counted_with_their_damage() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Dec 01 17:20:00 2026] You have entered The Plane of Knowledge.",
                "[Tue Dec 01 17:20:01 2026] [130 Rogue] Tharn (Wood Elf)",
                "[Tue Dec 01 17:20:10 2026] You backstab a chance consortium member for 1000 points of damage.",
                "[Tue Dec 01 17:20:11 2026] You backstab a chance consortium member for 5000 points of damage. (Lucky Critical Assassinate)",
                "[Tue Dec 01 17:20:12 2026] You backstab a chance consortium member for 3000 points of damage. (Assassinate)",
                "[Tue Dec 01 17:20:13 2026] You pierce a chance consortium member for 500 points of damage. (Flurry)",
            ],
        );
        let panel = e.snapshot(5).class_panel.expect("the rogue panel");
        let b = panel.backstab.expect("backstab's share");
        assert_eq!(b.hits, 3);
        assert_eq!(b.finishers, vec![("Assassinate".to_string(), 2, 8000)]);
        let enc = e.tracker.current().expect("the fight");
        let row = e
            .summarise(enc, true)
            .meter
            .into_iter()
            .find(|r| r.is_you)
            .unwrap();
        assert_eq!(row.finishers, vec![("Assassinate".to_string(), 2, 8000)]);
        assert!(
            row.swings_by_flag.iter().all(|(f, _)| f != "Assassinate"),
            "{:?}",
            row.swings_by_flag
        );
        assert!(row.swings_by_flag.iter().any(|(f, _)| f == "Flurry"));
    }

    /// The bard epic, as the spell file has it.
    fn epic_db() -> SpellDb {
        use norrlog_core::class::{CLASS_CANNOT_CAST, CLASS_COUNT};
        use norrlog_core::spell::Spell;
        let vesagran = Spell {
            id: 6271,
            name: "Spirit of Vesagran".into(),
            cast_time_ms: 0,
            recovery_ms: 0,
            recast_ms: 0,
            duration_formula: 8,
            duration_cap: 10,
            mana: 0,
            landed_on_you: Some("You are filled with the spirit of Vesagran.".into()),
            landed_on_other: Some(" is filled with the spirit of Vesagran.".into()),
            fades: Some("The draconic spirit fades.".into()),
            class_levels: [CLASS_CANNOT_CAST; CLASS_COUNT],
            good_effect: 1,
            category_id: 0,
            timer: 0,
            is_charm: false,
            restricted_to: None,
            linked: Vec::new(),
            procs: Vec::new(),
        };
        SpellDb::from_spells([(6271, vesagran)].into())
    }

    /// A bard's epic on you is timed on every class panel, and when it has
    /// worn off the panel says when that bard can click it again.
    #[test]
    fn the_bard_epic_is_timed_and_its_next_click_foreseen() {
        let mut e = Engine::new("Tharn".to_string(), epic_db());
        feed(
            &mut e,
            &[
                "[Thu Nov 26 18:27:00 2026] You have entered The Plane of Knowledge.",
                "[Thu Nov 26 18:27:01 2026] [130 Rogue] Tharn (Wood Elf)",
                "[Thu Nov 26 18:27:48 2026] Orrin begins casting Spirit of Vesagran.",
                "[Thu Nov 26 18:27:50 2026] You are filled with the spirit of Vesagran.",
            ],
        );
        let panel = e.snapshot(5).class_panel.expect("the rogue panel");
        let bard = &panel.external[0];
        assert_eq!(bard.label, "Bard epic");
        assert!(bard.up);
        assert_eq!(bard.caster.as_deref(), Some("Orrin"));
        assert_eq!(bard.next_in, Some(178));
        assert!(!panel.external[1].up, "no shaman");
        assert_eq!(panel.external[1].next_in, None);

        feed(
            &mut e,
            &[
                "[Thu Nov 26 18:29:53 2026] The draconic spirit fades.",
                "[Thu Nov 26 18:30:00 2026] You have entered The Plane of Knowledge.",
            ],
        );
        let bard = &e.snapshot(5).class_panel.unwrap().external[0];
        assert!(!bard.up);
        assert_eq!(bard.next_in, Some(48), "180 s after the cast");
    }

    /// A class with no module of its own still gets the epics, once one has
    /// been seen; until then there is no panel at all.
    #[test]
    fn a_class_without_a_module_gets_the_epics_alone() {
        let mut e = Engine::new("Tharn".to_string(), epic_db());
        feed(
            &mut e,
            &[
                "[Thu Nov 26 18:27:00 2026] You have entered The Plane of Knowledge.",
                "[Thu Nov 26 18:27:01 2026] [130 Warrior] Tharn (Ogre)",
            ],
        );
        assert!(e.snapshot(5).class_panel.is_none());
        feed(
            &mut e,
            &["[Thu Nov 26 18:27:50 2026] You are filled with the spirit of Vesagran."],
        );
        let panel = e.snapshot(5).class_panel.expect("the epics alone");
        assert_eq!(panel.class, "Warrior");
        assert!(panel.cooldowns.is_empty());
        assert!(panel.external[0].up);
        assert_eq!(panel.external[0].caster, None);
        assert_eq!(panel.external[0].next_in, Some(180));
    }

    fn thief_buffs(who: &str, ability: &str) -> Vec<String> {
        let mut e = Engine::new("Tharn".to_string(), thief_db());
        feed(
            &mut e,
            &[
                "[Sat Nov 28 20:21:30 2026] You have entered The Plane of Knowledge.",
                &format!("[Sat Nov 28 20:21:37 2026] {who} {ability}."),
                "[Sat Nov 28 20:21:37 2026] You begin to see the weaknesses in your opponents.",
            ],
        );
        e.resolver
            .active_buffs(e.now())
            .into_iter()
            .map(|b| b.name)
            .collect()
    }

    /// A marked class reaches the meter row, in any case of the name, and
    /// nobody else's row picks it up.
    #[test]
    fn a_marked_class_is_on_the_meter() {
        let mut e = engine();
        e.actor_classes
            .insert("xeker".into(), norrlog_core::class::Class::Rogue);
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
                "[Tue Jul 28 14:00:01 2026] Xeker hits a giant spider for 40 points of damage.",
                "[Tue Jul 28 14:00:02 2026] Orrin hits a giant spider for 30 points of damage.",
            ],
        );
        let enc = e.tracker.current().expect("a fight");
        let meter = e.meter_for(enc);
        let class = |n: &str| {
            meter
                .iter()
                .find(|r| r.name == n)
                .unwrap_or_else(|| panic!("{n} on the meter"))
                .class
                .clone()
        };
        assert_eq!(class("Xeker").as_deref(), Some("Rogue"));
        assert_eq!(class("Orrin"), None);
    }

    #[test]
    fn your_thiefs_vision_is_named_by_your_activation() {
        assert_eq!(
            thief_buffs("You", "activate Thief's Vision"),
            ["Thief's Vision"]
        );
    }

    /// What died in your fights since a time: what a Hunter objective is
    /// ticked from between achievement dumps.
    #[test]
    fn killed_since_names_what_died_after_the_dump() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered The Eastern Wastes.",
                "[Tue Jul 28 14:00:10 2026] You hit Bolman for 500 points of damage.",
                "[Tue Jul 28 14:00:12 2026] You have slain Bolman!",
                "[Tue Jul 28 15:00:10 2026] You hit Sofia the Quiet for 500 points of damage.",
                "[Tue Jul 28 15:00:12 2026] You have slain Sofia the Quiet!",
                "[Tue Jul 28 15:00:20 2026] You hit a snow orc for 5 points of damage.",
            ],
        );
        let at = |line: &str| {
            norrlog_core::parser::Parser::new("Tharn")
                .parse_line(line)
                .unwrap()
                .timestamp
        };
        let since = e.killed_since(at("[Tue Jul 28 14:30:00 2026] x"));
        assert!(since.contains("sofia the quiet"), "{since:?}");
        assert!(!since.contains("bolman"), "before the dump");
    }

    /// Log lines tick the Artisan's Prize: a combine, a skill-up, a
    /// tradeskill achievement and the Solstice achievement.
    #[test]
    fn the_artisans_prize_ticks_from_the_log() {
        use norrlog_core::questline::{evaluate, shipped, Extra, LineState};
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered Fungus Grove.",
                "[Tue Jul 28 14:00:01 2026] You have become better at Baking! (16)",
                "[Tue Jul 28 14:00:01 2026] You have fashioned the items together to create something new: Celestial Essence.",
                "[Tue Jul 28 14:00:05 2026] You have completed achievement: Brewing (250)",
                "[Tue Jul 28 14:00:09 2026] You have completed achievement: Earring of the Solstice",
                "[Tue Jul 28 14:01:00 2026] You have entered Plane of Disease.",
                "[Tue Jul 28 14:01:10 2026] You hit Grummus for 500 points of damage.",
                "[Tue Jul 28 14:01:12 2026] You have slain Grummus!",
                "[Tue Jul 28 14:02:00 2026] You caught a Nightmare Cichlid!",
            ],
        );
        let ev = e.questline_evidence();
        assert_eq!(ev.kills.get("grummus"), Some(&1));
        assert_eq!(ev.got.get("nightmare cichlid"), Some(&1));
        let all = shipped();
        let prize = all.iter().find(|q| q.id == "artisans-prize").unwrap();
        let r = evaluate(prize, all, &e.questline_evidence(), &Extra::default());
        fn find<'a>(s: &'a [LineState], label: &str) -> Option<&'a LineState> {
            s.iter().find_map(|l| {
                (l.label == label)
                    .then_some(l)
                    .or_else(|| find(&l.parts, label))
            })
        }
        assert_eq!(r.skills.get("Baking"), Some(&16));
        assert_eq!(r.skills.get("Brewing"), Some(&250));
        assert!(find(&r.parts, "3. Earring of the Solstice").unwrap().done);
        let skills = find(&r.parts, "7. Skills to 250").unwrap();
        assert!(find(&skills.parts, "Brewing 250").unwrap().done);
        assert!(!find(&skills.parts, "Baking 250").unwrap().done);
        // The essence is counted once, in the first line that wants one
        // outside the finished earring.
        let baking = find(&r.parts, "Baking Supplies").unwrap();
        assert!(!baking.done);
    }

    /// Thief's Sight is the same line as Thief's Vision: one chip, named
    /// by whichever is up.
    #[test]
    fn the_thiefs_vision_chip_shows_another_rogues_sight() {
        let mut e = Engine::new("Tharn".to_string(), thief_db());
        feed(
            &mut e,
            &[
                "[Sat Nov 28 20:21:30 2026] You have entered The Plane of Knowledge.",
                "[Sat Nov 28 20:21:31 2026] [130 Rogue] Tharn (Wood Elf)",
                "[Sat Nov 28 20:21:37 2026] Xeker activates Thief's Sight Rk. III.",
                "[Sat Nov 28 20:21:37 2026] You begin to see the weaknesses in your opponents.",
            ],
        );
        let panel = e.snapshot(5).class_panel.expect("the rogue panel");
        let thief: Vec<_> = panel
            .buffs
            .iter()
            .filter(|b| b.name.starts_with("Thief's"))
            .collect();
        assert_eq!(thief.len(), 1, "{thief:?}");
        assert_eq!(thief[0].name, "Thief's Sight");
        assert_eq!(thief[0].buff.as_deref(), Some("Thief's Sight Rk. III"));
        assert!(panel.slots.is_empty(), "the timers show the discs running");
    }

    #[test]
    fn another_rogues_thiefs_sight_is_named_by_theirs() {
        assert_eq!(
            thief_buffs("Xeker", "activates Thief's Sight Rk. III"),
            ["Thief's Sight Rk. III"]
        );
    }

    fn harm_touch_effects(cast: &str) -> Vec<String> {
        let mut e = Engine::new("Mirela".to_string(), harm_touch_db());
        feed(
            &mut e,
            &[
                "[Sun Sep 13 14:59:40 2026] You have entered The Estate of Unrest.",
                &format!("[Sun Sep 13 14:59:52 2026] You begin casting {cast}."),
                &format!("[Sun Sep 13 14:59:52 2026] You hit reclusive ghoul magus for 443 points of unresistable damage by {cast}."),
                "[Sun Sep 13 14:59:52 2026] Reclusive ghoul magus writhes in the grip of agony.",
            ],
        );
        e.tracker
            .current()
            .map(|enc| enc.effects.iter().map(|f| f.spell.clone()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn an_instant_rank_draws_no_span_however_long_its_siblings_last() {
        assert!(harm_touch_effects("Harm Touch VI").is_empty());
    }

    #[test]
    fn a_timed_rank_is_named_as_the_rank_cast() {
        for _ in 0..4 {
            assert_eq!(harm_touch_effects("Harm Touch XII"), ["Harm Touch XII"]);
        }
    }

    /// The body type of the 43 creatures this finds in the shipped logs comes
    /// entirely from lines like these: the game refuses to cast Expel Undead at
    /// anything that is not undead, so one landing is its own proof.
    #[test]
    fn a_body_restricted_spell_names_what_it_hit() {
        let mut e = Engine::new("Tharn".to_string(), charm_db());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
                "[Tue Jul 28 14:00:01 2026] You hit a wan ghoul knight for 319 points of magic damage by Expel Undead.",
                // An ordinary sword swing says nothing about a body.
                "[Tue Jul 28 14:00:02 2026] You slash a giant spider for 10 points of damage.",
            ],
        );
        let npcs = e.bestiary_report().npcs;
        let ghoul = npcs
            .iter()
            .find(|n| n.identity().eq_ignore_ascii_case("wan ghoul knight"))
            .expect("the ghoul was damaged, so it is in the bestiary");
        assert_eq!(ghoul.kind, Some(CreatureKind::Undead));
        let spider = npcs
            .iter()
            .find(|n| n.identity().eq_ignore_ascii_case("giant spider"))
            .expect("the spider too");
        assert_eq!(spider.kind, None, "nothing here proved anything about it");
    }

    /// Someone else's cast is the game's verdict just as much as your own, and
    /// a log carries a group's spells as well as yours.
    #[test]
    fn another_caster_proves_it_just_as_well() {
        let mut e = Engine::new("Tharn".to_string(), charm_db());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
                "[Tue Jul 28 14:00:01 2026] Xeker hit a dar ghoul knight for 40 points of magic damage by Expel Undead.",
            ],
        );
        let npcs = e.bestiary_report().npcs;
        let ghoul = npcs
            .iter()
            .find(|n| n.identity().eq_ignore_ascii_case("dar ghoul knight"))
            .expect("in the bestiary");
        assert_eq!(ghoul.kind, Some(CreatureKind::Undead));
    }

    /// A log names a spell without its rank, and ranks are separate rows. Every
    /// candidate must agree, or the line proves nothing about which was cast.
    #[test]
    fn a_name_shared_with_an_unrestricted_spell_proves_nothing() {
        let mut e = Engine::new("Tharn".to_string(), charm_db());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
                // Every rank of this one is summoned-only, so it counts.
                "[Tue Jul 28 14:00:01 2026] You hit an air elemental for 30 points of magic damage by Dismiss Summoned.",
                // This name belongs to both a restricted spell and a plain one.
                "[Tue Jul 28 14:00:02 2026] You hit a hill giant for 30 points of magic damage by Ambiguous Word.",
            ],
        );
        let npcs = e.bestiary_report().npcs;
        let elemental = npcs
            .iter()
            .find(|n| n.identity().eq_ignore_ascii_case("air elemental"))
            .expect("in the bestiary");
        assert_eq!(elemental.kind, Some(CreatureKind::Summoned));
        let giant = npcs
            .iter()
            .find(|n| n.identity().eq_ignore_ascii_case("hill giant"))
            .expect("in the bestiary");
        assert_eq!(giant.kind, None, "the cast spell cannot be identified");
    }

    /// A charmed pet only says "Attacking X Master" when ordered to, which on
    /// a real boss fight routinely never happens — 29.5k of pet damage went
    /// uncredited on an Innoruuk kill because of it. The charm landing itself
    /// has to be enough.
    #[test]
    fn a_charm_landing_credits_pet_damage_without_an_attack_order() {
        let mut e = Engine::new("Tharn".to_string(), charm_db());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash Innoruuk for 100 points of damage.",
                "[Tue Jul 28 14:00:01 2026] You begin singing Solon's Bewitching Bravura.",
                "[Tue Jul 28 14:00:03 2026] Innoruuk`s Chosen's eyes glaze over.",
                "[Tue Jul 28 14:00:05 2026] Innoruuk`s Chosen slashes Innoruuk for 500 points of damage.",
            ],
        );
        let cur = e.snapshot(5).current.expect("open encounter");
        let pet = cur
            .meter
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case("innoruuk`s chosen"))
            .expect("charmed pet should be in the meter");
        assert!(pet.is_pet, "charm landing alone must mark the pet");
        assert_eq!(pet.pet_damage, 500, "damage dealt while charmed");
    }

    /// The same phrase is used by mez songs. Reading one as a charm would hand
    /// an enemy's damage to you the moment it broke.
    #[test]
    fn a_mez_sharing_the_charm_phrase_does_not_create_a_pet() {
        let mut e = Engine::new("Tharn".to_string(), charm_db());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash Innoruuk for 100 points of damage.",
                "[Tue Jul 28 14:00:01 2026] You begin singing Crission's Pixie Strike.",
                "[Tue Jul 28 14:00:03 2026] Innoruuk`s Chosen's eyes glaze over.",
                "[Tue Jul 28 14:00:05 2026] Innoruuk`s Chosen slashes YOU for 500 points of damage.",
            ],
        );
        let cur = e.snapshot(5).current.expect("open encounter");
        let mobs = cur
            .meter
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case("innoruuk`s chosen"))
            .expect("row exists");
        assert!(!mobs.is_pet, "a mez must not be read as a charm");
        assert_eq!(mobs.pet_damage, 0);
    }

    /// A melee line does not know what it is looking at. A groupmate caught
    /// in your own area effect produces the same shape as something you are
    /// killing, and the bestiary would file them as a creature and build a
    /// health estimate out of them.
    ///
    /// Two lines settle it, and nothing else in the log does: `/who`, and the
    /// client naming what you targeted.
    #[test]
    fn a_person_does_not_become_a_creature() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                // The bestiary is keyed by zone, so it needs one.
                "[Tue Jul 28 13:59:59 2026] You have entered Befallen.",
                "[Tue Jul 28 14:00:00 2026] Targeted (Player): Gartik",
                "[Tue Jul 28 14:00:01 2026] [45 Cleric] Sinja (Human) ZONE: Befallen (befallen)",
                // All three take damage from you; only one is a creature.
                "[Tue Jul 28 14:00:02 2026] You hit Gartik for 40 points of fire damage by Rain.",
                "[Tue Jul 28 14:00:03 2026] You hit Sinja for 40 points of fire damage by Rain.",
                "[Tue Jul 28 14:00:04 2026] You hit a goblin for 40 points of fire damage by Rain.",
            ],
        );
        let names: Vec<String> = e
            .bestiary_report()
            .npcs
            .into_iter()
            .map(|n| n.name)
            .collect();
        // Displayed the way the client says it, article and all.
        assert!(
            names.iter().any(|n| n.eq_ignore_ascii_case("a goblin")),
            "the creature must still be filed: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.eq_ignore_ascii_case("Gartik")),
            "a targeted player is a person: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.eq_ignore_ascii_case("Sinja")),
            "a /who row names a person: {names:?}"
        );
    }

    /// The client says what you left as plainly as what you took. For a drop
    /// table it is the same evidence, and it is the evidence a looted-only
    /// count is blind to: nobody picks up rusty weapons.
    #[test]
    fn an_item_left_on_a_corpse_reaches_the_drop_table() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a snow orc trooper for 100 points of damage.",
                "[Tue Jul 28 14:00:01 2026] You have slain a snow orc trooper!",
                "[Tue Jul 28 14:00:02 2026] --You left a Rusty Two Handed Sword on a snow orc trooper.--",
            ],
        );
        let report = e.drop_report();
        let item = report
            .items
            .iter()
            .find(|i| i.item == "Rusty Two Handed Sword")
            .expect("the sword was seen");
        assert_eq!(item.left, 1);
        assert_eq!(item.looted, 0);
        assert_eq!(
            item.sources[0].npc, "a snow orc trooper",
            "named as the client names it"
        );
        assert_eq!(item.sources[0].kills, 1, "the kill is the denominator");
    }

    /// A creature you only ever walked away from still belongs in a table
    /// headed "Dropped by" — and it still needs a denominator.
    ///
    /// The trap is the client's article. A death line writes "a scaled wolf
    /// tracker" and the drop tracker files it as "scaled wolf tracker", so
    /// keying the kill count as written leaves the row with a drop and
    /// nothing to divide it by.
    #[test]
    fn a_creature_you_never_looted_still_gets_a_denominator() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered The Field of Bone.",
                // One you loot from...
                "[Tue Jul 28 14:00:01 2026] You slash a scaled wolf for 100 points of damage.",
                "[Tue Jul 28 14:00:02 2026] You have slain a scaled wolf!",
                "[Tue Jul 28 14:00:03 2026] --You have looted a Loose Scale from a scaled wolf's corpse.--",
                // ...and one you do not.
                "[Tue Jul 28 14:00:10 2026] You slash a scaled wolf tracker for 100 points of damage.",
                "[Tue Jul 28 14:00:11 2026] You have slain a scaled wolf tracker!",
                "[Tue Jul 28 14:00:12 2026] --You left a Loose Scale on a scaled wolf tracker.--",
            ],
        );
        let d = e
            .loot_detail("Loose Scale")
            .expect("the scale was looted once");
        let tracker = d
            .sources
            .iter()
            .find(|s| s.mob.to_lowercase().contains("tracker"))
            .expect("the creature you walked away from is still a source");
        assert_eq!(tracker.drops, 0);
        assert_eq!(tracker.left, 1);
        assert_eq!(tracker.kills, 1, "the article must not hide the kill");
        assert_eq!(tracker.rate, Some(1.0), "seen once, killed once");

        let wolf = d
            .sources
            .iter()
            .find(|s| s.mob.eq_ignore_ascii_case("a scaled wolf"))
            .expect("the one you looted");
        assert_eq!(wolf.drops, 1);
        assert_eq!(wolf.left, 0);
    }

    /// One creature, one row: an item taken from a creature once and left on
    /// it once is one source with both counts, not two rows that each claim
    /// the left one. The loot log names it "a black wolf" and the drop
    /// tracker "black wolf", and the rows used to be keyed on each.
    #[test]
    fn taken_and_left_from_one_creature_is_one_row() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a black wolf for 100 points of damage.",
                "[Tue Jul 28 14:00:01 2026] You have slain a black wolf!",
                "[Tue Jul 28 14:00:02 2026] --You have looted a Wolf Pelt from a black wolf's corpse.--",
                "[Tue Jul 28 14:01:00 2026] You slash a black wolf for 100 points of damage.",
                "[Tue Jul 28 14:01:01 2026] You have slain a black wolf!",
                "[Tue Jul 28 14:01:02 2026] --You left a Wolf Pelt on a black wolf.--",
            ],
        );
        let d = e.loot_detail("Wolf Pelt").expect("looted once");
        let rows: Vec<(&str, u64, u64, u64)> = d
            .sources
            .iter()
            .map(|s| (s.mob.as_str(), s.drops, s.left, s.kills))
            .collect();
        assert_eq!(rows, [("a black wolf", 1, 1, 2)]);
        assert_eq!(d.sources[0].rate, Some(1.0), "two sightings over two kills");
    }

    /// One creature at two tiers is two rows, each over its own kills. The
    /// name is the same and the creature is not: pooling them gave one rate
    /// that described neither tier.
    #[test]
    fn a_creature_at_two_tiers_is_two_rows() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered Nagafen's Lair - Solo 1 (Awakened).",
                "[Tue Jul 28 14:00:01 2026] You slash a fire goblin for 100 points of damage.",
                "[Tue Jul 28 14:00:02 2026] You have slain a fire goblin!",
                "[Tue Jul 28 14:00:03 2026] --You have looted a Goblin Ear from a fire goblin's corpse.--",
                "[Tue Jul 28 14:00:10 2026] You slash a fire goblin for 100 points of damage.",
                "[Tue Jul 28 14:00:11 2026] You have slain a fire goblin!",
                "[Tue Jul 28 15:00:00 2026] You have entered Nagafen's Lair - Solo 4 (Refined).",
                "[Tue Jul 28 15:00:01 2026] You slash a fire goblin for 100 points of damage.",
                "[Tue Jul 28 15:00:02 2026] You have slain a fire goblin!",
                "[Tue Jul 28 15:00:03 2026] --You have looted a Goblin Ear from a fire goblin's corpse.--",
            ],
        );
        let d = e.loot_detail("Goblin Ear").expect("looted twice");
        let mut rows: Vec<(String, u8, u64, u64)> = d
            .sources
            .iter()
            .map(|s| (s.mode.clone(), s.difficulty, s.drops, s.kills))
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            [("solo".to_string(), 1, 1, 2), ("solo".to_string(), 4, 1, 1)]
        );
    }

    /// A creature's spells, in the three forms the log shows them, kept as
    /// three counts. Lava Breath is never announced, Scourge only ever ticks,
    /// and a spell seen all three ways keeps three distinct numbers.
    #[test]
    fn a_creatures_casts_are_counted_three_ways_and_never_summed() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered Nagafen's Lair.",
                // The breath lands and is never announced.
                "[Tue Jul 28 14:00:01 2026] Lord Nagafen hit you for 600 points of fire damage by Lava Breath.",
                "[Tue Jul 28 14:00:05 2026] Lord Nagafen hit you for 420 points of fire damage by Lava Breath.",
                // Scourge only ticks.
                "[Tue Jul 28 14:00:06 2026] You have taken 125 damage from Scourge by Lord Nagafen.",
                "[Tue Jul 28 14:00:12 2026] You have taken 125 damage from Scourge by Lord Nagafen.",
                // Announced, landed and ticking.
                "[Tue Jul 28 14:00:13 2026] Lord Nagafen begins casting Ignite Blood.",
                "[Tue Jul 28 14:00:16 2026] Lord Nagafen hit you for 300 points of fire damage by Ignite Blood.",
                "[Tue Jul 28 14:00:22 2026] You have taken 50 damage from Ignite Blood by Lord Nagafen.",
                // Somebody casting near you who never fought: not a creature.
                "[Tue Jul 28 14:00:23 2026] Soandso begins casting Superior Healing.",
                "[Tue Jul 28 14:00:24 2026] Lord Nagafen hits YOU for 200 points of damage.",
            ],
        );
        let npcs = e.bestiary_report().npcs;
        assert!(
            !npcs
                .iter()
                .any(|n| n.identity().eq_ignore_ascii_case("soandso")),
            "a cast alone does not make a creature"
        );
        let nag = npcs
            .iter()
            .find(|n| n.identity() == "Lord Nagafen")
            .expect("Nagafen fought");
        let get = |s: &str| nag.casts.iter().find(|c| c.spell == s).unwrap();
        let breath = get("Lava Breath");
        assert_eq!((breath.casts, breath.hits, breath.ticks), (0, 2, 0));
        assert_eq!((breath.damage_min, breath.damage_max), (420, 600));
        assert_eq!(breath.damage_total, 1020);
        assert_eq!(breath.element.as_deref(), Some("fire"));
        let scourge = get("Scourge");
        assert_eq!((scourge.casts, scourge.hits, scourge.ticks), (0, 0, 2));
        assert_eq!(scourge.tick_damage, 250);
        let ignite = get("Ignite Blood");
        assert_eq!((ignite.casts, ignite.hits, ignite.ticks), (1, 1, 1));
        // Spell damage is not a swing: melee holds the one melee hit only.
        let swings: u64 = nag.melee.iter().map(|m| m.swings).sum();
        assert_eq!(swings, 1);
        // A hit from it is still a hit from it.
        assert_eq!(nag.max_hit, 600);
    }

    /// A creature nobody saw cast has no cast rows: absence stays absence.
    #[test]
    fn a_creature_that_cast_nothing_has_no_cast_rows() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered Befallen.",
                "[Tue Jul 28 14:00:01 2026] A skeleton hits YOU for 20 points of damage.",
                "[Tue Jul 28 14:00:02 2026] You slash a skeleton for 100 points of damage.",
                "[Tue Jul 28 14:00:03 2026] You have slain a skeleton!",
            ],
        );
        let npcs = e.bestiary_report().npcs;
        assert!(npcs.iter().all(|n| n.casts.is_empty()));
    }

    /// Grouped with a mercenary, most kills are finished by somebody else on
    /// a creature you never touched, and participation alone missed 13 of
    /// Dorrak's 29 greater spurbones. The game pays experience on the line
    /// before the death of every kill it credits you with, so that counts;
    /// a death with no experience and no damage of yours still does not, and
    /// one experience line credits one death, not every death after it.
    #[test]
    fn a_kill_the_game_paid_you_for_counts_without_your_damage() {
        let mut e = Engine::new("Dorrak".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Nov 10 14:27:10 2026] A greater spurbone hits YOU for 39 points of damage.",
                "[Tue Nov 10 14:27:11 2026] Valkyrie Warden slashes a greater spurbone for 119 points of damage.",
                "[Tue Nov 10 14:27:12 2026] You gain party experience (with a bonus)! (6.372%)",
                "[Tue Nov 10 14:27:12 2026] You receive 3 platinum as your split (with a bonus).",
                "[Tue Nov 10 14:27:12 2026] A greater spurbone was slain by Valkyrie Warden!",
                // Unpaid and untouched: somebody else's kill.
                "[Tue Nov 10 14:27:13 2026] A greater spurbone was slain by Valkyrie Warden!",
                // Paid, but stale: a quest reward, not this death.
                "[Tue Nov 10 14:30:00 2026] You gain party experience (with a bonus)! (1.000%)",
                "[Tue Nov 10 14:30:05 2026] A greater spurbone was slain by Valkyrie Warden!",
            ],
        );
        assert_eq!(e.combat.drop_tracker().kills_of("a greater spurbone"), 1);
    }

    /// EverQuest has no auto-sell, so most of what a corpse holds is walked
    /// past. A loot list built only from pickups therefore describes what the
    /// player fancied carrying, not what the creatures dropped — and an item
    /// never picked up was missing from it altogether. From the eqparser fork
    /// (fc4e21b).
    #[test]
    fn an_item_never_picked_up_is_still_in_the_loot_list() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered The Field of Bone.",
                "[Tue Jul 28 14:00:01 2026] You slash a goblin bloodtracer for 100 points of damage.",
                "[Tue Jul 28 14:00:02 2026] You have slain a goblin bloodtracer!",
                "[Tue Jul 28 14:00:03 2026] --You have looted a Bone Chips from a goblin bloodtracer's corpse.--",
                "[Tue Jul 28 14:00:04 2026] --You left a Tiny Glowing Skull on a goblin bloodtracer.--",
            ],
        );
        let tally = e.loot_tally_since(None);
        let skull = tally
            .iter()
            .find(|t| t.item == "Tiny Glowing Skull")
            .expect("an item never taken is still something the log saw drop");
        assert_eq!(skull.count, 0, "nothing was carried away");
        assert_eq!(skull.left, 1);
        assert_eq!(skull.sources, vec!["a goblin bloodtracer".to_string()]);

        // And it opens, rather than being a dead row in the list.
        let d = e.loot_detail("Tiny Glowing Skull").expect("it has a page");
        assert_eq!(d.drops, 0);
        assert_eq!(d.left, 1);
        assert!(
            d.first_seen > 0,
            "dated from the sighting, not from a pickup"
        );

        // The item you did take is unaffected.
        let chips = tally.iter().find(|t| t.item == "Bone Chips").unwrap();
        assert_eq!(chips.count, 1);
        assert_eq!(chips.left, 0);
    }

    /// The client writes one line per slot on the corpse, so a creature that
    /// drops two of something says so twice. One kill then yields two
    /// sightings, and the per-kill figure is 2.00 — which is what happened,
    /// and the reason it is not presented as a probability.
    #[test]
    fn two_of_one_item_on_a_corpse_is_two_sightings() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have entered The Warsliks Woods.",
                "[Tue Jul 28 14:00:01 2026] You slash a goblin bloodtracer for 100 points of damage.",
                "[Tue Jul 28 14:00:02 2026] You have slain a goblin bloodtracer!",
                "[Tue Jul 28 14:00:03 2026] --You left a Tiny Glowing Skull on a goblin bloodtracer.--",
                "[Tue Jul 28 14:00:04 2026] --You left a Tiny Glowing Skull on a goblin bloodtracer.--",
            ],
        );
        let d = e.loot_detail("Tiny Glowing Skull").unwrap();
        assert_eq!(d.left, 2);
        let src = &d.sources[0];
        assert_eq!(src.kills, 1);
        assert_eq!(src.rate, Some(2.0), "two per kill, not a 200% chance");
    }

    /// The client stamps every line it writes except the body of a long
    /// alternate-advancement description, which it spills across as many
    /// lines as it needs and stamps only the first.
    ///
    /// Those continuations have no timestamp to split off and no rule that
    /// would match the prose, so they were dropped and every description
    /// longer than a line was truncated to its first. On the sample logs that
    /// is 228 of 258 abilities.
    #[test]
    fn a_long_ability_description_is_not_truncated_to_its_first_line() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] Ability #1501: Companion's Discipline",
                "[Tue Jul 28 14:00:00 2026] Description: This ability moves your companion forward.",
                "As a passive effect it allows you to give your pet advanced commands.",
                "",
                "Hold and Greater Hold - /pet hold -or- /pet ghold",
                "[Tue Jul 28 14:00:00 2026] Cost per Level: 3",
                // A dump stays pending until a line that is not part of one
                // closes it.
                "[Tue Jul 28 14:00:10 2026] Auto attack is on.",
            ],
        );
        let ab = e
            .aa_report()
            .abilities
            .into_iter()
            .find(|a| a.name == "Companion's Discipline")
            .expect("the ability was listed");
        let desc = &ab.ranks[0].description;
        assert!(desc.starts_with("This ability moves your companion forward."));
        assert!(
            desc.contains("advanced commands"),
            "the continuation was dropped: {desc:?}"
        );
        assert!(
            desc.contains("/pet ghold"),
            "a paragraph break ended the description early: {desc:?}"
        );
        // The blank line is a paragraph break, kept as written.
        assert!(desc.contains("\n\n"), "{desc:?}");
    }

    /// Outside a description block there is nothing sensible to do with an
    /// unstamped line, and one must not glue itself onto the last ability
    /// that happened to be read.
    #[test]
    fn a_stray_unstamped_line_is_still_dropped() {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] Ability #1: Mend",
                "[Tue Jul 28 14:00:00 2026] Description: Heals you a little.",
                "[Tue Jul 28 14:00:00 2026] Cost per Level: 1",
                "a stray line from a corrupted write",
                "[Tue Jul 28 14:00:05 2026] Ability #2: Sneak",
                "[Tue Jul 28 14:00:05 2026] Description: Moves you quietly.",
                "[Tue Jul 28 14:00:05 2026] Cost per Level: 1",
                "[Tue Jul 28 14:00:10 2026] Auto attack is on.",
            ],
        );
        for a in e.aa_report().abilities {
            for r in a.ranks {
                assert!(
                    !r.description.contains("corrupted write"),
                    "{}: {:?}",
                    a.name,
                    r.description
                );
            }
        }
    }

    /// A resist that is not a charm must never reach the charm overlay, and a
    /// charm resist must age out on its own rather than sitting there.
    #[test]
    fn the_charm_overlay_shows_only_charm_failures_and_forgets_them() {
        let mut e = Engine::new("Tharn".to_string(), charm_db());
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash Innoruuk for 100 points of damage.",
                // A mez resisting is not a charm failure.
                "[Tue Jul 28 14:00:02 2026] Innoruuk resisted your Crission's Pixie Strike!",
                // A charm resisting is, and the rank suffix must not hide it.
                "[Tue Jul 28 14:00:04 2026] Innoruuk resisted your Solon's Bewitching Bravura V!",
            ],
        );
        let r = e.charm_report();
        assert_eq!(r.failures.len(), 1, "only the charm: {:?}", r.failures);
        assert_eq!(r.failures[0].kind, "resisted");
        assert_eq!(r.failures[0].target, "Innoruuk");

        // Long after the fight, the panel must be empty rather than showing a
        // stale resist as though it had just happened.
        feed(
            &mut e,
            &["[Tue Jul 28 16:00:00 2026] You slash a rat for 1 point of damage."],
        );
        assert!(
            e.charm_report().failures.is_empty(),
            "failures must age out"
        );
    }

    /// The client announces each logon, so a session boundary is stated
    /// rather than inferred.
    ///
    /// Asserted as offsets: the engine reads the log's naive local time, so a
    /// hardcoded epoch would only be right in one timezone.
    #[test]
    fn a_logon_starts_a_session() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage."],
        );
        let opened = e.session_start();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:05 2026] Welcome to EverQuest Legends!"],
        );
        assert_eq!(e.session_start(), opened + 5, "the logon moves it");
    }

    /// A relog two minutes later is still a new session: the marker says so,
    /// and a gap that short would never have been noticed.
    #[test]
    fn a_quick_relog_starts_a_new_session() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] Welcome to EverQuest Legends!"],
        );
        let first = e.session_start();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:10 2026] You slash a rat for 10 points of damage.",
                "[Tue Jul 28 14:02:00 2026] Welcome to EverQuest Legends!",
            ],
        );
        assert_eq!(e.session_start(), first + 120, "the later logon wins");
    }

    /// A log that begins part-way through a session has no marker behind it,
    /// so a long silence still has to serve.
    #[test]
    fn without_a_logon_a_long_gap_still_starts_a_session() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage."],
        );
        let opened = e.session_start();
        feed(
            &mut e,
            &["[Tue Jul 28 16:00:00 2026] You slash a rat for 10 points of damage."],
        );
        assert_eq!(e.session_start(), opened + 7200, "the gap starts a session");
    }

    /// Once a logon has been seen, a quiet stretch must not invent a boundary
    /// the client never announced — idling is not logging out.
    #[test]
    fn after_a_logon_a_quiet_stretch_does_not_split_the_session() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] Welcome to EverQuest Legends!"],
        );
        let logon = e.session_start();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:10 2026] You slash a rat for 10 points of damage.",
                "[Tue Jul 28 16:00:00 2026] You slash a rat for 10 points of damage.",
            ],
        );
        assert_eq!(e.session_start(), logon, "still the logon");
    }

    /// The UIs style charmed pets from `is_pet`; if the meter stops carrying
    /// it, charm tracking silently vanishes from the display even though the
    /// numbers underneath are still right.
    #[test]
    fn meter_marks_charmed_pets() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a fire giant for 100 points of damage.",
                "[Tue Jul 28 14:00:01 2026] An imp protector told you, 'Attacking a fire giant Master.'",
                "[Tue Jul 28 14:00:02 2026] An imp protector slashes a fire giant for 500 points of damage.",
            ],
        );
        let cur = e.snapshot(5).current.expect("open encounter");
        // Display names take the casing of whichever line first mentioned the
        // actor, so match case-insensitively.
        let imp = cur
            .meter
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case("an imp protector"))
            .expect("pet should appear in the meter");
        assert!(imp.is_pet, "charmed pet must be flagged for the UI");
        assert_eq!(imp.pet_damage, 500);
        assert!(!imp.is_you);

        // The fire giant dealt no damage but absorbed plenty, so it belongs in
        // the row set (the damage panel filters it out client-side, while the
        // damage-taken panel needs it).
        let giant = cur
            .meter
            .iter()
            .find(|r| r.name.to_lowercase().contains("fire giant"))
            .expect("a damage sponge still needs a row");
        assert_eq!(giant.damage, 0);
        assert_eq!(giant.damage_taken, 600);
        assert!(giant.is_enemy);
    }

    /// A charmed creature is an enemy by origin, but while charmed it must not
    /// be styled as one — otherwise it reads as a hostile row on the meter.
    #[test]
    fn charmed_pet_is_not_also_marked_enemy() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                // The imp is hostile first, so `damaged_by_you` gets set.
                "[Tue Jul 28 14:00:00 2026] You slash an imp protector for 10 points of damage.",
                "[Tue Jul 28 14:00:01 2026] An imp protector told you, 'Attacking a rat Master.'",
                "[Tue Jul 28 14:00:02 2026] An imp protector slashes a rat for 50 points of damage.",
            ],
        );
        let cur = e.snapshot(5).current.expect("open encounter");
        let imp = cur
            .meter
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case("an imp protector"))
            .expect("pet row");
        assert!(imp.is_pet);
        assert!(
            !imp.is_enemy,
            "charm should override the enemy classification"
        );
    }

    #[test]
    fn meter_carries_healing_and_damage_taken() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 100 points of damage.",
                "[Tue Jul 28 14:00:01 2026] A giant hits YOU for 400 points of damage.",
                "[Tue Jul 28 14:00:02 2026] You healed Tharn for 250 hit points by Healing Water.",
                "[Tue Jul 28 14:00:10 2026] You healed Tharn for 250 hit points by Healing Water.",
            ],
        );
        let cur = e.snapshot(5).current.expect("open encounter");
        assert_eq!(cur.your_damage_taken, 400);
        assert_eq!(cur.your_healing, 500);
        assert!(cur.your_hps > 0.0);

        let you = cur.meter.iter().find(|r| r.is_you).expect("your row");
        assert_eq!(you.healing, 500);
        assert_eq!(you.damage_taken, 400);
        assert_eq!(you.healing_received, 500);
        // Shares are per-metric, so each panel's bars are scaled correctly.
        assert!(
            (you.heal_share - 1.0).abs() < 1e-9,
            "you did all the healing"
        );
        // 500 damage was absorbed in total: 400 by you, 100 by the giant.
        assert!(
            (you.taken_share - 0.8).abs() < 1e-9,
            "expected 400/500, got {}",
            you.taken_share
        );

        let giant = cur
            .meter
            .iter()
            .find(|r| !r.is_you)
            .expect("the giant should have a row");
        assert_eq!(giant.damage_taken, 100);
        assert!((giant.taken_share - 0.2).abs() < 1e-9);
    }

    #[test]
    fn totals_include_damage_taken() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage.",
                "[Tue Jul 28 14:00:01 2026] A rat hits YOU for 70 points of damage.",
                "[Tue Jul 28 15:00:00 2026] You slash a bat for 1 point of damage.",
            ],
        );
        assert_eq!(e.snapshot(5).totals.your_damage_taken, 70);
    }

    #[test]
    fn zone_is_tracked() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] You have entered West Commonlands."],
        );
        assert_eq!(e.snapshot(5).zone.as_deref(), Some("West Commonlands"));
    }

    #[test]
    fn level_is_tracked() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] You have gained a level! Welcome to level 42!"],
        );
        assert_eq!(e.snapshot(5).level, 42);
    }

    /// Corpses are looted after the fight ends. On a boss the gap can exceed
    /// the encounter idle timeout, and such loot used to be dropped entirely —
    /// a real Innoruuk kill lost an item picked up 22 seconds late.
    /// A charmed pet or ally often lands the killing blow on a boss. Credit
    /// must follow participation, or those kills vanish from lockouts and
    /// experience attribution alike.
    #[test]
    fn a_kill_by_your_charmed_pet_still_counts() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Fri Jul 31 22:00:00 2026] You have entered The Plane of Hate - Solo.",
                "[Fri Jul 31 22:30:00 2026] You slash Innoruuk, the Prince of Hate for 500 points of damage.",
                // The game credits the pet, not you.
                "[Fri Jul 31 22:36:43 2026] Innoruuk, the Prince of Hate has been slain by Innoruuk`s Chosen!",
            ],
        );
        let r = e.lockout_report(1_785_280_000);
        let cell = r
            .cells
            .iter()
            .find(|c| c.boss == "Innoruuk" && c.difficulty == 0)
            .expect("Innoruuk row");
        assert!(
            cell.last_kill.is_some(),
            "a boss you fought counts even when the pet lands the blow"
        );
    }

    /// A rate needs a denominator, and the log's span is not it: it counts the
    /// days the game was closed. These count only the stretches being written.
    #[test]
    fn sessions_and_played_time_skip_the_gaps() {
        let mut e = engine();
        // Ten minutes of play.
        e.push_line("[Tue Jul 28 12:00:00 2026] You slash a rat for 1 point of damage.");
        e.push_line("[Tue Jul 28 12:10:00 2026] You slash a rat for 1 point of damage.");
        assert_eq!(e.sessions(), 1);
        assert_eq!(e.played_seconds(), 600);

        // A short pause is the same session; the gap threshold is 30 minutes.
        e.push_line("[Tue Jul 28 12:25:00 2026] You slash a rat for 1 point of damage.");
        assert_eq!(e.sessions(), 1);
        assert_eq!(e.played_seconds(), 1_500);

        // Two days off, then five more minutes: a second session, and none of
        // the two days counted.
        e.push_line("[Thu Jul 30 09:00:00 2026] You slash a rat for 1 point of damage.");
        e.push_line("[Thu Jul 30 09:05:00 2026] You slash a rat for 1 point of damage.");
        assert_eq!(e.sessions(), 2);
        assert_eq!(e.played_seconds(), 1_500 + 300, "the gap is not play");

        // And a logon partway through does not stop the accounting: the
        // client stating its own boundary is about where a session starts,
        // not about what counts as time played.
        e.push_line("[Thu Jul 30 09:06:00 2026] Welcome to EverQuest!");
        e.push_line("[Fri Jul 31 20:00:00 2026] You slash a rat for 1 point of damage.");
        e.push_line("[Fri Jul 31 20:02:00 2026] You slash a rat for 1 point of damage.");
        assert_eq!(e.sessions(), 3, "a day and a half off is another sitting");
        assert_eq!(
            e.played_seconds(),
            1_500 + 300 + 60 + 120,
            "still only the short gaps"
        );
    }

    /// Dying is not killing something. A damage shield or thorns marks you as
    /// damaged by you, which used to be enough for your own death to pass the
    /// participation check and record you as a creature you had killed —
    /// reaching npc_kills, the bestiary, and experience attribution.
    #[test]
    fn your_own_death_is_not_a_kill() {
        let mut e = engine();
        for line in [
            // The bestiary is keyed per zone, so it records nothing until one
            // is known.
            "[Tue Jul 28 11:59:59 2026] You have entered Nagafen's Lair.",
            "[Tue Jul 28 12:00:00 2026] A fire giant hits YOU for 100 points of damage.",
            "[Tue Jul 28 12:00:01 2026] A fire giant is pierced by YOUR thorns for 12 points of non-melee damage.",
            "[Tue Jul 28 12:00:02 2026] You have been slain by a fire giant!",
        ] {
            e.push_line(line);
        }
        assert!(
            !e.bestiary_report().npcs.iter().any(|c| c.name == "Tharn"),
            "the player is not a creature you killed: {:?}",
            e.bestiary_report()
                .npcs
                .iter()
                .map(|c| &c.name)
                .collect::<Vec<_>>()
        );
        // What killed you is still recorded, under both names it has: the
        // identity the article is folded out of, and the name the client
        // actually wrote.
        let npcs = e.bestiary_report().npcs;
        assert_eq!(
            npcs.iter().map(|c| c.identity()).collect::<Vec<_>>(),
            vec!["fire giant"],
            "the giant, and only the giant"
        );
        assert_eq!(npcs[0].name, "a fire giant", "as the death line spelt it");
        assert_eq!(npcs[0].deaths_to_it, 1);
        assert_eq!(npcs[0].kills, 0, "you did not kill it; it killed you");
    }

    /// A boss dying with no involvement from you must not clear your lockout.
    #[test]
    fn a_kill_you_had_no_part_in_does_not_count() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Fri Jul 31 22:00:00 2026] You have entered The Plane of Hate - Solo.",
                "[Fri Jul 31 22:30:00 2026] You slash a rat for 10 points of damage.",
                "[Fri Jul 31 22:30:05 2026] Lady Vox has been slain by a priest of Nagafen!",
            ],
        );
        let r = e.lockout_report(1_785_280_000);
        let cell = r.cells.iter().find(|c| c.boss == "Lady Vox").unwrap();
        assert!(cell.last_kill.is_none(), "you never touched it");
    }

    /// Auto-sold loot is real income and was previously ignored entirely,
    /// understating total platinum by more than half on a real log.
    #[test]
    fn sold_loot_counts_toward_coin_totals() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Fri Jul 31 10:00:00 2026] You slash a rat for 10 points of damage.",
                "[Fri Jul 31 10:00:01 2026] You have slain a rat!",
                "[Fri Jul 31 10:00:02 2026] You receive 2 platinum from the corpse.",
                "[Fri Jul 31 10:00:03 2026] You looted a Rat Ear from a rat's corpse and sold it for 3 platinum.",
            ],
        );
        let t = e.snapshot(5).totals;
        assert_eq!(t.coin_copper, 2_000, "corpse coin");
        assert_eq!(t.coin_from_sales_copper, 3_000, "sale proceeds");
        assert_eq!(t.coin_total_copper, 5_000, "both together");
    }

    /// Coin, like loot, can arrive after the fight has closed.
    #[test]
    fn coin_after_the_fight_closes_is_still_counted() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Fri Jul 31 10:00:00 2026] You slash a rat for 10 points of damage.",
                "[Fri Jul 31 10:00:01 2026] You have slain a rat!",
                // Well past the idle timeout.
                "[Fri Jul 31 10:05:00 2026] You receive 7 platinum from the corpse.",
            ],
        );
        assert_eq!(e.snapshot(5).totals.coin_copper, 7_000);
    }

    #[test]
    fn loot_after_the_fight_closes_is_still_recorded() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Fri Jul 31 22:38:00 2026] You slash Innoruuk for 100 points of damage.",
                "[Fri Jul 31 22:38:05 2026] You have slain Innoruuk!",
                // Well past the 12s idle timeout, so no encounter is open.
                "[Fri Jul 31 22:38:32 2026] --You have looted a Bloodstar Pendant from Innoruuk's corpse.--",
            ],
        );
        let tally = e.loot_tally();
        let found = tally.iter().find(|t| t.item == "Bloodstar Pendant");
        assert!(found.is_some(), "late loot must not be discarded");
        assert_eq!(found.unwrap().sources, vec!["Innoruuk"]);

        // It should also be attached to the fight it came from.
        let enc = e.encounters().last().expect("the closed encounter");
        assert!(
            enc.loot.iter().any(|l| l.item == "Bloodstar Pendant"),
            "late loot should attach to the fight that produced it"
        );
    }

    /// Loot far removed from any fight is still tallied, just not attributed.
    #[test]
    fn loot_long_after_a_fight_is_tallied_but_unattached() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Fri Jul 31 10:00:00 2026] You slash a rat for 10 points of damage.",
                "[Fri Jul 31 10:00:01 2026] You have slain a rat!",
                // An hour later — nothing to do with that fight.
                "[Fri Jul 31 11:00:00 2026] --You have looted a Random Trinket from a chest.--",
            ],
        );
        assert!(e.loot_tally().iter().any(|t| t.item == "Random Trinket"));
        let enc = e.encounters().last().unwrap();
        assert!(
            !enc.loot.iter().any(|l| l.item == "Random Trinket"),
            "unrelated loot must not be attributed to an old fight"
        );
    }

    /// The screenshot prompt is about what you could photograph right now,
    /// which is a narrower question than the loot tally answers but a wider
    /// one than "what is in your bags".
    /// The bar reading is where the count goes on from, and it is carried
    /// over level-ups rather than dropped.
    #[test]
    fn the_xp_bar_reading_carries_the_count_until_the_level_changes() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have gained a level! Welcome to level 42!",
                "[Tue Jul 28 14:01:00 2026] You gain experience! (1.500%)",
            ],
        );
        let pct = |e: &Engine| {
            let x = e.snapshot(1).exp;
            ((x.percent * 1000.).round() / 1000., x.calibrated)
        };
        assert_eq!(pct(&e), (1.5, false));

        let bar = e.set_xp_bar(Some(40.)).unwrap();
        assert_eq!((bar.level, bar.counted), (42, 1.5));
        assert_eq!(pct(&e), (40., true));
        e.push_line("[Tue Jul 28 14:02:00 2026] You gain experience! (2.250%)");
        assert_eq!(pct(&e), (42.25, true), "the reading plus what came since");
        assert_eq!(e.snapshot(1).exp.counted_percent, 3.75);

        e.push_line("[Tue Jul 28 14:03:00 2026] You have gained a level! Welcome to level 43!");
        e.push_line("[Tue Jul 28 14:04:00 2026] You gain experience! (0.500%)");
        assert_eq!(pct(&e), (0.5, true), "a new level goes on from zero");

        e.set_xp_bar(Some(10.));
        e.set_xp_bar(None);
        assert_eq!(pct(&e), (0.5, false), "cleared");
    }

    /// The gain that causes a level-up comes the line after it. The bar
    /// reading says how much of it the old level still needed, and only the
    /// rest is the new level's: Garrow's 2.683% at 73 left 0.162% on the bar
    /// where the log's own count put none.
    #[test]
    fn a_bar_reading_splits_the_gain_that_crosses_a_level() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have gained a level! Welcome to level 72!",
                "[Tue Jul 28 14:01:00 2026] You gain party experience (with a bonus)! (3.000%)",
            ],
        );
        e.set_xp_bar(Some(97.479));
        assert_eq!(
            e.take_moved_xp_bar(),
            None,
            "set by hand, saved by its caller"
        );
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:05:00 2026] You have gained a level! Welcome to level 73!",
                "[Tue Jul 28 14:05:00 2026] You gain party experience (with a bonus)! (2.683%)",
            ],
        );
        let x = e.snapshot(1).exp;
        assert!(x.calibrated);
        assert!((x.percent - 0.162).abs() < 1e-9, "{}", x.percent);
        e.push_line(
            "[Tue Jul 28 14:06:00 2026] You gain party experience (with a bonus)! (2.225%)",
        );
        assert!((e.snapshot(1).exp.percent - 2.387).abs() < 1e-9);
        let saved = e.take_moved_xp_bar().unwrap().unwrap();
        assert_eq!(saved.level, 73);
        assert!((saved.stated - 0.162).abs() < 1e-9);
        assert_eq!(e.take_moved_xp_bar(), None, "once");
    }

    /// Kills left goes by this level's experience per kill.
    #[test]
    fn kills_left_at_this_levels_rate() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You have gained a level! Welcome to level 30!",
                "[Tue Jul 28 14:01:00 2026] You gain experience! (2.500%)",
                "[Tue Jul 28 14:01:00 2026] You have slain a rat!",
            ],
        );
        assert_eq!(e.snapshot(1).exp.kills_to_next_level, Some(39));
        e.set_xp_bar(Some(95.));
        assert_eq!(e.snapshot(1).exp.kills_to_next_level, Some(2));
    }

    /// Combat text is news, like events: the initial read adds none, and
    /// what follows goes out in the snapshot with its sequence.
    #[test]
    fn only_live_hits_become_combat_text() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 12:00:00 2026] You slash a rat for 30 points of damage."],
        );
        e.set_live(true);
        let snap = e.snapshot(10);
        assert!(snap.combat_text.is_empty());
        assert_eq!(snap.combat_seq, 0);

        e.push_line("[Tue Jul 28 12:01:00 2026] You slash a rat for 45 points of damage.");
        e.push_line("[Tue Jul 28 12:01:01 2026] A rat bites YOU for 4 points of damage.");
        let snap = e.snapshot(10);
        let got: Vec<_> = snap.combat_text.iter().map(|c| (c.seq, c.amount)).collect();
        assert_eq!(got, [(1, 45), (2, 4)]);
        assert_eq!(snap.combat_seq, 2);
    }

    #[test]
    fn only_live_lines_become_events() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 12:00:00 2026] You have entered West Commonlands.",
                "[Tue Jul 28 12:00:05 2026] --You have looted a Stale Bread from a rat's corpse.--",
                "[Tue Jul 28 12:00:06 2026] Taking a screenshot...",
            ],
        );
        e.set_live(true);
        assert!(
            e.take_events().is_empty(),
            "the backlog is history, not news"
        );

        for l in [
            "[Tue Jul 28 12:01:00 2026] You have entered East Commonlands.",
            "[Tue Jul 28 12:01:05 2026] --You have looted a Rusty Dagger from a rat's corpse.--",
            "[Tue Jul 28 12:01:06 2026] Taking a screenshot...",
        ] {
            e.push_line(l);
        }
        let got = e.take_events();
        use norrlog_api::Event;
        assert!(
            matches!(&got[0], Event::ZoneChanged { zone: Some(z), .. } if z == "East Commonlands"),
            "{got:?}"
        );
        match &got[1] {
            Event::Pickup(p) => {
                assert_eq!(p.item, "Rusty Dagger");
                assert!(p.held);
                assert_eq!(p.zone.as_deref(), Some("East Commonlands"));
            }
            other => panic!("expected a pickup, got {other:?}"),
        }
        assert!(matches!(got[2], Event::ScreenshotTaken { .. }), "{got:?}");
        assert_eq!(got.len(), 3);
        assert!(e.take_events().is_empty(), "taken once");
    }

    #[test]
    fn recent_pickups_offer_only_what_you_could_still_photograph() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                // Long before the window: sold, banked or destroyed by now.
                "[Tue Jul 28 12:00:00 2026] --You have looted a Stale Bread from a rat's corpse.--",
                "[Tue Jul 28 14:00:00 2026] --You have looted a Rusty Dagger from a rat's corpse.--",
                // A roll of an item, not the item: its tooltip is its own.
                "[Tue Jul 28 14:00:05 2026] --You have looted a Woven Skull Cap +1 from a rat's corpse.--",
                // Auto-sold on pickup. Still offered: the client writes a
                // clickable item link into chat as it sells, and that link
                // opens the same tooltip.
                "[Tue Jul 28 14:00:10 2026] You looted a Fire Beetle Eye from a fire beetle's corpse and sold it for 2 silver.",
                // In a container, but still yours to inspect.
                "[Tue Jul 28 14:00:15 2026] --You have looted 2 Spider Silk from a spider's corpse.--",
                "[Tue Jul 28 14:30:00 2026] You slash a rat for 10 points of damage.",
            ],
        );
        let since = e.now() - 3600;
        let got = e.recent_pickups(since);
        let names: Vec<&str> = got.iter().map(|p| p.item.as_str()).collect();
        assert!(names.contains(&"Rusty Dagger"), "kept: {names:?}");
        assert!(names.contains(&"Spider Silk"), "stored: {names:?}");
        assert!(
            !names.contains(&"Stale Bread"),
            "outside the window: {names:?}"
        );
        assert!(!names.contains(&"Woven Skull Cap +1"), "graded: {names:?}");
        assert!(
            names.contains(&"Fire Beetle Eye"),
            "sold, not gone: {names:?}"
        );

        // Newest first, and the corpse it came off travels with it.
        assert_eq!(got.first().map(|p| p.item.as_str()), Some("Spider Silk"));
        let dagger = got.iter().find(|p| p.item == "Rusty Dagger").unwrap();
        assert_eq!(dagger.source.as_deref(), Some("a rat"));

        // Fate is a label, not a filter: it says where to point the camera.
        let held = |n: &str| got.iter().find(|p| p.item == n).unwrap().held;
        assert!(held("Rusty Dagger"), "kept, so it is in your bags");
        assert!(held("Spider Silk"), "stored, so it is still yours");
        assert!(
            !held("Fire Beetle Eye"),
            "sold, so the chat link is the way in"
        );
    }

    /// A pickup carries the place you were standing in, which is the half of
    /// "is this a new drop location" the log has to supply.
    #[test]
    fn a_pickup_remembers_the_zone_it_came_from() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 13:00:00 2026] You have entered Befallen.",
                "[Tue Jul 28 13:30:00 2026] --You have looted a Rusty Dagger from a rat's corpse.--",
                // No fight anywhere near this one: a chest, a forage, a ground
                // spawn. The zone line is the only thing that can place it.
                "[Tue Jul 28 14:00:00 2026] You have entered The Permafrost Caverns - Solo.",
                "[Tue Jul 28 14:10:00 2026] --You have looted a Ice Shard from a chest.--",
            ],
        );
        let got = e.recent_pickups(0);
        let zone = |n: &str| {
            got.iter()
                .find(|p| p.item == n)
                .unwrap_or_else(|| panic!("{n} should be a pickup"))
                .zone
                .clone()
        };
        assert_eq!(zone("Rusty Dagger").as_deref(), Some("Befallen"));
        // The place, not the client's label: it is compared against lists of
        // zones written by people who never saw your instance.
        assert_eq!(
            zone("Ice Shard").as_deref(),
            Some("The Permafrost Caverns"),
            "the instance suffix is not part of the place"
        );
        // Before the log ever said where you were, nothing is claimed.
        assert_eq!(e.zone_at(0), None);
    }

    /// One of two dropped being auto-sold still leaves one to photograph.
    #[test]
    fn an_item_kept_once_counts_as_held_even_if_another_was_sold() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You looted a Rusty Dagger from a rat's corpse and sold it for 1 silver.",
                "[Tue Jul 28 14:00:05 2026] --You have looted a Rusty Dagger from a rat's corpse.--",
                "[Tue Jul 28 14:00:10 2026] You slash a rat for 1 points of damage.",
            ],
        );
        let got = e.recent_pickups(e.now() - 3600);
        let d = got
            .iter()
            .find(|p| p.item == "Rusty Dagger")
            .expect("dagger");
        assert_eq!(d.count, 2);
        assert!(d.held, "one of the two is still in your bags");
    }

    #[test]
    fn loot_tally_aggregates_across_encounters() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage.",
                "[Tue Jul 28 14:00:01 2026] You have slain a rat!",
                "[Tue Jul 28 14:00:02 2026] --You have looted a Rat Ear from a rat's corpse.--",
                "[Tue Jul 28 15:00:00 2026] You slash a rat for 10 points of damage.",
                "[Tue Jul 28 15:00:01 2026] You have slain a rat!",
                "[Tue Jul 28 15:00:02 2026] --You have looted a Rat Ear from a rat's corpse.--",
                "[Tue Jul 28 16:00:00 2026] You slash a bat for 10 points of damage.",
            ],
        );
        let tally = e.loot_tally();
        let ear = tally.iter().find(|t| t.item == "Rat Ear").expect("Rat Ear");
        assert_eq!(ear.count, 2);
        assert_eq!(ear.sources, vec!["a rat"]);
    }

    #[test]
    fn loot_tally_is_newest_first_and_a_same_second_tie_goes_by_name() {
        let mut e = engine();
        let mut lines = vec![
            "[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage.".to_string(),
            "[Tue Jul 28 14:00:01 2026] You have slain a rat!".to_string(),
        ];
        // A chest's worth in one second, in no particular order.
        for item in [
            "Silver Ring",
            "Bone Chips",
            "Rusty Dagger",
            "Ale",
            "Moss Snake Skin",
            "Cloth Cap",
        ] {
            lines.push(format!(
                "[Tue Jul 28 14:00:02 2026] --You have looted a {item} from a rat's corpse.--"
            ));
        }
        lines.push(
            "[Tue Jul 28 14:00:09 2026] --You have looted a Rat Ear from a rat's corpse.--".into(),
        );
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        feed(&mut e, &refs);
        let names: Vec<String> = e.loot_tally().into_iter().map(|t| t.item).collect();
        assert_eq!(
            names,
            [
                "Rat Ear",
                "Ale",
                "Bone Chips",
                "Cloth Cap",
                "Moss Snake Skin",
                "Rusty Dagger",
                "Silver Ring"
            ]
        );
    }

    /// The list a client reads (`norrlog_api::EncounterBrief`) is a subset
    /// of what the daemon sends; this is what keeps it one.
    #[test]
    fn an_encounter_summary_reads_as_the_api_list_row() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage.",
                "[Tue Jul 28 14:00:03 2026] You slash a rat for 12 points of damage.",
                "[Tue Jul 28 14:00:04 2026] You have slain a rat!",
                "[Tue Jul 28 14:00:05 2026] --You have looted a Rat Ear from a rat's corpse.--",
                "[Tue Jul 28 15:00:00 2026] You slash a bat for 10 points of damage.",
            ],
        );
        let enc = e.encounters().first().expect("a fight");
        let wire = serde_json::to_value(e.summarise(enc, false)).unwrap();
        let brief: norrlog_api::EncounterBrief =
            serde_json::from_value(wire).expect("decodes as the API type");
        assert_eq!(brief.title, "a rat");
        assert_eq!(brief.your_damage, 22);
        assert_eq!(brief.kills, 1);
        assert_eq!(brief.loot_count, 1);
    }

    #[test]
    fn now_uses_last_log_time_when_not_live() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage."],
        );
        assert_eq!(e.now(), e.snapshot(1).log_time);
        assert!(!e.snapshot(1).live);
    }

    /// The live-session case: the app sits running for a while before play
    /// starts, so the startup calibration is stale by that gap. Once new lines
    /// arrive, `now()` must track them rather than staying pinned to the old
    /// backlog — otherwise buff timers stop counting down between lines.
    #[test]
    fn clock_recalibrates_as_new_lines_arrive() {
        let mut e = engine();
        // Backlog ends well in the past relative to the eventual play session.
        feed(
            &mut e,
            &["[Tue Jul 28 10:00:00 2026] You slash a rat for 10 points of damage."],
        );
        e.set_live(true);
        let stale_offset = e.clock_offset.expect("calibrated at startup");

        // Play begins hours later; the game writes much newer timestamps.
        feed(
            &mut e,
            &["[Tue Jul 28 18:00:00 2026] You slash a giant for 10 points of damage."],
        );
        let fresh_offset = e.clock_offset.expect("recalibrated");
        assert_ne!(
            stale_offset, fresh_offset,
            "offset must follow the log's clock, not stay at the startup value"
        );

        // `now` should sit at the newest line, not behind it, and must never
        // resolve earlier than the last line seen.
        let now = e.now();
        assert!(
            now >= e.last_timestamp,
            "now ({now}) must not precede the newest line ({})",
            e.last_timestamp
        );
        assert!(
            now - e.last_timestamp < 5,
            "now should track the newest line closely, drifted {}s",
            now - e.last_timestamp
        );
    }

    #[test]
    fn going_live_calibrates_the_clock_forward() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage."],
        );
        let before = e.now();
        e.set_live(true);
        // Once calibrated, `now` tracks the wall clock and never runs backwards.
        assert!(e.now() >= before);
        assert!(e.snapshot(1).live);
    }

    /// The whole point of the session view: rates over time actually spent
    /// fighting, not over an evening that was mostly walking.
    #[test]
    fn session_meter_rates_by_combat_time_not_wall_clock() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                // Two ten-second fights, five minutes apart.
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 500 points of damage.",
                "[Tue Jul 28 14:00:10 2026] You slash a giant for 500 points of damage.",
                "[Tue Jul 28 14:00:11 2026] You have slain a giant!",
                "[Tue Jul 28 14:05:00 2026] You slash a rat for 500 points of damage.",
                "[Tue Jul 28 14:05:10 2026] You slash a rat for 500 points of damage.",
                "[Tue Jul 28 14:05:11 2026] You have slain a rat!",
                // A third line closes the second fight.
                "[Tue Jul 28 14:20:00 2026] You have entered Freeport.",
            ],
        );
        let (summary, fights, combat) = e.session_summary(false);
        assert_eq!(fights, 2);
        assert_eq!(summary.your_damage, 2000);
        // Roughly 11 seconds of fighting each, not the five minutes between.
        assert!(
            (20..=30).contains(&combat),
            "combat seconds should cover the fights only, got {combat}"
        );
        assert_eq!(summary.duration, combat);
        let expected = 2000.0 / combat as f64;
        assert!(
            (summary.your_dps - expected).abs() < 1.0,
            "dps {} should be near {expected}",
            summary.your_dps
        );
        // The meter rows must agree with the headline.
        let you = summary.meter.iter().find(|r| r.is_you).expect("your row");
        assert!((you.dps - summary.your_dps).abs() < 1.0);
    }

    /// Merging must add fights together rather than let the last one win.
    #[test]
    fn session_meter_sums_every_fight() {
        let mut e = engine();
        feed(
            &mut e,
            &[
                "[Tue Jul 28 14:00:00 2026] You slash a giant for 100 points of damage.",
                "[Tue Jul 28 14:00:01 2026] A giant hits YOU for 30 points of damage.",
                "[Tue Jul 28 14:00:02 2026] You have slain a giant!",
                "[Tue Jul 28 14:10:00 2026] You slash a giant for 400 points of damage.",
                "[Tue Jul 28 14:10:01 2026] A giant hits YOU for 70 points of damage.",
            ],
        );
        let (summary, fights, _) = e.session_summary(false);
        // One closed fight plus the one still open.
        assert_eq!(fights, 2);
        assert_eq!(summary.your_damage, 500);
        assert_eq!(summary.your_damage_taken, 100);
        // The giant is one actor across both fights, not two rows.
        let giants = summary
            .meter
            .iter()
            .filter(|r| r.name.contains("giant"))
            .count();
        assert_eq!(giants, 1);
    }

    fn contains_rule(id: &str, text: &str) -> AlertRule {
        AlertRule {
            id: id.to_string(),
            name: id.to_string(),
            enabled: true,
            trigger: norrlog_core::alert::Trigger::Contains {
                text: text.to_string(),
            },
            sound: norrlog_core::alert::Sound::Chime,
            speak: false,
            say: None,
            cooldown: 0,
            timer: 0,
            group: Vec::new(),
            error: None,
        }
    }

    /// Reading the backlog must not set off every rule the player owns. This
    /// is the difference between opening the app and being shouted at.
    #[test]
    fn the_backlog_fires_nothing_and_live_lines_do() {
        let mut e = engine();
        e.set_alert_rules(vec![contains_rule("r1", "hits YOU")]);
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] A giant hits YOU for 90 points of damage."],
        );
        assert!(e.snapshot(1).alerts.is_empty(), "backlog must be silent");

        e.set_live(true);
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:05 2026] A giant hits YOU for 95 points of damage."],
        );
        let s = e.snapshot(1);
        assert_eq!(s.alerts.len(), 1);
        assert_eq!(s.alerts[0].rule_id, "r1");
        assert_eq!(s.alert_seq, 1);
    }

    /// A charm break is a spell fading plus a creature the tracker knew was
    /// yours. Neither half is enough, so this rides on a signal rather than on
    /// text — and it must still reach the snapshot.
    #[test]
    fn charm_break_raises_its_signal() {
        let mut e = engine();
        e.set_alert_rules(vec![AlertRule {
            trigger: norrlog_core::alert::Trigger::Signal {
                kind: norrlog_core::alert::SignalKind::CharmResisted,
                name: None,
            },
            ..contains_rule("charm", "unused")
        }]);
        e.set_live(true);
        // Charm immunity names nobody; the engine supplies the target from the
        // charm it was last attempting.
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] This NPC cannot be charmed."],
        );
        let s = e.snapshot(1);
        assert_eq!(s.alerts.len(), 1, "charm failure should raise an alert");
        assert!(s.alerts[0].detail.contains("immune"));
    }

    /// The lines feed is what the "alert me about this" button reads, so it
    /// must hold live lines only — and without the timestamp prefix.
    #[test]
    fn recent_lines_start_at_go_live() {
        let mut e = engine();
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:00 2026] You slash a rat for 10 points of damage."],
        );
        assert!(e.lines_since(0).is_empty(), "backlog is not recent");
        e.set_live(true);
        feed(
            &mut e,
            &["[Tue Jul 28 14:00:01 2026] You slash a rat for 12 points of damage."],
        );
        let lines = e.lines_since(0);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "You slash a rat for 12 points of damage.");
        // Asking again with the sequence just seen returns nothing, so polling
        // a quiet log costs nothing.
        assert!(e.lines_since(lines[0].seq).is_empty());
    }
}

#[cfg(test)]
mod screenshot_notice_tests {
    use super::*;
    use norrlog_core::spell::SpellDb;

    fn engine() -> Engine {
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        e.set_live(true);
        e
    }

    const SHOT: &str = "[Fri Sep 04 14:18:33 2026] Taking a screenshot...";

    fn shots(e: &mut Engine) -> usize {
        e.take_events()
            .iter()
            .filter(|ev| matches!(ev, norrlog_api::Event::ScreenshotTaken { .. }))
            .count()
    }

    #[test]
    fn the_client_saying_it_took_a_picture_is_an_event() {
        let mut e = engine();
        e.push_line(SHOT);
        assert_eq!(shots(&mut e), 1);
    }

    #[test]
    fn a_shot_taken_before_we_caught_up_is_not_announced() {
        // The backlog is history: announcing it would have the collector
        // read every window photographed since the log began.
        let mut e = Engine::new("Tharn".to_string(), SpellDb::empty());
        e.push_line(SHOT);
        assert_eq!(shots(&mut e), 0, "a backlog shot was announced");
    }

    #[test]
    fn an_ordinary_line_is_not_a_screenshot() {
        let mut e = engine();
        e.push_line("[Fri Sep 04 14:18:33 2026] You have entered Freeport.");
        // The phrase in somebody's mouth is not the client announcing a file.
        e.push_line("[Fri Sep 04 14:18:34 2026] Tharn tells you, 'Taking a screenshot...'");
        e.push_line("[Fri Sep 04 14:18:35 2026] You say, 'Taking a screenshot...");
        assert_eq!(shots(&mut e), 0, "a chat line was read as a shot");
    }
}
