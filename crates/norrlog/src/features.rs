//! Which game-specific parts the followed game has, and which the player
//! wants.
//!
//! Legends has the Plane of Sky quests and motes; live EverQuest has
//! neither. The daemon names the game in its hello; views ask here rather
//! than each holding the hello, and hide what the game does not have.

use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the followed log is EverQuest Legends. On until a daemon says
/// otherwise, as a log of unknown game is read with Legends' rules.
static LEGENDS: AtomicBool = AtomicBool::new(true);

/// Set from the hello's `game` slug.
pub fn set_game(slug: &str) {
    LEGENDS.store(slug != "everquest", Ordering::Relaxed);
}

/// Whether the followed game has `name` (`sky`, `motes`).
pub fn has(name: &str) -> bool {
    match name {
        "sky" | "motes" | "crawls" | "lockouts" => LEGENDS.load(Ordering::Relaxed),
        _ => true,
    }
}

/// Whether the player wants Plane of Sky quests followed (Settings). On
/// unless turned off.
static SKY_WANTED: AtomicBool = AtomicBool::new(true);

pub fn set_sky_wanted(on: bool) {
    SKY_WANTED.store(on, Ordering::Relaxed);
}

pub fn sky_wanted() -> bool {
    SKY_WANTED.load(Ordering::Relaxed)
}

/// Whether Plane of Sky quests are shown and asked for: the game has them
/// and the player has not turned them off.
pub fn sky_tracked() -> bool {
    has("sky") && sky_wanted()
}

/// The feature a tab needs, if any: the Quests tab is the Plane of Sky's.
pub fn tab_shown(tab: &str) -> bool {
    match tab {
        "quests" => sky_tracked(),
        "lockouts" => has("lockouts"),
        "motes" => has("motes"),
        "crawls" => has("crawls"),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    /// One test, as all of it reads the same globals.
    #[test]
    fn sky_needs_legends_and_the_player_s_word() {
        super::set_game("everquest-legends");
        assert!(super::has("motes") && super::sky_tracked());
        assert!(super::tab_shown("quests") && super::tab_shown("loot"));
        super::set_sky_wanted(false);
        assert!(!super::sky_tracked() && !super::tab_shown("quests"));
        super::set_sky_wanted(true);
        super::set_game("everquest");
        assert!(!super::has("sky") && !super::has("motes"));
        assert!(!super::tab_shown("lockouts") && !super::tab_shown("crawls"));
        assert!(!super::tab_shown("quests") && super::tab_shown("loot"));
        super::set_game("everquest-legends");
    }
}
