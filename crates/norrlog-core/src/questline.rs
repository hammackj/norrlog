//! Quest lines: a long quest written down as a tree, and ticked off from the
//! log.
//!
//! # Why a tree
//!
//! The Artisan's Prize is months of work: every tradeskill to 300, a trophy
//! per skill, three earlier quests whose rewards are combined at the end, and
//! nine supply tasks of five combines each. The Earring of the Solstice alone
//! is nine items made from about a hundred parts, many of them made in turn.
//! Written down, that is a tree: a step, the items it needs, what each item is
//! made of. The definition is hand-written from the guides (see the `source`
//! of each quest line) and shipped in `assets/questlines`.
//!
//! # What ticks a line
//!
//! Nothing in the log says "step 3 done". What it does say:
//!
//! - an item entered your bags: looted, foraged, bought, or made;
//! - an item went into a combine, or to an NPC in a trade;
//! - a skill went up, and to what;
//! - an achievement was completed, which for the tradeskills names the level
//!   ("Baking (250)");
//! - a task was assigned or updated.
//!
//! An inventory dump (`/outputfile inventory`) adds what you are holding now.
//! What none of those can show, the player ticks by hand.
//!
//! # Counting the same item twice
//!
//! Celestial Essence appears fifteen times in the Solstice tree. Three in
//! the bags should tick three of them, not all fifteen, so the items you have
//! are a pool handed out in the tree's order. An item that has been made, or
//! is held, also stands for everything it was made from: a Blessed Sickle
//! Blade in the bags means its Sheet Metal, gem, mold and the rest are done
//! without spending any of the pool on them. A tool comes back from the
//! combine, so one Smithy Hammer ticks every line that names one.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

fn one() -> u32 {
    1
}

/// How an item is made.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Make {
    /// The tradeskill, as the guide names it ("Brewing", "Smithing"). Empty
    /// when the guide does not say.
    #[serde(default)]
    pub skill: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trivial: Option<u32>,
    /// The container, when it matters ("Mixing Bowl", "Glaze Mortar").
    #[serde(default, rename = "in", skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    /// How many one combine makes.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub makes: u32,
}

fn is_one(n: &u32) -> bool {
    *n == 1
}

/// One line of a quest line. Which fields are set says what it is: a heading
/// with parts, an item, a skill level, an achievement, or a quest line
/// included whole.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Node {
    /// A heading: a step, or a group of items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// An item to have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default = "one")]
    pub count: u32,
    /// A skill to reach: `skill` at `level`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
    /// Done when this achievement is completed. On a heading, it finishes
    /// the whole heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub achievement: Option<String>,
    /// A heading finished when this item has been had or made: a supply
    /// task by its seal, a combine by what it makes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reward: Option<String>,
    /// Items that exist only once this is done, any of which finishes it
    /// too: an item that becomes the next one, such as a cloak replaced by
    /// its next tier, is gone from the bags once the quest has moved on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub later: Vec<String>,
    /// The task window's name for it, shown as taken or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// A creature to kill: done when the log shows it die in your fight,
    /// `count` times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill: Option<String>,
    /// A line the game writes only once this is done, such as the Seer's
    /// "Your soul has formed a bond with the Plane of Time." Matched as a
    /// piece of any line, case and all. On a heading it finishes the
    /// heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<String>,
    /// Another quest line, by id, in place of this node's parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub make: Option<Make>,
    /// Where it comes from when not made: buy, forage, drop, ground, cast,
    /// quest, player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get: Option<String>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// Who drops, sells or casts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Handed back by the combine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tool: bool,
    /// Any one of the parts will do.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any: bool,
    /// This many of the parts will do: "three of the six achievements".
    #[serde(default, skip_serializing_if = "is_zero")]
    pub need: u32,
    /// The title of an earlier heading beside this one whose being done
    /// finishes this one too: what a supply task's turn-ins are made from
    /// stops being asked for once they are made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serves: Option<String>,
    /// Not needed for the quest: shown, never counted against it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Node>,
}

impl Node {
    fn label(&self) -> String {
        if let Some(t) = &self.title {
            return t.clone();
        }
        if let Some(i) = &self.item {
            return i.clone();
        }
        if let (Some(s), Some(l)) = (&self.skill, self.level) {
            return format!("{s} {l}");
        }
        if let Some(a) = &self.achievement {
            return a.clone();
        }
        if let Some(k) = &self.kill {
            return format!("Kill {k}");
        }
        if let Some(h) = &self.heard {
            return h.clone();
        }
        self.include.clone().unwrap_or_default()
    }
}

/// A quest line as shipped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Questline {
    pub id: String,
    pub name: String,
    pub about: String,
    /// The guide it was written from.
    pub source: String,
    /// The games it exists in; empty for every game. The Artisan's Prize
    /// and the Planes of Power are live EverQuest's: Legends has neither.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub games: Vec<crate::game::Game>,
    pub parts: Vec<Node>,
}

impl Questline {
    pub fn for_game(&self, game: crate::game::Game) -> bool {
        self.games.is_empty() || self.games.contains(&game)
    }
}

/// The shipped quest lines a game has.
pub fn shipped_for(game: crate::game::Game) -> Vec<&'static Questline> {
    shipped().iter().filter(|q| q.for_game(game)).collect()
}

const SHIPPED: &[&str] = &[
    include_str!("../assets/questlines/artisans-prize.json"),
    include_str!("../assets/questlines/earring-of-the-solstice.json"),
    include_str!("../assets/questlines/planar-progression.json"),
    include_str!("../assets/questlines/aid-grimel.json"),
    include_str!("../assets/questlines/erons-jewelry.json"),
    include_str!("../assets/questlines/fishermans-companion.json"),
    include_str!("../assets/questlines/hargar-fishing-pail.json"),
    include_str!("../assets/questlines/adventurers-stone.json"),
    include_str!("../assets/questlines/cloak-of-fortune.json"),
    include_str!("../assets/questlines/mask-of-the-vortex.json"),
    include_str!("../assets/questlines/rallos-zek-earring.json"),
];

/// The quest lines that come with the app.
pub fn shipped() -> &'static [Questline] {
    static ALL: std::sync::OnceLock<Vec<Questline>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        SHIPPED
            .iter()
            .map(|j| serde_json::from_str(j).expect("a shipped quest line parses"))
            .collect()
    })
}

/// What the log has said that a quest line can use. One character's: the
/// daemon follows one log.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Evidence {
    /// Best value seen, by [`skill_key`].
    pub skills: HashMap<String, u32>,
    /// Lowercased.
    pub achievements: HashSet<String>,
    /// Items into the bags (looted, foraged, bought, made, caught), by
    /// [`item_key`]. Like everything item-shaped here, only items a quest
    /// line names are kept.
    pub got: HashMap<String, u64>,
    pub made: HashMap<String, u64>,
    /// Used up in combines.
    pub used: HashMap<String, u64>,
    /// Handed to an NPC in a completed trade.
    pub gave: HashMap<String, u64>,
    /// Every move in and out of the bags, with its time: what an inventory
    /// dump is brought up to date with.
    pub moves: HashMap<String, Vec<(i64, i64)>>,
    /// Keep every item, not only those the shipped lines name: for a quest
    /// line written on the spot, as the tests do.
    #[serde(skip)]
    pub keep_all: bool,
    /// Task name, lowercased, to updates seen since it was assigned.
    pub tasks: HashMap<String, u32>,
    /// Kills of the creatures a quest line names, by [`kill_key`].
    pub kills: HashMap<String, u32>,
    /// The confirmation lines a quest line names that have been seen,
    /// lowercased.
    pub heard: HashSet<String>,
    /// Offered and not yet traded.
    #[serde(skip)]
    offered: Vec<(String, u64)>,
}

/// What the shipped quest lines listen for: kills and confirmation lines.
/// Only these are kept, so a long log does not fill the evidence with every
/// creature ever killed.
struct Watched {
    /// Item keys.
    items: HashSet<String>,
    /// Items a quest line marks as a tool, by item key.
    tools: HashSet<String>,
    kills: HashSet<String>,
    /// As the guides write them, with backticks as apostrophes. Matched
    /// with case: lowercasing every unparsed line of a gigabyte log costs
    /// more than the lines are worth.
    heard: Vec<String>,
}

fn watched() -> &'static Watched {
    static W: std::sync::OnceLock<Watched> = std::sync::OnceLock::new();
    W.get_or_init(|| {
        fn walk(n: &Node, w: &mut Watched) {
            if let Some(k) = &n.kill {
                w.kills.insert(kill_key(k));
            }
            for i in [&n.item, &n.reward].into_iter().flatten().chain(&n.later) {
                w.items.insert(item_key(i));
            }
            if let (true, Some(i)) = (n.tool, &n.item) {
                w.tools.insert(item_key(i));
            }
            if let Some(h) = &n.heard {
                let h = h.trim().replace('`', "'");
                if !w.heard.contains(&h) {
                    w.heard.push(h);
                }
            }
            for p in &n.parts {
                walk(p, w);
            }
        }
        let mut w = Watched {
            items: HashSet::new(),
            tools: HashSet::new(),
            kills: HashSet::new(),
            heard: Vec::new(),
        };
        for q in shipped() {
            for p in &q.parts {
                walk(p, &mut w);
            }
        }
        w
    })
}

/// A creature's name as matched: lowercased, without an article, and with
/// the client's backtick read as an apostrophe ("Aerin`Dar").
pub fn kill_key(name: &str) -> String {
    let n = name.trim().to_lowercase().replace('`', "'");
    for a in ["a ", "an ", "the "] {
        if let Some(rest) = n.strip_prefix(a) {
            return rest.trim_start().to_string();
        }
    }
    n
}

/// What advanced loot hands you when someone else shares it out: "3
/// Fossilized Kismet Imbued Silk were given to you." or "A Fallen Vah Shir
/// Skull was given to you."
fn given_to_you(msg: &str) -> Option<(&str, u64)> {
    if let Some(rest) = msg.strip_suffix(" were given to you.") {
        let (n, item) = rest.split_once(' ')?;
        return Some((item, n.parse().ok()?));
    }
    let rest = msg.strip_suffix(" was given to you.")?;
    let item = rest
        .strip_prefix("A ")
        .or_else(|| rest.strip_prefix("An "))
        .unwrap_or(rest);
    Some((item, 1))
}

/// An item's name as counted: lowercased, without a `+N` grade.
pub fn item_key(name: &str) -> String {
    crate::drops::split_grade(name).0.trim().to_lowercase()
}

/// The guides, the skill-up lines and the achievements each name the
/// tradeskills their own way.
pub fn skill_key(name: &str) -> String {
    let n = name.trim().to_lowercase();
    match n.as_str() {
        "smithing" | "blacksmithing" => "blacksmithing".into(),
        "jewelry" | "jewelry making" | "jewelcrafting" | "jewelcraft" => "jewelry making".into(),
        "poison" | "poisonmaking" | "poison making" | "poisoncrafting" | "make poison" => {
            "make poison".into()
        }
        "tinker" | "tinkering" => "tinkering".into(),
        _ => n,
    }
}

/// The achievements and objectives an `/outputfile achievements` dump marks
/// complete. A line is `C` or `I`, a tab, and the name; an objective has a
/// second tab, and some a leading "....". Section headings have neither.
pub fn completed_in_dump(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|l| l.trim_end_matches('\r').strip_prefix("C\t"))
        .map(|n| {
            n.trim_start_matches('\t')
                .trim_start_matches(".... ")
                .trim()
        })
        .filter(|n| !n.is_empty())
        .collect()
}

impl Evidence {
    /// Count a move of an item a quest line names; anything else is dropped.
    fn moved(&mut self, at: i64, item: &str, n: i64) -> Option<String> {
        let k = item_key(item);
        if !self.keep_all && !watched().items.contains(&k) {
            return None;
        }
        self.moves.entry(k.clone()).or_default().push((at, n));
        Some(k)
    }

    pub fn on_skill(&mut self, skill: &str, value: u32) {
        let v = self.skills.entry(skill_key(skill)).or_default();
        *v = (*v).max(value);
    }

    /// "Baking (250)" is the level as well as the achievement.
    pub fn on_achievement(&mut self, name: &str) {
        self.achievements.insert(name.trim().to_lowercase());
        let Some((skill, rest)) = name.trim().rsplit_once(" (") else {
            return;
        };
        let level = rest.strip_suffix(')').and_then(|l| l.parse::<u32>().ok());
        if let Some(level) = level {
            if crate::tradeskill::is_tradeskill(&canonical_skill(skill)) {
                self.on_skill(skill, level);
            }
        }
    }

    pub fn on_got(&mut self, at: i64, item: &str, n: u64) {
        if let Some(k) = self.moved(at, item, n as i64) {
            *self.got.entry(k).or_default() += n;
        }
    }

    /// A combine made it. A combine also hands back its tools with the same
    /// line, so a tool already had is not made again: one character's log
    /// "made" sixteen Smithy Hammers that way.
    pub fn on_made(&mut self, at: i64, item: &str) {
        let k = item_key(item);
        let had = self.got.get(&k).copied().unwrap_or(0) > 0;
        let tool =
            watched().tools.contains(&k) || crate::recipe::RecipeBook::embedded().is_tool(item);
        if had && tool {
            return;
        }
        if let Some(k) = self.moved(at, item, 1) {
            *self.made.entry(k.clone()).or_default() += 1;
            *self.got.entry(k).or_default() += 1;
        }
    }

    pub fn on_used(&mut self, at: i64, item: &str, n: u64) {
        if let Some(k) = self.moved(at, item, -(n as i64)) {
            *self.used.entry(k).or_default() += n;
        }
    }

    /// Sold to a merchant: one, as the client writes a sale.
    pub fn on_sold(&mut self, at: i64, item: &str) {
        self.moved(at, item, -1);
    }

    pub fn on_offer(&mut self, item: &str, n: u64) {
        self.offered.push((item.to_string(), n));
    }

    pub fn on_trade_complete(&mut self, at: i64) {
        for (item, n) in std::mem::take(&mut self.offered) {
            if let Some(k) = self.moved(at, &item, -(n as i64)) {
                *self.gave.entry(k).or_default() += n;
            }
        }
    }

    /// Something died in your fight.
    pub fn on_kill(&mut self, victim: &str) {
        let k = kill_key(victim);
        if watched().kills.contains(&k) {
            *self.kills.entry(k).or_default() += 1;
        }
    }

    /// A line no rule turned into anything more specific, or chat: the
    /// confirmation lines are matched here, and a fish caught is an item in
    /// the bags.
    pub fn on_line(&mut self, at: i64, raw: &str) {
        let msg = raw.split_once("] ").map_or(raw, |(_, m)| m).trim();
        if let Some(fish) = msg
            .strip_prefix("You caught ")
            .and_then(|f| f.strip_suffix('!'))
        {
            let fish = fish
                .strip_prefix("a ")
                .or_else(|| fish.strip_prefix("an "))
                .unwrap_or(fish);
            self.on_got(at, fish, 1);
            return;
        }
        if let Some((item, n)) = given_to_you(msg) {
            self.on_got(at, item, n);
            return;
        }
        let w = watched();
        if w.heard.is_empty() {
            return;
        }
        let msg: std::borrow::Cow<str> = if msg.contains('`') {
            msg.replace('`', "'").into()
        } else {
            msg.into()
        };
        for h in &w.heard {
            if msg.contains(h.as_str()) {
                self.heard.insert(h.to_lowercase());
            }
        }
    }

    pub fn on_task_assigned(&mut self, task: &str) {
        self.tasks.insert(task.trim().to_lowercase(), 0);
    }

    pub fn on_task_updated(&mut self, task: &str) {
        *self.tasks.entry(task.trim().to_lowercase()).or_default() += 1;
    }
}

/// The skill-up line's own name for a tradeskill, for
/// [`crate::tradeskill::is_tradeskill`].
fn canonical_skill(name: &str) -> String {
    match skill_key(name).as_str() {
        "blacksmithing" => "Blacksmithing".into(),
        "jewelry making" => "Jewelry Making".into(),
        "make poison" => "Make Poison".into(),
        "tinkering" => "Tinkering".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

/// One line of the evaluated tree.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LineState {
    /// Stable across runs while the names above it stay: what a hand tick
    /// is kept under.
    pub id: String,
    /// "step", "item", "skill", "achievement".
    pub kind: String,
    pub label: String,
    pub count: u32,
    /// Of `count`, how many are accounted for.
    pub have: u32,
    pub done: bool,
    /// Why it is done, or how far it is: "made 2", "in your bags",
    /// "ticked", "Baking 212 of 250".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Ticked by hand.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ticked: bool,
    /// Every part is done and this is not: it can be combined now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub make: Option<Make>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get: Option<String>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tool: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// A task window entry's state: "not taken", "taken", "3 updates".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// Lines below, done and total, counting only items, skills and
    /// achievements.
    pub leaves_done: u32,
    pub leaves: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<LineState>,
}

/// Something still to get, summed across the tree.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Need {
    pub item: String,
    /// Still to get.
    pub count: u32,
    /// Already got toward it, so a row can read "3 / 14".
    #[serde(default, skip_serializing_if = "is_zero")]
    pub have: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get: Option<String>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Handed back by each combine, so one does for every line.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tool: bool,
}

/// A combine whose parts are all in hand.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ready {
    pub id: String,
    pub item: String,
    /// A combine, or else a hand-in to `from`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub make: Option<Make>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// Your skill in it, when a skill-up has said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_now: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestlineReport {
    pub id: String,
    pub name: String,
    pub about: String,
    pub source: String,
    pub parts: Vec<LineState>,
    pub leaves_done: u32,
    pub leaves: u32,
    /// Leaves not yet in hand, raw materials first: what to go and get.
    pub needs: Vec<Need>,
    pub ready: Vec<Ready>,
    /// Your tradeskills as the log has them, by the skill-up line's name.
    pub skills: BTreeMap<String, u32>,
    /// Whether an inventory dump was read, and how old the newest is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bags_age_seconds: Option<u64>,
    pub bags_read: bool,
    /// Recipes known, by tradeskill, from the recipe dumps: past 300 a skill
    /// rises with how many recipes you know, not with trivials.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recipes: BTreeMap<String, u32>,
    /// Whether an `/outputfile achievements` dump was read: the Planes of
    /// Power flags and every tradeskill level are in it.
    #[serde(default)]
    pub achievements_read: bool,
}

/// What evaluation needs besides the log.
#[derive(Debug, Clone, Default)]
pub struct Extra {
    /// Item key to count held, from inventory dumps.
    pub held: Option<HashMap<String, u64>>,
    /// When the newest dump was written, as a log timestamp: moves after it
    /// are added to what it says.
    pub held_at: Option<i64>,
    pub bags_age_seconds: Option<u64>,
    /// Line ids ticked by hand.
    pub ticked: BTreeSet<String>,
    /// Recipes known, by tradeskill, from `/outputfile recipes` dumps.
    pub recipes: BTreeMap<String, u32>,
    /// Whether an achievements dump was read into the evidence.
    pub achievements_read: bool,
}

struct Eval<'a> {
    ev: &'a Evidence,
    extra: &'a Extra,
    /// Items left to hand out, by key.
    pool: HashMap<String, u64>,
    needs: Vec<Need>,
    ready: Vec<Ready>,
}

impl Eval<'_> {
    fn of(map: &HashMap<String, u64>, k: &str) -> u64 {
        map.get(k).copied().unwrap_or(0)
    }

    /// What there is of an item to hand out. With an inventory dump, what
    /// it held, brought up to date by the moves the log shows since it was
    /// written. Without one, what the log shows coming in less what it shows
    /// going out (into combines, to merchants, to NPCs) -- which overcounts
    /// what was destroyed, banked on another character or traded away, and
    /// is why a dump is asked for.
    fn available(&mut self, k: &str) -> u64 {
        if let Some(n) = self.pool.get(k) {
            return *n;
        }
        let moves = self.ev.moves.get(k).map(Vec::as_slice).unwrap_or(&[]);
        let n = match &self.extra.held {
            Some(h) => {
                let since = self.extra.held_at.unwrap_or(i64::MAX);
                let after: i64 = moves
                    .iter()
                    .filter(|(t, _)| *t > since)
                    .map(|(_, d)| d)
                    .sum();
                (h.get(k).copied().unwrap_or(0) as i64 + after).max(0) as u64
            }
            None => moves.iter().map(|(_, d)| d).sum::<i64>().max(0) as u64,
        };
        self.pool.insert(k.to_string(), n);
        n
    }

    fn skill(&self, name: &str) -> Option<u32> {
        self.ev.skills.get(&skill_key(name)).copied()
    }

    fn line(&mut self, n: &Node, id: String, covered: bool, quests: &[Questline]) -> LineState {
        let ticked = self.extra.ticked.contains(&id);
        let mut s = LineState {
            id: id.clone(),
            label: n.label(),
            count: n.count,
            ticked,
            make: n.make.clone(),
            get: n.get.clone(),
            zone: n.zone.clone(),
            from: n.from.clone(),
            note: n.note.clone(),
            tool: n.tool,
            any: n.any,
            optional: n.optional,
            link: n.link.clone(),
            ..Default::default()
        };
        if let Some(t) = &n.task {
            let k = t.to_lowercase();
            s.task = Some(match self.ev.tasks.get(&k) {
                None => format!("task {t}: not taken"),
                Some(0) => format!("task {t}: taken"),
                Some(u) => format!("task {t}: {u} update{}", if *u == 1 { "" } else { "s" }),
            });
        }

        // An item: in hand, made, turned in, or part of something that is.
        if let Some(item) = &n.item {
            s.kind = "item".into();
            let k = item_key(item);
            let need = n.count as u64;
            let heard = n.heard.as_ref().is_some_and(|h| {
                self.ev
                    .heard
                    .contains(&h.trim().replace('`', "'").to_lowercase())
            });
            let (have, why) = if covered {
                (need, Some("used in what it makes".to_string()))
            } else if ticked {
                (need, Some("ticked".to_string()))
            } else if heard {
                (need, Some("confirmed in the log".to_string()))
            } else if Self::of(&self.ev.gave, &k) >= need {
                (need, Some("turned in".to_string()))
            } else {
                let avail = self.available(&k);
                let take = avail.min(need);
                if !n.tool {
                    self.pool.insert(k.clone(), avail - take);
                }
                let made = Self::of(&self.ev.made, &k);
                let why = (take > 0).then(|| {
                    if made > 0 {
                        format!("made {made}")
                    } else if self.extra.held.is_some() {
                        "in hand".to_string()
                    } else {
                        "got, by the log".to_string()
                    }
                });
                (take, why)
            };
            s.have = have as u32;
            s.done = have >= need;
            s.status = why;
            let child_covered = covered || s.done;
            self.parts(n, &id, child_covered, quests, &mut s);
            if !s.done && !n.parts.is_empty() {
                s.ready = all_done(n.any, &s.parts)
                    && (n.make.is_some() || n.get.as_deref() == Some("quest"));
                if s.ready {
                    self.ready.push(Ready {
                        id: id.clone(),
                        item: item.clone(),
                        make: n.make.clone(),
                        from: n.from.clone(),
                        zone: n.zone.clone(),
                        skill_now: n.make.as_ref().and_then(|m| self.skill(&m.skill)),
                    });
                }
            }
            if !s.done && n.parts.is_empty() && !n.optional {
                self.needs.push(Need {
                    item: item.clone(),
                    count: n.count - s.have,
                    have: s.have,
                    get: n.get.clone(),
                    zone: n.zone.clone(),
                    from: n.from.clone(),
                    note: n.note.clone(),
                    tool: n.tool,
                });
            }
            let (d, t) = leaves(n.any, &s.parts);
            s.leaves_done = d + s.done as u32;
            s.leaves = t + 1;
            return s;
        }

        if let Some(k) = &n.kill {
            s.kind = "kill".into();
            let killed = self.ev.kills.get(&kill_key(k)).copied().unwrap_or(0);
            s.have = if covered || ticked {
                n.count
            } else {
                killed.min(n.count)
            };
            s.done = s.have >= n.count;
            s.status = if ticked {
                Some("ticked".into())
            } else if killed > 0 {
                Some(format!("killed {killed}×"))
            } else {
                None
            };
            s.leaves_done = s.done as u32;
            s.leaves = 1;
            return s;
        }

        if let (Some(skill), Some(level)) = (&n.skill, n.level) {
            s.kind = "skill".into();
            let now = self.skill(skill);
            s.done = covered || ticked || now.is_some_and(|v| v >= level);
            s.status = Some(match now {
                _ if ticked => "ticked".into(),
                Some(v) if v >= level => format!("at {v}"),
                Some(v) => format!("{v} of {level}"),
                None if covered => "done".into(),
                None => "no skill-up logged yet".into(),
            });
            s.have = s.done as u32;
            s.leaves_done = s.done as u32;
            s.leaves = 1;
            return s;
        }

        // A heading, an achievement, or an included quest line.
        let earned = n
            .achievement
            .as_ref()
            .is_some_and(|a| self.ev.achievements.contains(&a.trim().to_lowercase()));
        let had = |r: &String| {
            let k = item_key(r);
            Self::of(&self.ev.got, &k) > 0
                || Self::of(&self.ev.made, &k) > 0
                || Self::of(&self.ev.gave, &k) > 0
                || self
                    .extra
                    .held
                    .as_ref()
                    .is_some_and(|h| h.get(&k).is_some_and(|n| *n > 0))
        };
        let rewarded = n.reward.iter().chain(&n.later).find(|r| had(r));
        let heard = n.heard.as_ref().is_some_and(|h| {
            self.ev
                .heard
                .contains(&h.trim().replace('`', "'").to_lowercase())
        });
        let finished = covered || ticked || earned || rewarded.is_some() || heard;
        s.kind = if n.heard.is_some() && n.parts.is_empty() && n.include.is_none() {
            "heard".into()
        } else if n.title.is_some() || n.include.is_some() {
            "step".into()
        } else {
            "achievement".into()
        };
        let included = n
            .include
            .as_ref()
            .and_then(|inc| quests.iter().find(|q| &q.id == inc));
        if let Some(q) = included {
            let inc = &q.id;
            if s.label == *inc {
                s.label = q.name.clone();
            }
            if s.link.is_none() {
                s.link = Some(q.source.clone());
            }
            let sub = Node {
                parts: q.parts.clone(),
                ..Default::default()
            };
            self.parts(&sub, &id, finished, quests, &mut s);
        } else {
            self.parts(n, &id, finished, quests, &mut s);
        }
        let met = s.parts.iter().filter(|p| p.done).count() as u32;
        s.done = finished
            || if n.need > 0 {
                met >= n.need
            } else {
                (!n.parts.is_empty() || n.include.is_some()) && all_done(n.any, &s.parts)
            };
        s.status = if ticked {
            Some("ticked".into())
        } else if earned {
            Some("achievement earned".into())
        } else if let Some(r) = rewarded {
            Some(format!("have {r}"))
        } else if heard {
            Some("confirmed in the log".into())
        } else if n.need > 0 {
            Some(format!("{} of {} needed", met.min(n.need), n.need))
        } else {
            None
        };
        s.have = s.done as u32;
        let (d, t) = if n.need > 0 {
            (met.min(n.need), n.need)
        } else {
            leaves(n.any, &s.parts)
        };
        if s.parts.is_empty() {
            s.leaves_done = s.done as u32;
            s.leaves = 1;
        } else {
            s.leaves_done = if s.done { t } else { d };
            s.leaves = t;
        }
        s
    }

    fn parts(
        &mut self,
        n: &Node,
        id: &str,
        covered: bool,
        quests: &[Questline],
        s: &mut LineState,
    ) {
        let mut seen: HashMap<String, u32> = HashMap::new();
        let mut done_titles: HashSet<String> = HashSet::new();
        for p in &n.parts {
            let covered = covered || p.serves.as_ref().is_some_and(|t| done_titles.contains(t));
            let slug = slug(&p.label());
            let k = seen.entry(slug.clone()).or_default();
            *k += 1;
            let pid = if *k == 1 {
                format!("{id}/{slug}")
            } else {
                format!("{id}/{slug}~{k}")
            };
            let line = self.line(p, pid, covered, quests);
            if let (true, Some(t)) = (line.done, &p.title) {
                done_titles.insert(t.clone());
            }
            s.parts.push(line);
        }
        // Of alternatives, one done is enough: the rest stop being asked for.
        if n.any && s.parts.iter().any(|p| p.done) {
            let gone: Vec<String> = s
                .parts
                .iter()
                .filter(|p| !p.done)
                .map(|p| p.label.clone())
                .collect();
            self.needs.retain(|need| !gone.contains(&need.item));
        }
    }
}

/// Whether a heading's parts finish it. Optional lines do not hold it back,
/// unless optional lines are all it has.
fn all_done(any: bool, parts: &[LineState]) -> bool {
    if any {
        return parts.iter().any(|p| p.done);
    }
    let mut needed = parts.iter().filter(|p| !p.optional).peekable();
    if needed.peek().is_none() {
        return !parts.is_empty() && parts.iter().all(|p| p.done);
    }
    needed.all(|p| p.done)
}

/// Lines done and lines in all, under a heading. Optional lines do not
/// count unless they are all there is; of alternatives only the one furthest
/// along counts, so seven trophy stages are one line, not seven.
fn leaves(any: bool, parts: &[LineState]) -> (u32, u32) {
    let needed = parts.iter().any(|p| !p.optional);
    let counted = parts.iter().filter(|p| !needed || !p.optional);
    if any {
        return counted
            .map(|p| (p.leaves_done, p.leaves))
            .max_by(|a, b| {
                let f = |(d, t): (u32, u32)| d as f64 / t.max(1) as f64;
                f(*a).total_cmp(&f(*b)).then(b.1.cmp(&a.1))
            })
            .unwrap_or((0, 0));
    }
    counted.fold((0, 0), |(d, t), p| (d + p.leaves_done, t + p.leaves))
}

/// A line's id piece: lowercase letters and digits, words joined by `-`.
fn slug(s: &str) -> String {
    let mut out = String::new();
    for w in s
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(w);
    }
    out
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A place as matched: lowercased, without a leading "the", and without
/// what follows a comma. The client writes "The Plane of Knowledge" and
/// "Doomfire, the Burning Lands"; the guides write "Plane of Knowledge" and
/// "Doomfire".
pub fn place_key(name: &str) -> String {
    let n = name.trim().to_lowercase();
    let n = n.split(',').next().unwrap_or_default().trim();
    n.strip_prefix("the ").unwrap_or(n).trim().to_string()
}

/// Whether a guide's "where" names this zone. A guide can name two ("Halls
/// of Honor or Plane of Valor"); a vague one ("most planar zones") names
/// none.
pub fn found_in(guide: &str, zone: &str) -> bool {
    let here = place_key(zone);
    !here.is_empty() && guide.split(" or ").any(|g| place_key(g) == here)
}

/// The quest lines no other one includes: evaluating these covers them all,
/// each once.
pub fn roots(all: &[Questline]) -> Vec<&Questline> {
    fn includes(n: &Node, out: &mut HashSet<String>) {
        if let Some(i) = &n.include {
            out.insert(i.clone());
        }
        for p in &n.parts {
            includes(p, out);
        }
    }
    let mut inc = HashSet::new();
    for q in all {
        for p in &q.parts {
            includes(p, &mut inc);
        }
    }
    all.iter().filter(|q| !inc.contains(&q.id)).collect()
}

/// What is still to get in one zone, across every quest line.
pub fn needs_in(
    all: &[Questline],
    game: crate::game::Game,
    ev: &Evidence,
    extra: &Extra,
    zone: &str,
) -> Vec<Need> {
    let mut out: Vec<Need> = Vec::new();
    for q in roots(all).into_iter().filter(|q| q.for_game(game)) {
        for n in evaluate(q, all, ev, extra).needs {
            let here = n.zone.as_deref().is_some_and(|z| found_in(z, zone));
            if here && !out.iter().any(|m| item_key(&m.item) == item_key(&n.item)) {
                out.push(n);
            }
        }
    }
    out
}

/// Evaluate a quest line against what the log and the bags say.
pub fn evaluate(q: &Questline, all: &[Questline], ev: &Evidence, extra: &Extra) -> QuestlineReport {
    let mut e = Eval {
        ev,
        extra,
        pool: HashMap::new(),
        needs: Vec::new(),
        ready: Vec::new(),
    };
    let root = Node {
        parts: q.parts.clone(),
        ..Default::default()
    };
    let mut top = LineState::default();
    e.parts(&root, &q.id, false, all, &mut top);
    let (leaves_done, leaves) = leaves(false, &top.parts);

    // One row per item and source, summed.
    let mut needs: Vec<Need> = Vec::new();
    for n in e.needs {
        match needs.iter_mut().find(|m| {
            item_key(&m.item) == item_key(&n.item)
                && (m.tool || n.tool || (m.get == n.get && m.zone == n.zone))
        }) {
            Some(m) if m.tool || n.tool => {
                m.tool = true;
                m.count = m.count.max(n.count);
                m.have = m.have.max(n.have);
            }
            Some(m) => {
                m.count += n.count;
                m.have += n.have;
            }
            None => needs.push(n),
        }
    }
    let order = |g: &Option<String>| match g.as_deref() {
        Some("buy") => 9,
        None => 8,
        _ => 0,
    };
    needs.sort_by(|a, b| {
        order(&a.get)
            .cmp(&order(&b.get))
            .then_with(|| a.get.cmp(&b.get))
            .then_with(|| a.zone.cmp(&b.zone))
            .then_with(|| a.item.cmp(&b.item))
    });
    let mut ready: Vec<Ready> = Vec::new();
    for r in e.ready {
        if !ready.iter().any(|x| x.item == r.item) {
            ready.push(r);
        }
    }
    let skills = ev
        .skills
        .iter()
        .filter(|(k, _)| crate::tradeskill::is_tradeskill(&canonical_skill(k)))
        .map(|(k, v)| (canonical_skill(k), *v))
        .collect();
    QuestlineReport {
        id: q.id.clone(),
        name: q.name.clone(),
        about: q.about.clone(),
        source: q.source.clone(),
        parts: top.parts,
        leaves_done,
        leaves,
        needs,
        ready,
        skills,
        bags_age_seconds: extra.bags_age_seconds,
        bags_read: extra.held.is_some(),
        recipes: extra
            .recipes
            .iter()
            .map(|(k, v)| (canonical_skill(k), *v))
            .collect(),
        achievements_read: extra.achievements_read,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(json: &str) -> Questline {
        serde_json::from_str(json).unwrap()
    }

    fn find<'a>(s: &'a [LineState], label: &str) -> &'a LineState {
        fn walk<'a>(s: &'a [LineState], label: &str) -> Option<&'a LineState> {
            s.iter().find_map(|l| {
                if l.label == label {
                    Some(l)
                } else {
                    walk(&l.parts, label)
                }
            })
        }
        walk(s, label).unwrap_or_else(|| panic!("{label} in the tree"))
    }

    const CAKE: &str = r#"{
        "id": "cake", "name": "Cake", "about": "", "source": "",
        "parts": [
            { "title": "Bake", "parts": [
                { "item": "Cake", "make": { "skill": "Baking", "trivial": 50 }, "parts": [
                    { "item": "Celestial Essence", "make": { "skill": "Baking", "trivial": 15 }, "parts": [
                        { "item": "Celestial Solvent", "get": "buy" },
                        { "item": "Scent of Marr", "get": "buy" }
                    ]},
                    { "item": "Celestial Essence", "make": { "skill": "Baking", "trivial": 15 }, "parts": [
                        { "item": "Celestial Solvent", "get": "buy" },
                        { "item": "Scent of Marr", "get": "buy" }
                    ]},
                    { "item": "Smithy Hammer", "tool": true, "get": "buy" },
                    { "item": "Spoon", "tool": true, "get": "buy" },
                    { "title": "an egg", "any": true, "parts": [
                        { "item": "Egg", "get": "buy" },
                        { "item": "Lizard Egg", "get": "drop" }
                    ]}
                ]}
            ]},
            { "skill": "Baking", "level": 250 },
            { "title": "Earring", "achievement": "Earring of the Solstice", "parts": [
                { "item": "Earring of the Solstice" }
            ]}
        ]
    }"#;

    #[test]
    fn one_item_in_hand_ticks_one_line_of_it() {
        let q = q(CAKE);
        let mut ev = Evidence {
            keep_all: true,
            ..Default::default()
        };
        ev.on_made(0, "Celestial Essence");
        let r = evaluate(&q, &[], &ev, &Extra::default());
        let cake = find(&r.parts, "Cake");
        let ess: Vec<_> = cake
            .parts
            .iter()
            .filter(|p| p.label == "Celestial Essence")
            .collect();
        assert!(ess[0].done && !ess[1].done, "{ess:?}");
        assert_eq!(ess[0].status.as_deref(), Some("made 1"));
        // The made one needs nothing more; the other still wants its solvent.
        assert!(ess[0].parts.iter().all(|p| p.done));
        assert!(r
            .needs
            .iter()
            .any(|n| n.item == "Celestial Solvent" && n.count == 1));
    }

    #[test]
    fn a_made_item_stands_for_its_parts_and_a_tool_is_not_used_up() {
        let q = q(CAKE);
        let mut ev = Evidence {
            keep_all: true,
            ..Default::default()
        };
        ev.on_got(0, "Celestial Solvent", 2);
        ev.on_got(0, "Scent of Marr", 2);
        ev.on_got(0, "Smithy Hammer", 1);
        ev.on_got(0, "Spoon", 1);
        ev.on_got(0, "Lizard Egg", 1);
        let r = evaluate(&q, &[], &ev, &Extra::default());
        let cake = find(&r.parts, "Cake");
        assert!(!cake.done);
        // Both essences are ready to combine, and so, once they are, is the cake.
        assert_eq!(r.ready.len(), 1, "{:?}", r.ready);
        assert_eq!(r.ready[0].item, "Celestial Essence");
        assert!(
            r.needs
                .iter()
                .all(|n| n.item != "Egg" && n.item != "Celestial Solvent"),
            "the egg is one of two: {:?}",
            r.needs
        );

        ev.on_made(0, "Cake");
        let r = evaluate(&q, &[], &ev, &Extra::default());
        let cake = find(&r.parts, "Cake");
        assert!(cake.done && cake.parts.iter().all(|p| p.done));
        assert_eq!(
            find(&r.parts, "Bake").leaves_done,
            find(&r.parts, "Bake").leaves
        );
    }

    #[test]
    fn skills_come_from_skill_ups_and_tradeskill_achievements() {
        let q = q(CAKE);
        let mut ev = Evidence {
            keep_all: true,
            ..Default::default()
        };
        ev.on_skill("Baking", 212);
        let r = evaluate(&q, &[], &ev, &Extra::default());
        let b = find(&r.parts, "Baking 250");
        assert!(!b.done);
        assert_eq!(b.status.as_deref(), Some("212 of 250"));

        ev.on_achievement("Baking (250)");
        ev.on_achievement("Jewelcrafting (200)");
        let r = evaluate(&q, &[], &ev, &Extra::default());
        assert!(find(&r.parts, "Baking 250").done);
        assert_eq!(r.skills.get("Jewelry Making"), Some(&200));
    }

    #[test]
    fn an_achievement_finishes_its_heading_and_ticks_are_kept_by_id() {
        let q = q(CAKE);
        let mut ev = Evidence {
            keep_all: true,
            ..Default::default()
        };
        ev.on_achievement("Earring of the Solstice");
        let r = evaluate(&q, &[], &ev, &Extra::default());
        let e = find(&r.parts, "Earring");
        assert!(e.done && e.parts[0].done);

        let mut extra = Extra::default();
        extra.ticked.insert("cake/baking-250".into());
        let r = evaluate(&q, &[], &Evidence::default(), &extra);
        assert!(find(&r.parts, "Baking 250").done);
    }

    #[test]
    fn a_turn_in_counts_and_held_items_beat_an_old_log() {
        let q = q(CAKE);
        let mut ev = Evidence {
            keep_all: true,
            ..Default::default()
        };
        ev.on_offer("Earring of the Solstice", 1);
        ev.on_trade_complete(0);
        let r = evaluate(&q, &[], &ev, &Extra::default());
        assert_eq!(
            find(&r.parts, "Earring of the Solstice").status.as_deref(),
            Some("turned in")
        );
        let extra = Extra {
            held: Some([("celestial essence".to_string(), 2)].into()),
            ..Default::default()
        };
        let r = evaluate(&q, &[], &Evidence::default(), &extra);
        let cake = find(&r.parts, "Cake");
        assert!(cake
            .parts
            .iter()
            .filter(|p| p.label == "Celestial Essence")
            .all(|p| p.done));
    }

    #[test]
    fn a_later_cloak_finishes_every_stage_before_it() {
        let all = shipped();
        let cloak = all.iter().find(|q| q.id == "cloak-of-fortune").unwrap();
        let extra = Extra {
            held: Some([("smudged cloak of fortune's fool".to_string(), 1)].into()),
            ..Default::default()
        };
        let r = evaluate(cloak, all, &Evidence::default(), &extra);
        for s in [
            "1. Beginner's Luck",
            "2. Breaking Hearts",
            "3. Reel Big Fish",
            "4. If Wishes Were Fishes",
        ] {
            assert!(find(&r.parts, s).done, "{s}");
        }
        let five = find(&r.parts, "5. Voluntary Madness");
        assert!(!five.done);
        assert!(find(&five.parts, "Wear the Drained Smudged cloak to 100%").done);
        assert!(!find(&five.parts, "Purified Stein Charm").done);

        // The combine that makes a tier is enough on its own.
        let mut ev = Evidence::default();
        ev.on_made(0, "Drained Rusted Cloak of Fortune's Fool");
        let r = evaluate(cloak, all, &ev, &Extra::default());
        assert!(find(&r.parts, "1. Beginner's Luck").done);
        assert!(!find(&r.parts, "2. Breaking Hearts").done);
    }

    #[test]
    fn the_mask_worn_and_the_achievements_done_say_where_the_vortex_is() {
        let all = shipped();
        let mask = all.iter().find(|q| q.id == "mask-of-the-vortex").unwrap();
        let extra = Extra {
            held: Some([("yearning ruined mask of the vortex".to_string(), 1)].into()),
            ..Default::default()
        };
        let mut ev = Evidence::default();
        ev.on_achievement("Stormslayer");
        let r = evaluate(mask, all, &ev, &extra);
        assert!(find(&r.parts, "1. Shards of Magic").done);
        assert!(find(&r.parts, "2. Colossal Applications").done);
        let three = find(&r.parts, "3. Songs of Stability");
        assert!(!three.done);
        assert!(find(&three.parts, "Wear the Ravenous Ruined mask to 100%").done);
        let gate = find(&three.parts, "2 of the six Shattering of Ro achievements");
        assert!(!gate.done, "one of two");
        assert_eq!(gate.status.as_deref(), Some("1 of 2 needed"));
        assert_eq!((gate.leaves_done, gate.leaves), (1, 2));

        ev.on_achievement("Paragon of Shattering of Ro");
        ev.on_achievement("Conqueror of Shattering of Ro");
        let r = evaluate(mask, all, &ev, &extra);
        let three = find(&r.parts, "3. Songs of Stability");
        let gate = find(&three.parts, "2 of the six Shattering of Ro achievements");
        assert!(gate.done);
        assert_eq!(
            (gate.leaves_done, gate.leaves),
            (2, 2),
            "a third is not counted"
        );
    }

    #[test]
    fn any_class_earring_of_a_tier_finishes_the_quests_before_it() {
        let all = shipped();
        let zek = all.iter().find(|q| q.id == "rallos-zek-earring").unwrap();
        let extra = Extra {
            held: Some(
                [(
                    "blooded wrathful mystic earring of rallos zek".to_string(),
                    1,
                )]
                .into(),
            ),
            ..Default::default()
        };
        let r = evaluate(zek, all, &Evidence::default(), &extra);
        for s in [
            "1. All Hail the Cleansing",
            "2. Orcs on Ice",
            "3. The Foundation",
            "4. The Morale of Despair",
            "5. Strategic Results",
            "6. Tactical Observations",
        ] {
            assert!(find(&r.parts, s).done, "{s}");
        }
        let seven = find(&r.parts, "7. Totality of War");
        assert!(!seven.done);
        assert!(find(&seven.parts, "Wear the Wrathful earring to 100%").done);
    }

    #[test]
    fn a_trophy_in_the_bags_ticks_its_skill_at_any_stage() {
        let all = shipped();
        let prize = all.iter().find(|q| q.id == "artisans-prize").unwrap();
        let held: HashMap<String, u64> = [("journeyman baker trophy", 1), ("brewmaster's mug", 1)]
            .into_iter()
            .map(|(k, n)| (k.to_string(), n))
            .collect();
        let extra = Extra {
            held: Some(held),
            ..Default::default()
        };
        let r = evaluate(prize, all, &Evidence::default(), &extra);
        let step = find(&r.parts, "2. Trophies");
        assert!(find(&step.parts, "Baking trophy").done);
        assert!(find(&step.parts, "Brewing trophy").done);
        assert!(!find(&step.parts, "Fletching trophy").done);
        assert!(
            find(&r.parts, "12. A trophy at level 7").done,
            "the maxed mug is not used up by step 2"
        );
        assert!(
            r.needs.iter().all(|n| !n.item.ends_with(" Trophy")),
            "the stages are alternatives, not a shopping list"
        );
    }

    #[test]
    fn an_achievements_dump_finishes_flags_and_states_skills() {
        let dump = "Planes of Power: Progression\r\n\
            I\tMavuin's Innocence\r\n\
            C\t\tSpeak to Mavuin in the Plane of Justice\r\n\
            C\t\tComplete a trial in the Plane of Justice, then speak to a member of The Tribunal about Mavuin\r\n\
            C\tBaking (300)\r\n\
            I\tBaking (350)\r\n\
            C\t\t.... Ryveron - Rebuilding-Ore\r\n";
        let done = completed_in_dump(dump);
        assert_eq!(done.len(), 4);
        assert!(done.contains(&"Ryveron - Rebuilding-Ore"));
        let mut ev = Evidence::default();
        for a in done {
            ev.on_achievement(a);
        }
        assert_eq!(ev.skills.get("baking"), Some(&300));
        let all = shipped();
        let pop = all.iter().find(|q| q.id == "planar-progression").unwrap();
        let r = evaluate(pop, all, &ev, &Extra::default());
        let justice = find(&r.parts, "1. Plane of Justice: Mavuin");
        assert!(justice.done, "the trial objective is the whole of step 1");
        assert!(!find(&r.parts, "2. Plane of Disease: Grummus").done);
    }

    #[test]
    fn a_zone_lists_what_is_still_to_get_there() {
        assert!(found_in("Plane of Knowledge", "The Plane of Knowledge"));
        assert!(found_in("Doomfire", "Doomfire, the Burning Lands"));
        assert!(found_in(
            "Halls of Honor or Plane of Valor",
            "Plane of Valor"
        ));
        assert!(found_in(
            "Reef of Coirnav or the Buried Sea",
            "The Buried Sea"
        ));
        assert!(!found_in("most planar zones", "Plane of Valor"));
        assert!(!found_in("Plane of Valor", ""));

        let all = shipped();
        assert_eq!(
            roots(all).iter().map(|q| q.id.as_str()).collect::<Vec<_>>(),
            [
                "artisans-prize",
                "cloak-of-fortune",
                "mask-of-the-vortex",
                "rallos-zek-earring"
            ]
        );
        let mut ev = Evidence::default();
        ev.on_got(0, "Twitching Soot", 3);
        let mine = crate::game::Game::EverQuest;
        let here = needs_in(all, mine, &ev, &Extra::default(), "The Mechamatic Guardian");
        let soot = here.iter().find(|n| n.item == "Twitching Soot").unwrap();
        assert_eq!((soot.have, soot.count), (3, 11));
        assert!(here
            .iter()
            .all(|n| n.zone.as_deref() == Some("The Mechamatic Guardian")));
        let legends = crate::game::Game::EverQuestLegends;
        let there = needs_in(
            all,
            legends,
            &ev,
            &Extra::default(),
            "The Mechamatic Guardian",
        );
        assert!(there.is_empty());
        assert!(
            shipped_for(legends).is_empty(),
            "Legends has no Artisan's Prize"
        );
    }

    #[test]
    fn kills_confirmation_lines_and_fish_tick_the_flags() {
        let all = shipped();
        let pop = all.iter().find(|q| q.id == "planar-progression").unwrap();
        let mut ev = Evidence {
            keep_all: true,
            ..Default::default()
        };
        ev.on_kill("Grummus");
        ev.on_kill("a moss snake");
        ev.on_kill("Aerin`Dar");
        ev.on_line(
             0,
            "[Mon Nov 30 10:00:00 2026] Seer Mal Nae`Shi says, 'Your soul has formed a bond with \
             the Plane of Time. You can now pass through the portal in the Plane of Tranquility safely.'",
        );
        ev.on_line(
            0,
            "[Mon Nov 30 10:00:00 2026] You caught a Dragonscale Bullhead!",
        );
        ev.on_line(0, "[Mon Nov 30 10:00:00 2026] You caught something...");
        assert_eq!(ev.kills.len(), 2, "only the creatures a quest line names");
        let r = evaluate(pop, all, &ev, &Extra::default());
        let grummus = find(&r.parts, "2. Plane of Disease: Grummus");
        assert!(find(&grummus.parts, "Kill Grummus").done);
        assert!(!grummus.done, "the hail is the achievements dump's to show");
        let valor = find(&r.parts, "4. Plane of Valor: Aerin'Dar");
        assert!(!valor.done, "the projection hail is still to do");
        assert_eq!(
            find(&valor.parts, "Kill Aerin`Dar").status.as_deref(),
            Some("killed 1×")
        );
        let time = find(&r.parts, "23. The Plane of Time");
        assert!(time.done);
        assert_eq!(time.status.as_deref(), Some("confirmed in the log"));
        assert_eq!(ev.got.get("dragonscale bullhead"), Some(&1));
    }

    #[test]
    fn the_shipped_quest_lines_parse_and_include_each_other() {
        let all = shipped();
        let prize = all.iter().find(|q| q.id == "artisans-prize").unwrap();
        let r = evaluate(prize, all, &Evidence::default(), &Extra::default());
        assert!(r.leaves > 100, "{} leaves", r.leaves);
        assert_eq!(r.leaves_done, 0);
        let sol = find(&r.parts, "Lucky Cabbage");
        assert!(!sol.done);
        // One Sculpting Tools does for every line that names one.
        let tools: Vec<_> = r
            .needs
            .iter()
            .filter(|n| n.item == "Sculpting Tools")
            .collect();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].count, 1);
        // Ids are unique, so a tick lands on one line.
        fn ids(s: &[LineState], out: &mut Vec<String>) {
            for l in s {
                out.push(l.id.clone());
                ids(&l.parts, out);
            }
        }
        let mut v = Vec::new();
        ids(&r.parts, &mut v);
        let n = v.len();
        v.sort();
        v.dedup();
        assert_eq!(v.len(), n);
    }
}
