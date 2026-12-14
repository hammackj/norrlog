//! Which game-specific parts the followed game has.
//!
//! The daemon says, in its hello, from the game's profile
//! (`norrlog_core::profile`): Legends has weekly lockouts and motes; live
//! EverQuest has neither. Views ask here rather than each holding the hello,
//! and hide what the game does not have.

use std::sync::RwLock;

/// `None` until a daemon is attached, and from a daemon too old to say:
/// both read as every feature, as all logs were read as Legends before.
static FEATURES: RwLock<Option<Vec<String>>> = RwLock::new(None);

pub fn set(features: Option<Vec<String>>) {
    if let Ok(mut f) = FEATURES.write() {
        *f = features;
    }
}

/// Whether the followed game has `name` (`lockouts`, `motes`, ...).
pub fn has(name: &str) -> bool {
    FEATURES.read().map_or(true, |f| {
        f.as_ref().is_none_or(|f| f.iter().any(|x| x == name))
    })
}

/// The feature an overlay panel needs, if any.
pub fn of_panel(panel: &str) -> Option<&'static str> {
    match panel {
        "motes" => Some("motes"),
        _ => None,
    }
}

/// Whether the followed game has what `panel` shows.
pub fn panel_shown(panel: &str) -> bool {
    of_panel(panel).is_none_or(has)
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_reads_as_all_and_a_list_hides_the_rest() {
        super::set(None);
        assert!(super::has("lockouts"));
        super::set(Some(vec!["motes".into()]));
        assert!(super::has("motes") && !super::has("lockouts"));
        assert!(super::panel_shown("motes"));
        assert!(super::panel_shown("meter"));
        super::set(Some(vec![]));
        assert!(!super::panel_shown("motes") && super::panel_shown("others"));
        super::set(None);
    }
}
