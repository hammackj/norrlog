//! Who is a player, and who is a mercenary, from what the log shows them do.
//!
//! A meter row is a name, and nothing in a damage line says whether the name
//! is a person, someone's mercenary, or someone's pet. A group of four
//! players with three mercenaries reads as seven equals. This collects the
//! lines that do say, across the whole log:
//!
//! - **Player**, for certain: listed by `/who`. Mercenaries and pets never
//!   are.
//! - **Mercenary**: used an ability or cast a spell named "Mercenary ..."
//!   ("Jabekn activates Mercenary Area Taunt.", "Vobartik begins casting
//!   Mercenary's Hand of Aegolism XV Rk. II."). Nothing else has those.
//! - **Player**, by habit: looted something ("--Garrow has looted ...--"),
//!   or spoke in a channel, an auction, a shout or out of character. A
//!   mercenary or a pet does none of these; an NPC can "say" and "tell you",
//!   so neither of those counts.
//!
//! Where the evidence disagrees, `/who` wins, then a mercenary ability, then
//! the habits. Whose mercenary or pet something is the log never says
//! outside `/pet leader` (which the encounter tracker reads), so ownership is
//! left to marks the user makes; see `norrlogd`'s actor marks.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::event::{Actor, Event};

/// What a name is, as far as anyone can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Player,
    Mercenary,
    Pet,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Player => "player",
            Role::Mercenary => "mercenary",
            Role::Pet => "pet",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "player" => Some(Role::Player),
            "mercenary" => Some(Role::Mercenary),
            "pet" => Some(Role::Pet),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
struct Seen {
    who: bool,
    mercenary: bool,
    player_habit: bool,
}

/// Every name the log has said something about, keyed lowercase.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default)]
pub struct Roster {
    seen: HashMap<String, Seen>,
}

impl Roster {
    pub fn new() -> Self {
        Self::default()
    }

    /// Take what `ev` says about anyone.
    pub fn observe(&mut self, ev: &Event) {
        match ev {
            Event::WhoEntry { name, .. } if !name.is_empty() => {
                self.at(name).who = true;
            }
            Event::Activated { source, ability } if is_mercenary_ability(ability) => {
                if let Some(s) = self.named(source) {
                    s.mercenary = true;
                }
            }
            Event::CastStart { source, spell, .. } if is_mercenary_ability(spell) => {
                if let Some(s) = self.named(source) {
                    s.mercenary = true;
                }
            }
            Event::OthersLooted { looter, .. } => {
                if let Some(s) = self.named(looter) {
                    s.player_habit = true;
                }
            }
            Event::Chat {
                speaker, channel, ..
            } if channel != "say" && channel != "says" => {
                if let Some(s) = self.named(speaker) {
                    s.player_habit = true;
                }
            }
            _ => {}
        }
    }

    /// What `name` is, if the log has said.
    pub fn role(&self, name: &str) -> Option<Role> {
        let s = self.seen.get(&name.to_lowercase())?;
        if s.who {
            Some(Role::Player)
        } else if s.mercenary {
            Some(Role::Mercenary)
        } else if s.player_habit {
            Some(Role::Player)
        } else {
            None
        }
    }

    fn at(&mut self, name: &str) -> &mut Seen {
        self.seen.entry(name.to_lowercase()).or_default()
    }

    fn named(&mut self, actor: &Actor) -> Option<&mut Seen> {
        match actor {
            Actor::Named(n) => Some(self.at(n)),
            Actor::You => None,
        }
    }
}

/// "Mercenary Area Taunt", "Mercenary's Hand of Aegolism XV Rk. II".
fn is_mercenary_ability(name: &str) -> bool {
    name.starts_with("Mercenary ") || name.starts_with("Mercenary's ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;

    fn roster(lines: &[&str]) -> Roster {
        let p = Parser::new("Tharn");
        let mut r = Roster::new();
        for l in lines {
            r.observe(&p.parse_body(l));
        }
        r
    }

    /// The shapes from a real group: four players, three mercenaries.
    #[test]
    fn mercenaries_name_themselves_and_players_loot() {
        let r = roster(&[
            "Jabekn activates Mercenary Area Taunt.",
            "Vobartik begins casting Mercenary's Hand of Aegolism XV Rk. II.",
            "--Garrow has looted a Riven Arcana Crystal from a magma snail's corpse.--",
            "Brennagh begins singing Aria of Kenburk.",
            "Orrin activates Opportunistic Strike IX Rk. II.",
        ]);
        assert_eq!(r.role("Jabekn"), Some(Role::Mercenary));
        assert_eq!(r.role("vobartik"), Some(Role::Mercenary));
        assert_eq!(r.role("Garrow"), Some(Role::Player));
        // Singing and an ordinary ability say nothing either way.
        assert_eq!(r.role("Brennagh"), None);
        assert_eq!(r.role("Orrin"), None);
    }

    /// An NPC says things and tells you things; neither makes it a player.
    #[test]
    fn talking_to_you_is_not_proof() {
        let r = roster(&[
            "Klok Koglin says, 'Welcome to my shop.'",
            "Klok Koglin tells you, 'That'll be 3 gold for the Belt Pouch.'",
        ]);
        assert_eq!(r.role("Klok Koglin"), None);
    }

    /// `/who` outranks everything; a mercenary ability outranks a habit.
    #[test]
    fn who_then_mercenary_then_habit() {
        let mut r = Roster::new();
        r.observe(&Event::WhoEntry {
            level: 120,
            classes: "Monk".into(),
            title: String::new(),
            name: "Mirela".into(),
            race: String::new(),
            guild: String::new(),
            zone: String::new(),
        });
        r.observe(&Event::Activated {
            source: Actor::Named("Mirela".into()),
            ability: "Mercenary Area Taunt".into(),
        });
        assert_eq!(r.role("Mirela"), Some(Role::Player));

        r.observe(&Event::OthersLooted {
            looter: Actor::Named("Jabekn".into()),
            item: "a bone chip".into(),
        });
        r.observe(&Event::Activated {
            source: Actor::Named("Jabekn".into()),
            ability: "Mercenary Area Taunt".into(),
        });
        assert_eq!(r.role("Jabekn"), Some(Role::Mercenary));
    }

    #[test]
    fn roles_round_trip_through_their_names() {
        for role in [Role::Player, Role::Mercenary, Role::Pet] {
            assert_eq!(Role::parse(role.as_str()), Some(role));
        }
        assert_eq!(Role::parse("npc"), None);
    }
}
