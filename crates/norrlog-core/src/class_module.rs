//! Class modules: what a class needs watched, preset.
//!
//! A monk cares whether Drunken Monkey Style is up and when Five Point Palm
//! comes back; a bard cares which song in the melody drops next. None of that
//! is new information — the buff timers and the log already hold it — but
//! finding it among every buff in the group is the problem. A module is the
//! short list for one class: buffs to keep up, abilities to time, presets for
//! the alert rules, and a panel of whatever else that class looks at.
//!
//! The lists are data, in `assets/class-modules/<class>.json`, built from
//! what the abilities are actually called in logs. They name abilities
//! without their rank ("Wheel of Fists", not "Wheel of Fists XII"), because
//! the rank changes as a character trains and the log spells the same
//! ability both ways: "You activate Wind of Malaise IX" is followed by "You
//! can use the ability Wind of Malaise again in ...".
//!
//! # Where the timers come from
//!
//! [`Cooldowns`] reads three lines:
//!
//! - "You activate X." and "You begin casting X." start a use.
//! - "You can use the ability X again in 0 minute(s) 12 seconds." states
//!   when it comes back, exactly. The client writes it each time an ability
//!   is pressed early, which with a key held down is often.
//!
//! A discipline's recast is in the spell file, so it is known from the first
//! use. An AA's is not: the spell an AA casts carries a recast of 0, and the
//! AA's own timer is held by the server. Either is learnt as the gap between
//! a use and the first "again in" after it, and from then on a use alone is
//! enough to time it. The learnt figure wins over the spell file's, which
//! knows nothing of the AAs that shorten a recast: a monk's Wheel of Fists is
//! 30 seconds in the file and comes back sooner in play.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::alert::AlertRule;
use crate::class::Class;

/// A buff the class keeps up.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchBuff {
    /// The buff without its rank. Matched against the start of a buff's
    /// name, so "Selo's" stands for each of Selo's songs.
    pub name: String,
    /// Show it as a warning when it is not up.
    #[serde(default)]
    pub warn: bool,
    /// Something worth knowing about it, such as what it does not stack
    /// with; shown under the buffs.
    #[serde(default)]
    pub note: Option<String>,
    /// Other buffs in the same line, which take its place: another rogue's
    /// Thief's Sight for your Thief's Vision. The chip shows whichever is up,
    /// by its own name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
}

/// One place on the panel that holds whichever of several buffs is running:
/// a monk runs one discipline at a time, a rogue one poison.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Slot {
    pub label: String,
    pub any_of: Vec<String>,
    /// What to say when none of them is.
    #[serde(default)]
    pub empty: String,
}

/// An ability to time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchCooldown {
    pub name: String,
    /// "rotation", "burn", "defence", ...: how the panel groups them.
    #[serde(default)]
    pub group: String,
    /// Other abilities in the same line, the upgrades that replace it at
    /// higher levels ("Assault" for Mayhem): using any of them times this
    /// row. Without the rank, like `name`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
}

/// A class's preset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassModule {
    pub class: Class,
    /// One line on what the module watches.
    pub about: String,
    #[serde(default)]
    pub buffs: Vec<WatchBuff>,
    #[serde(default)]
    pub slots: Vec<Slot>,
    #[serde(default)]
    pub cooldowns: Vec<WatchCooldown>,
    /// Alert rules offered with the module, off until the player takes them.
    #[serde(default)]
    pub alerts: Vec<AlertRule>,
    /// The class's own panel: "melody", "backstab", "on_targets".
    #[serde(default)]
    pub panel: Option<String>,
}

const MODULES: [&str; 4] = [
    include_str!("../assets/class-modules/monk.json"),
    include_str!("../assets/class-modules/bard.json"),
    include_str!("../assets/class-modules/rogue.json"),
    include_str!("../assets/class-modules/shaman.json"),
];

/// Every class that has a module.
pub fn all() -> Vec<ClassModule> {
    MODULES
        .iter()
        .map(|s| serde_json::from_str(s).expect("a bundled class module parses"))
        .collect()
}

/// The module for `class`, when it has one.
pub fn for_class(class: Class) -> Option<ClassModule> {
    all().into_iter().find(|m| m.class == class)
}

/// An effect another class puts on you that is worth timing whatever your
/// own class: a bard's epic, a shaman's. Each is an item click with a recast
/// the spell file does not hold (it is the item's), so it is written here:
/// in the logs, one caster's casts of either come 180 seconds apart.
#[derive(Debug, Clone, Copy)]
pub struct External {
    /// The spell, as it is cast and as it lands.
    pub name: &'static str,
    /// What it is called at the table.
    pub label: &'static str,
    /// Seconds until the caster can click it again.
    pub recast: i64,
}

pub const EXTERNALS: &[External] = &[
    External {
        name: "Spirit of Vesagran",
        label: "Bard epic",
        recast: 180,
    },
    External {
        name: "Prophet's Gift of the Ruchu",
        label: "Shaman epic",
        recast: 180,
    },
];

/// How long after a cast its caster is still counted on: past this, a bard
/// who has not clicked again has probably gone, and "next in" would be a
/// promise nobody is keeping.
pub const EXTERNAL_STALE: i64 = 600;

/// The last cast of each [`EXTERNALS`] effect seen, and by whom.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default)]
pub struct ExternalCasts {
    #[serde(deserialize_with = "crate::statics::key_map")]
    last: HashMap<&'static str, (i64, String)>,
}

impl ExternalCasts {
    /// "Orrin begins casting Spirit of Vesagran."
    pub fn on_cast(&mut self, at: i64, caster: &str, spell: &str) {
        let key = ability_key(spell);
        if let Some(x) = EXTERNALS.iter().find(|x| ability_key(x.name) == key) {
            self.last.insert(x.name, (at, caster.to_string()));
        }
    }

    /// The last cast of `name`, and its caster.
    pub fn last(&self, name: &str) -> Option<(i64, &str)> {
        self.last.get(name).map(|(t, c)| (*t, c.as_str()))
    }
}

/// An ability's name with its rank taken off, lowercased: "Wheel of Fists
/// XII", "Uncia's Fang Rk. II" and "Wind of Malaise" become "wheel of fists",
/// "uncia's fang" and "wind of malaise".
///
/// A rank is a trailing upper-case Roman numeral or number, after an
/// optional "Rk. II". Judged before lowercasing, so a word that happens to
/// be spelt with those letters ("Vivid") is not taken for one.
pub fn ability_key(name: &str) -> String {
    let mut s = name.trim().trim_end_matches('.').trim_end();
    for rk in [" Rk. III", " Rk. II", " Rk.III", " Rk.II"] {
        if let Some(head) = s.strip_suffix(rk) {
            s = head.trim_end();
            break;
        }
    }
    if let Some((head, last)) = s.rsplit_once(' ') {
        let roman = last
            .chars()
            .all(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C' | 'D' | 'M'));
        let number = last.chars().all(|c| c.is_ascii_digit());
        if !head.trim().is_empty() && !last.is_empty() && (roman || number) {
            s = head.trim_end();
        }
    }
    s.to_lowercase()
}

/// The key an ability is timed under: [`ability_key`], with an upgrade
/// folded onto the line it belongs to (a module's `also`), so "Assault X"
/// and "Mayhem" share one timer.
pub fn line_key(name: &str) -> String {
    static LINES: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    let key = ability_key(name);
    LINES
        .get_or_init(|| {
            all()
                .iter()
                .flat_map(|m| &m.cooldowns)
                .flat_map(|c| {
                    let line = ability_key(&c.name);
                    c.also.iter().map(move |a| (ability_key(a), line.clone()))
                })
                .collect()
        })
        .get(&key)
        .cloned()
        .unwrap_or(key)
}

/// Whether a buff called `buff` is the watched `name`: the same ability at
/// any rank, or for a name that is only a prefix ("Selo's"), anything that
/// starts with it.
pub fn buff_matches(name: &str, buff: &str) -> bool {
    let (want, have) = (ability_key(name), ability_key(buff));
    have == want || have.starts_with(&format!("{want} ")) || {
        // "Selo's" against "selo's accelerando": a possessive prefix.
        want.ends_with("'s") && have.starts_with(&want)
    }
}

/// When a timer comes back.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default)]
struct Track {
    /// The ability last used on it, as written, rank and all.
    name: String,
    used: Option<i64>,
    ready: Option<i64>,
    /// The recast of that use.
    recast: Option<i64>,
    /// The recast has been learnt from this use already.
    learnt_this_use: bool,
    /// Ready has been announced since the last use.
    announced: bool,
}

/// What the panel shows for one ability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CooldownState {
    pub name: String,
    /// Seconds until it is back: 0 when ready, `None` when the log has not
    /// said and the recast is not known.
    pub ready_in: Option<i64>,
    pub recast: Option<i64>,
    /// Seconds since you last used it.
    pub used_ago: Option<i64>,
    /// The game's reuse timer this ability shares, from the spell file:
    /// everything on one timer comes back together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer: Option<u32>,
}

/// Your abilities' timers, keyed by [`ability_key`].
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default)]
pub struct Cooldowns {
    /// Keyed by [`Cooldowns::key`]: the timer, or the ability's line.
    tracks: HashMap<String, Track>,
    /// The reuse timer of each ability the class being played has, by
    /// [`ability_key`], from the spell file. See [`Cooldowns::set_timers`].
    timers: HashMap<String, u32>,
    /// Recasts learnt from the server's word, by [`ability_key`]. A learnt
    /// one wins: AAs shorten recasts, and the spell file only knows the
    /// unshortened figure. Per ability, not per timer: two abilities on one
    /// timer can have different recasts (Assault 30 s, Dagger-Throw 12 s).
    learnt: HashMap<String, i64>,
}

/// How late a "ready" may still be announced.
pub const READY_GRACE: i64 = 10;

/// The longest recast that is believed. An "again in" line long after a use
/// the log missed would otherwise teach a recast of hours.
const MAX_RECAST: i64 = 3 * 3600;

impl Cooldowns {
    pub fn new() -> Self {
        Self::default()
    }

    /// The reuse timer of every ability the class being played has, by
    /// [`ability_key`]. Abilities on one timer then share one track, whatever
    /// their names: a later rank, an upgrade, or another line the game locks
    /// with it. Tracks made before are moved onto their timers.
    pub fn set_timers(&mut self, timers: HashMap<String, u32>) {
        self.timers = timers;
        let old = std::mem::take(&mut self.tracks);
        for (_, t) in old {
            let k = self.key(&t.name);
            match self.tracks.get(&k) {
                Some(have) if have.used >= t.used => {}
                _ => {
                    self.tracks.insert(k, t);
                }
            }
        }
    }

    /// The reuse timer `name` is on, when the spell file says.
    pub fn timer_of(&self, name: &str) -> Option<u32> {
        self.timers.get(&ability_key(name)).copied()
    }

    /// What a track is kept under: the timer, else the ability's line.
    fn key(&self, name: &str) -> String {
        match self.timer_of(name) {
            Some(t) => format!("#{t}"),
            None => line_key(name),
        }
    }

    /// Every timer used, as (timer, last ability on it), for the rows a
    /// module does not list.
    pub fn used_timers(&self) -> Vec<(u32, String)> {
        let mut out: Vec<(u32, String)> = self
            .tracks
            .iter()
            .filter(|(_, t)| t.used.is_some())
            .filter_map(|(k, t)| Some((k.strip_prefix('#')?.parse().ok()?, t.name.clone())))
            .collect();
        out.sort();
        out
    }

    /// You used `name` at `at`. `spell_recast` is the spell file's recast,
    /// when it has one.
    pub fn used(&mut self, at: i64, name: &str, spell_recast: Option<i64>) {
        let recast = self
            .learnt
            .get(&ability_key(name))
            .copied()
            .or(spell_recast.filter(|&r| r > 0));
        let t = self.track(name);
        t.used = Some(at);
        t.learnt_this_use = false;
        t.announced = false;
        t.recast = recast;
        t.ready = t.recast.map(|r| at + r);
    }

    /// The client said `name` is back in `remaining` seconds.
    pub fn reported(&mut self, at: i64, name: &str, remaining: i64) {
        let k = self.key(name);
        // A reminder about another ability on the timer says when the timer
        // is back, not how long that ability's recast is.
        let same = self
            .tracks
            .get(&k)
            .is_none_or(|t| t.name.is_empty() || ability_key(&t.name) == ability_key(name));
        let t = self.tracks.entry(k).or_default();
        if t.name.is_empty() {
            t.name = name.trim().trim_end_matches('.').to_string();
        }
        let ready = at + remaining;
        t.ready = Some(ready);
        if remaining > 0 {
            t.announced = false;
        }
        let learn = t.used.filter(|&used| {
            same && !t.learnt_this_use && ready > used && ready - used <= MAX_RECAST
        });
        if let Some(used) = learn {
            t.recast = Some(ready - used);
            t.learnt_this_use = true;
            let k = ability_key(&t.name);
            self.learnt.insert(k, ready - used);
        }
    }

    pub fn state(&self, name: &str, now: i64) -> CooldownState {
        let t = self.tracks.get(&self.key(name));
        CooldownState {
            timer: self.timer_of(name),
            name: t
                .map(|t| t.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| name.to_string()),
            ready_in: t.and_then(|t| t.ready).map(|r| (r - now).max(0)),
            recast: t.and_then(|t| t.recast),
            used_ago: t.and_then(|t| t.used).map(|u| (now - u).max(0)),
        }
    }

    /// The abilities among `names` that have come back since they were last
    /// used, each once. One that came back more than [`READY_GRACE`] ago is
    /// marked announced without being returned: catching up on a log, or
    /// waking from a quiet spell, is not the moment it became ready.
    pub fn newly_ready(&mut self, now: i64, names: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for n in names {
            let k = self.key(n);
            let Some(t) = self.tracks.get_mut(&k) else {
                continue;
            };
            let Some(ready) = t.ready.filter(|&r| r <= now) else {
                continue;
            };
            if !t.announced {
                t.announced = true;
                if now - ready <= READY_GRACE {
                    out.push(t.name.clone());
                }
            }
        }
        out
    }

    fn track(&mut self, name: &str) -> &mut Track {
        let k = self.key(name);
        let t = self.tracks.entry(k).or_default();
        t.name = name.trim().trim_end_matches('.').to_string();
        t
    }
}

/// A song you sang, for the bard's melody.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongState {
    pub name: String,
    pub sung_ago: i64,
    /// Seconds until it drops, from the song's duration at your level.
    pub left: Option<i64>,
}

/// The songs you have sung, newest use of each.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default)]
pub struct Melody {
    sung: Vec<(String, i64, Option<i64>)>,
}

/// How far back a song still counts as part of the melody.
pub const MELODY_WINDOW: i64 = 60;

impl Melody {
    /// You began singing `name` at `at`; it lasts `duration` seconds.
    pub fn sang(&mut self, at: i64, name: &str, duration: Option<i64>) {
        let key = ability_key(name);
        self.sung.retain(|(n, ..)| ability_key(n) != key);
        self.sung.push((name.to_string(), at, duration));
        self.sung.retain(|(_, t, _)| at - t <= MELODY_WINDOW * 5);
    }

    /// The melody as of `now`: the songs sung in the last minute, in the
    /// order they were last sung.
    pub fn state(&self, now: i64) -> Vec<SongState> {
        self.sung
            .iter()
            .filter(|(_, t, _)| now - t <= MELODY_WINDOW)
            .map(|(name, t, d)| SongState {
                name: name.clone(),
                sung_ago: (now - t).max(0),
                left: d.map(|d| (t + d - now).max(0)),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_module_parses_and_names_its_class() {
        let all = all();
        let classes: Vec<_> = all.iter().map(|m| m.class).collect();
        assert_eq!(
            classes,
            [Class::Monk, Class::Bard, Class::Rogue, Class::Shaman]
        );
        for m in &all {
            assert!(!m.cooldowns.is_empty(), "{:?}", m.class);
            for a in &m.alerts {
                assert!(a.id.starts_with("class-"), "{}", a.id);
            }
        }
        assert!(for_class(Class::Wizard).is_none());
    }

    /// With the spell file's timers, abilities on one timer share a track
    /// whatever their names, each keeps its own recast, and a reminder about
    /// one does not teach another's.
    #[test]
    fn abilities_on_one_timer_share_it() {
        let mut c = Cooldowns::new();
        c.used(0, "Assault X Rk. II", Some(30));
        c.set_timers(HashMap::from([
            ("assault".to_string(), 9),
            ("vigorous dagger-throw".to_string(), 9),
            ("mayhem".to_string(), 9),
        ]));
        // The track made before the timers were known moved onto timer 9.
        let s = c.state("Mayhem", 10);
        assert_eq!((s.ready_in, s.timer), (Some(20), Some(9)));
        // A Dagger-Throw reminder says when timer 9 is back, and teaches
        // nothing about Assault's recast or its own.
        c.reported(10, "Vigorous Dagger-Throw X", 20);
        assert_eq!(c.state("Mayhem", 10).name, "Assault X Rk. II");
        c.used(100, "Vigorous Dagger-Throw X", Some(12));
        assert_eq!(c.state("Mayhem", 100).ready_in, Some(12));
        assert_eq!(c.state("Mayhem", 100).name, "Vigorous Dagger-Throw X");
        // The server's word on Assault's own recast is learnt for Assault.
        c.used(200, "Assault X Rk. II", Some(30));
        c.reported(201, "Assault X Rk. II", 24);
        c.used(300, "Vigorous Dagger-Throw X", Some(12));
        assert_eq!(c.state("Mayhem", 300).recast, Some(12));
        c.used(400, "Assault X Rk. II", Some(30));
        assert_eq!(c.state("Mayhem", 400).recast, Some(25));
        assert_eq!(c.used_timers(), vec![(9, "Assault X Rk. II".to_string())]);
    }

    /// A rogue's upgrades time the row of the line they replace, and Veiled
    /// Blade, the same line as Obfuscated Blade, has no row of its own.
    #[test]
    fn an_upgrade_times_the_line_it_replaces() {
        assert_eq!(line_key("Assault X"), "mayhem");
        assert_eq!(line_key("Misdirection IX"), "trickery");
        assert_eq!(line_key("Holdout Blade VII"), "obfuscated blade");
        assert_eq!(line_key("Veiled Blade"), "obfuscated blade");
        assert_eq!(line_key("Carve"), "carve");
        // Timer 18, and timer 12.
        assert_eq!(line_key("Jugular Slash XI Rk. III"), "jugular hew");
        assert_eq!(line_key("Jugular Cut"), "jugular hew");
        assert_eq!(line_key("Invidious Puncture"), "vindictive puncture");
        // Timer 21, the alliance: one row however far up the line.
        assert_eq!(
            line_key("Poisonous Covariance Rk. III"),
            "poisonous alliance"
        );
        assert_eq!(line_key("Poisonous Pact"), "poisonous alliance");
        // Timer 15: one row for the three.
        assert_eq!(line_key("Crinotoxin Discipline"), "visaphen discipline");
        assert_eq!(
            line_key("Chelicerae Discipline Rk. II"),
            "visaphen discipline"
        );
        assert_eq!(
            line_key("Visaphen Discipline Rk. II"),
            "visaphen discipline"
        );
        let mut c = Cooldowns::new();
        c.used(100, "Assault X", Some(30));
        let s = c.state("Mayhem", 110);
        assert_eq!((s.name.as_str(), s.ready_in), ("Assault X", Some(20)));
        c.reported(112, "Assault X", 5);
        assert_eq!(c.state("Mayhem", 112).ready_in, Some(5));
        assert_eq!(c.newly_ready(118, &["Mayhem".into()]), vec!["Assault X"]);
        let rogue = for_class(Class::Rogue).unwrap();
        assert!(!rogue.cooldowns.iter().any(|c| c.name == "Veiled Blade"));
    }

    #[test]
    fn a_rank_is_not_part_of_the_name() {
        assert_eq!(ability_key("Wheel of Fists XII"), "wheel of fists");
        assert_eq!(ability_key("Uncia's Fang Rk. II"), "uncia's fang");
        assert_eq!(
            ability_key("Curse of Seventeen Facets Rk. II."),
            "curse of seventeen facets"
        );
        assert_eq!(ability_key("Wind of Malaise"), "wind of malaise");
        assert_eq!(ability_key("Dichotomic Form 1"), "dichotomic form");
        // Lower case is a word, not a rank.
        assert_eq!(ability_key("Eyes Vivid"), "eyes vivid");
        assert_eq!(ability_key("Five Point Palm"), "five point palm");
    }

    #[test]
    fn a_watched_buff_matches_any_rank_and_a_prefix() {
        assert!(buff_matches("Zan Fi's Whistle", "Zan Fi's Whistle XXVI"));
        assert!(buff_matches("Selo's", "Selo's Accelerando"));
        assert!(buff_matches("Swift Reflexes", "Swift Reflexes Effect"));
        assert!(!buff_matches("Fierce Eye", "Fiercer Eyes"));
        assert!(!buff_matches("Quick Time", "Quickening"));
    }

    /// An AA's spell carries no recast: the first "again in" after a use
    /// teaches it, and the next use is timed from that alone.
    #[test]
    fn an_aa_recast_is_learnt_from_the_first_reminder_after_a_use() {
        let mut c = Cooldowns::new();
        c.used(100, "Zan Fi's Whistle", None);
        assert_eq!(c.state("Zan Fi's Whistle", 101).ready_in, None);
        c.reported(102, "Zan Fi's Whistle", 178);
        let s = c.state("zan fi's whistle", 110);
        assert_eq!((s.ready_in, s.recast), (Some(170), Some(180)));
        // A later reminder in the same use does not relearn it.
        c.reported(200, "Zan Fi's Whistle", 70);
        assert_eq!(c.state("Zan Fi's Whistle", 200).recast, Some(180));
        c.used(1000, "Zan Fi's Whistle", None);
        assert_eq!(c.state("Zan Fi's Whistle", 1030).ready_in, Some(150));
    }

    /// The spell file times the first use; the server's word, shortened by
    /// AAs, times every use after.
    #[test]
    fn a_discipline_is_timed_from_the_spell_file_until_the_server_says_otherwise() {
        let mut c = Cooldowns::new();
        c.used(0, "Wheel of Fists XII", Some(30));
        assert_eq!(c.state("Wheel of Fists", 10).ready_in, Some(20));
        c.reported(2, "Wheel of Fists XII", 16);
        let s = c.state("Wheel of Fists", 10);
        assert_eq!((s.ready_in, s.recast), (Some(8), Some(18)));
        c.used(100, "Wheel of Fists XII", Some(30));
        assert_eq!(c.state("Wheel of Fists", 100).ready_in, Some(18));
    }

    #[test]
    fn ready_is_announced_once_per_use() {
        let mut c = Cooldowns::new();
        let names = vec!["Five Point Palm".to_string()];
        c.used(0, "Five Point Palm", Some(30));
        assert!(c.newly_ready(10, &names).is_empty());
        assert_eq!(c.newly_ready(30, &names), ["Five Point Palm"]);
        assert!(c.newly_ready(31, &names).is_empty());
        c.used(40, "Five Point Palm", Some(30));
        assert_eq!(c.newly_ready(70, &names), ["Five Point Palm"]);
        // Long since ready by the time anyone looked: not news.
        c.used(100, "Five Point Palm", Some(30));
        assert!(c.newly_ready(500, &names).is_empty());
        assert!(c.newly_ready(501, &names).is_empty());
    }

    #[test]
    fn a_reminder_with_no_use_seen_teaches_nothing() {
        let mut c = Cooldowns::new();
        c.reported(50, "Trickery", 20);
        let s = c.state("Trickery", 50);
        assert_eq!((s.ready_in, s.recast, s.used_ago), (Some(20), None, None));
    }

    #[test]
    fn the_melody_keeps_the_last_minute_newest_last() {
        let mut m = Melody::default();
        m.sang(0, "Aria of Kenburk", Some(12));
        m.sang(3, "War March of the Burning Host", Some(18));
        m.sang(6, "Aria of Kenburk", Some(12));
        let s = m.state(10);
        let names: Vec<_> = s.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["War March of the Burning Host", "Aria of Kenburk"]);
        assert_eq!(s[1].left, Some(8));
        assert!(m.state(200).is_empty());
    }
}
