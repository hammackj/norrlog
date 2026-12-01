//! The game's achievements dump, `/outputfile achievements`.
//!
//! `<Name>_<server>-Achievements.txt` lists every achievement the client
//! knows, grouped under headings such as `Torment of Velious: Hunts` or
//! `Events: Seasonal`: an expansion (or a general group) and a kind. Under a
//! heading, a line is a state letter, a tab, and the achievement's name; a
//! second tab makes it one of the achievement's objectives instead. For a
//! Hunter achievement the objectives are the named creatures themselves.
//!
//! * `C` complete, `I` not yet, `L` locked (the client has not opened it).
//! * An objective written `- Wereorc's Left Cranial Fragment:` heads the
//!   objectives after it, and those are written `.... Donart Rithkin - ...`.
//!
//! The dump is a snapshot. A named creature killed after it was written is
//! marked from the log by [`mark_kills`], so a Hunter list does not go stale
//! between dumps.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Done,
    #[default]
    Open,
    Locked,
}

impl State {
    fn from_letter(c: &str) -> Option<State> {
        match c {
            "C" => Some(State::Done),
            "I" => Some(State::Open),
            "L" => Some(State::Locked),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Objective {
    pub text: String,
    pub done: bool,
    /// Heads the objectives after it rather than being one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub heading: bool,
    /// Under a heading.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nested: bool,
    /// Not done in the dump, but the log shows it killed since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub killed: bool,
}

impl Objective {
    /// Done in the dump or since.
    pub fn met(&self) -> bool {
        self.done || self.killed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Achievement {
    pub name: String,
    pub state: State,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objectives: Vec<Objective>,
}

impl Achievement {
    /// (met, total) over the objectives that are not headings.
    pub fn progress(&self) -> (usize, usize) {
        let real = self.objectives.iter().filter(|o| !o.heading);
        let total = real.clone().count();
        (real.filter(|o| o.met()).count(), total)
    }

    /// Done in the dump, or every objective met since.
    pub fn met(&self) -> bool {
        self.state == State::Done || {
            let (m, t) = self.progress();
            t > 0 && m == t
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Category {
    /// `Torment of Velious`, `Events`, `General`.
    pub expansion: String,
    /// `Hunts`, `Seasonal`, `Advancement`.
    pub kind: String,
    pub achievements: Vec<Achievement>,
}

impl Category {
    /// (met, total) achievements.
    pub fn progress(&self) -> (usize, usize) {
        (
            self.achievements.iter().filter(|a| a.met()).count(),
            self.achievements.len(),
        )
    }
}

/// Every heading in the dump, in its order. Lines before the first heading
/// are filed under an empty one rather than lost.
pub fn parse(text: &str) -> Vec<Category> {
    let mut out: Vec<Category> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let Some((letter, rest)) = line.split_once('\t').filter(|(l, _)| l.len() == 1) else {
            // A heading.
            let (expansion, kind) = line.split_once(": ").unwrap_or((line, ""));
            out.push(Category {
                expansion: expansion.trim().to_string(),
                kind: kind.trim().to_string(),
                achievements: Vec::new(),
            });
            continue;
        };
        let Some(state) = State::from_letter(letter) else {
            continue;
        };
        if out.is_empty() {
            out.push(Category::default());
        }
        let cat = out.last_mut().expect("pushed above");
        if let Some(obj) = rest.strip_prefix('\t') {
            let Some(a) = cat.achievements.last_mut() else {
                continue;
            };
            let obj = obj.trim();
            let (text, heading, nested) = if let Some(h) = obj.strip_prefix("- ") {
                (h.trim_end_matches(':').trim(), true, false)
            } else if let Some(n) = obj.strip_prefix(".... ") {
                (n.trim(), false, true)
            } else {
                (obj, false, false)
            };
            if text.is_empty() {
                continue;
            }
            a.objectives.push(Objective {
                text: text.to_string(),
                done: state == State::Done,
                heading,
                nested,
                killed: false,
            });
        } else {
            let name = rest.trim();
            if !name.is_empty() {
                cat.achievements.push(Achievement {
                    name: name.to_string(),
                    state,
                    objectives: Vec::new(),
                });
            }
        }
    }
    out
}

/// Mark objectives the dump has open whose text is a creature the log shows
/// killed since: `killed` holds [`crate::questline::kill_key`]s.
///
/// Only an objective that is nothing but the creature's name matches, which
/// is how every Hunter objective is written; "Kill the Xulous Prime after
/// defeating a Rotting Corpse" is left to the next dump.
pub fn mark_kills(cats: &mut [Category], killed: &HashSet<String>) -> usize {
    let mut n = 0;
    for o in cats
        .iter_mut()
        .flat_map(|c| c.achievements.iter_mut())
        .flat_map(|a| a.objectives.iter_mut())
        .filter(|o| !o.done && !o.heading)
    {
        if killed.contains(&crate::questline::kill_key(&o.text)) {
            o.killed = true;
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = "General: Advancement\r
C\t5 Alternate Advancement Points\r
C\t\tSpend 5 Alternate Advancement Points\r
Torment of Velious: Hunts\r
I\tHunter of The Eastern Wastes\r
C\t\ta returned dracoliche\r
I\t\tBolman\r
I\t\tSofia the Quiet\r
Events: Seasonal\r
I\tStone Cold Summer Tasks\r
L\tPiecing Together History\r
I\t\tDeliver any relic to Archivist Dominic Moore.\r
Tradeskill: Quests\r
I\tReconstructed Wereorc Head (Loping Plains 75+)\r
I\t\t- Wereorc's Left Cranial Fragment:\r
C\t\t.... Donart Rithkin - Evaluate Bloodmoon\r
I\t\t.... Donart Rithkin - What do the Spiders Eat\r
";

    #[test]
    fn headings_achievements_and_objectives() {
        let c = parse(DUMP);
        assert_eq!(
            c.iter()
                .map(|c| (c.expansion.as_str(), c.kind.as_str()))
                .collect::<Vec<_>>(),
            [
                ("General", "Advancement"),
                ("Torment of Velious", "Hunts"),
                ("Events", "Seasonal"),
                ("Tradeskill", "Quests"),
            ]
        );
        let hunter = &c[1].achievements[0];
        assert_eq!(hunter.state, State::Open);
        assert_eq!(hunter.progress(), (1, 3));
        assert_eq!(c[2].achievements[1].state, State::Locked);
        assert_eq!(c[0].progress(), (1, 1));

        let head = &c[3].achievements[0];
        assert!(head.objectives[0].heading);
        assert_eq!(head.objectives[0].text, "Wereorc's Left Cranial Fragment");
        assert!(head.objectives[1].nested && head.objectives[1].done);
        assert_eq!(head.progress(), (1, 2), "the heading is not counted");
    }

    #[test]
    fn a_named_killed_since_the_dump_ticks_its_hunter_line() {
        let mut c = parse(DUMP);
        let killed: HashSet<String> = ["bolman", "sofia the quiet", "a returned dracoliche"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            mark_kills(&mut c, &killed),
            2,
            "the dracoliche was done already"
        );
        let hunter = &c[1].achievements[0];
        assert!(hunter.met());
        assert_eq!(hunter.state, State::Open, "the dump's word is kept");
    }
}
