//! What each log saw of loot, coin and the Sky quests, kept in the history
//! so a character's other logs count beside the one followed: an alias's
//! (see `aliases`), or an older log of the same name.
//!
//! Written by `flush_history` on a whole read, when the engine's
//! [`Engine::loot_stamp`] has moved; read by the loot, coin and Sky routes.

use crate::engine::{Engine, Sightings};
use crate::locks::Guarded;
use norrlog_core::coin::{CoinKind, CoinTotal};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// One log's extras.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LogExtras {
    pub sightings: Sightings,
    /// Coin by (day, zone, kind).
    pub coin: Vec<(i64, String, CoinKind, CoinTotal)>,
    /// Sky items by `norrlog_core::items::match_key`: how many reached the
    /// bags, and how many were handed in.
    pub sky: Vec<(String, u32, u32)>,
    /// Dungeon crawls completed.
    #[serde(default)]
    pub crawls: Vec<norrlog_core::crawl::CrawlRun>,
    /// Every level the log stated, with its time.
    #[serde(default)]
    pub levels: Vec<(i64, u32)>,
    /// Raid kills, void rewards and their tasks.
    #[serde(default)]
    pub lockouts: norrlog_core::lockout::LockoutTracker,
    /// Every creature the log fought (drops not joined), its health samples
    /// and what considers said, for the bestiary to merge across logs.
    #[serde(default)]
    pub bestiary: Vec<norrlog_core::bestiary::NpcProfile>,
    #[serde(default)]
    pub health: Vec<norrlog_core::bestiary::HealthSample>,
    #[serde(default)]
    pub considers: norrlog_core::bestiary::ConsiderSeen,
}

impl LogExtras {
    pub fn of(e: &Engine) -> LogExtras {
        LogExtras {
            sightings: e.sightings(),
            coin: e
                .coin()
                .totals()
                .iter()
                .map(|((day, zone, kind), t)| (*day, zone.clone(), *kind, *t))
                .collect(),
            sky: e.sky_balances(),
            crawls: e.crawl_runs(),
            levels: e.level_log().to_vec(),
            lockouts: e.lockouts().clone(),
            bestiary: e.bestiary_report().npcs,
            health: e.bestiary_health_samples(),
            considers: e.considers_seen().clone(),
        }
    }
}

/// Parsed rows, by (source, stamp), so a large log's row is not parsed
/// again on every request.
type Cache = Mutex<HashMap<String, (String, Arc<LogExtras>)>>;

fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Every other log's extras of the store's character: `followed` is the
/// engine's own, and left out.
pub fn others(
    store: Option<&Arc<Mutex<crate::store::Store>>>,
    followed: &str,
) -> Vec<Arc<LogExtras>> {
    others_stamped(store, followed)
        .into_iter()
        .map(|(_, x)| x)
        .collect()
}

/// [`others`], each with its source and stored stamp (`source=stamp`), so a
/// route can tell when none of them has moved.
pub fn others_stamped(
    store: Option<&Arc<Mutex<crate::store::Store>>>,
    followed: &str,
) -> Vec<(String, Arc<LogExtras>)> {
    let Some(store) = store else {
        return Vec::new();
    };
    let rows = match store.locked("history").log_extras_except(followed) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let mut c = cache().locked("extras cache");
    let mut out = Vec::new();
    for (source, stamp, data) in rows {
        if let Some((s, x)) = c.get(&source) {
            if *s == stamp {
                out.push((format!("{source}={stamp}"), Arc::clone(x)));
                continue;
            }
        }
        if let Ok(x) = serde_json::from_str::<LogExtras>(&data) {
            let x = Arc::new(x);
            out.push((format!("{source}={stamp}"), Arc::clone(&x)));
            c.insert(source, (stamp, x));
        }
    }
    out
}
