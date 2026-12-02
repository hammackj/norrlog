//! Which game-specific parts the followed game has.
//!
//! The daemon says, in its hello, from the game's profile
//! (`norrlog_core::profile`): Legends has the Plane of Sky, weekly
//! lockouts and motes; live EverQuest has none of them. Views ask here
//! rather than each holding the hello, and hide what the game does not have.

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// `None` until a daemon is attached, and from a daemon too old to say:
/// both read as every feature, as all logs were read as Legends before.
static FEATURES: RwLock<Option<Vec<String>>> = RwLock::new(None);

pub fn set(features: Option<Vec<String>>) {
    if let Ok(mut f) = FEATURES.write() {
        *f = features;
    }
}

/// The daemon was built with packet collection (the hello's `collect`).
/// Off until a daemon says so: unlike the game's features, an older daemon
/// does not have it.
static COLLECT: AtomicBool = AtomicBool::new(false);

pub fn set_collect(on: bool) {
    COLLECT.store(on, Ordering::Relaxed);
}

/// Whether the followed game has `name` (`sky`, `lockouts`, `motes`), or
/// the daemon has `collect`.
pub fn has(name: &str) -> bool {
    if name == "collect" {
        return COLLECT.load(Ordering::Relaxed);
    }
    FEATURES.read().map_or(true, |f| {
        f.as_ref().is_none_or(|f| f.iter().any(|x| x == name))
    })
}

/// Whether the player wants Plane of Sky quests followed (Settings, Quest
/// Tracker). On unless turned off.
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

/// The feature an overlay panel needs, if any.
pub fn of_panel(panel: &str) -> Option<&'static str> {
    match panel {
        "motes" => Some("motes"),
        "sky" => Some("sky"),
        "collect" => Some("questlines"),
        _ => None,
    }
}

/// Whether the followed game has what `panel` shows.
pub fn panel_shown(panel: &str) -> bool {
    of_panel(panel).is_none_or(has) && (panel != "sky" || sky_wanted())
}

/// The feature a tab needs, if any: Packets, a daemon that collects. (The
/// Quest Tracker has quest lines in live EverQuest, and Plane of Sky in
/// Legends, so every game has it.)
pub fn of_tab(tab: &str) -> Option<&'static str> {
    (tab == "packets").then_some("collect")
}

#[cfg(test)]
mod tests {
    /// Packets needs a daemon that says it collects; one that says nothing
    /// (older, or a release build) does not, unlike the game's features.
    #[test]
    fn packets_only_with_a_collecting_daemon() {
        super::set_collect(false);
        assert!(super::of_tab("packets").is_some_and(|f| !super::has(f)));
        super::set_collect(true);
        assert!(super::of_tab("packets").is_some_and(super::has));
        super::set_collect(false);
    }

    #[test]
    fn unknown_reads_as_all_and_a_list_hides_the_rest() {
        super::set(None);
        assert!(super::has("sky"));
        super::set(Some(vec!["motes".into()]));
        assert!(super::has("motes") && !super::has("sky") && !super::has("lockouts"));
        assert!(super::panel_shown("motes") && !super::panel_shown("sky"));
        assert!(super::panel_shown("meter"));
        super::set(Some(vec![]));
        assert!(!super::panel_shown("motes") && super::panel_shown("others"));
        super::set(None);

        // One test, as both read the same globals: turning Plane of Sky off
        // hides its panel but not the Quest Tracker tab.
        super::set_sky_wanted(false);
        assert!(!super::sky_tracked() && !super::panel_shown("sky"));
        assert!(super::of_tab("quests").is_none_or(super::has));
        super::set_sky_wanted(true);
        assert!(super::sky_tracked() && super::panel_shown("sky"));
    }
}
