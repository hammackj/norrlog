//! Loot and coin: the engine's reading of the followed log, and what the
//! history keeps of the character's other logs (an alias's, an older one).

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct LootQuery {
    /// Restrict to the current play session. A string so `session=1` works
    /// as well as `session=true`.
    #[serde(default)]
    pub(super) session: Option<String>,
}

impl LootQuery {
    fn session(&self) -> bool {
        matches!(
            self.session.as_deref(),
            Some("1") | Some("true") | Some("yes") | Some("")
        )
    }
}

/// `GET /api/loot[?session=1]`: every item seen dropping, taken or left.
pub(super) async fn loot(
    State(s): State<AppState>,
    Query(q): Query<LootQuery>,
) -> Json<norrlog_api::LootList> {
    let (mine, start, coin) = {
        let e = s.engine.locked("engine");
        (e.sightings(), e.session_start(), e.session_coin())
    };
    // Other logs are never this session's.
    let items = if q.session() {
        crate::engine::loot_tally(&[&mine], Some(start))
    } else {
        let others = others(&s);
        let mut all: Vec<&crate::engine::Sightings> = vec![&mine];
        all.extend(others.iter().map(|x| &x.sightings));
        crate::engine::loot_tally(&all, None)
    };
    Json(norrlog_api::LootList {
        total: items.len(),
        items,
        // Always reported, so the UI can label the session from either list.
        session_start: start,
        session_coin_copper: coin,
    })
}

#[derive(Debug, Deserialize)]
pub(super) struct LootItemQuery {
    pub(super) item: String,
}

/// `GET /api/loot/item?item=`: which creatures dropped one item, how often
/// against how many kills, where, and what it was worth. A query parameter,
/// not a path segment: item names hold slashes, apostrophes and plus signs.
pub(super) async fn loot_item(
    State(s): State<AppState>,
    Query(q): Query<LootItemQuery>,
) -> Response {
    let mine = s.engine.locked("engine").sightings();
    let others = others(&s);
    let mut all: Vec<&crate::engine::Sightings> = vec![&mine];
    all.extend(others.iter().map(|x| &x.sightings));
    match crate::engine::loot_detail(&all, &q.item) {
        Some(d) => Json(d).into_response(),
        None => api_error(StatusCode::NOT_FOUND, "no such item in this log"),
    }
}

/// The character's other logs' extras.
pub(super) fn others(s: &AppState) -> Vec<std::sync::Arc<crate::extras::LogExtras>> {
    crate::extras::others(s.store.as_ref(), &crate::store::source_key(&s.log_path))
}

/// `GET /api/coin`: this session's coin and rate, and the totals by day and
/// zone over the followed log and the character's other logs.
pub(super) async fn coin(State(s): State<AppState>) -> Json<norrlog_api::CoinReport> {
    let others = others(&s);
    let e = s.engine.locked("engine");
    let (start, now) = (e.session_start(), e.now());
    let session = if start > 0 {
        coin_split(e.coin().by_kind_since(start))
    } else {
        norrlog_api::CoinSplit::default()
    };
    let elapsed = now - start;
    let mut report = norrlog_api::CoinReport {
        session_start: start,
        now,
        session,
        per_hour: (start > 0 && elapsed >= 300)
            .then(|| (session.income as f64 * 3600.0 / elapsed as f64).round() as u64),
        last_hour: e.coin().income_since(now - 3600),
        all_time: norrlog_api::CoinSplit::default(),
        partial: s.life.windowed(),
        ..Default::default()
    };
    let mut days: std::collections::BTreeMap<i64, (u64, u64)> = Default::default();
    let mut zones: HashMap<String, u64> = Default::default();
    let mut all: std::collections::BTreeMap<norrlog_core::coin::CoinKind, u64> = Default::default();
    let rows = e
        .coin()
        .totals()
        .iter()
        .map(|((day, zone, kind), c)| (*day, zone, *kind, c))
        .chain(others.iter().flat_map(|x| {
            x.coin
                .iter()
                .map(|(day, zone, kind, c)| (*day, zone, *kind, c))
        }));
    for (day, zone, kind, c) in rows {
        *all.entry(kind).or_default() += c.copper;
        let d = days.entry(day).or_default();
        if kind.income() {
            d.0 += c.copper;
            if !zone.is_empty() {
                *zones.entry(zone.clone()).or_default() += c.copper;
            }
        } else {
            d.1 += c.copper;
        }
        report.since = Some(report.since.map_or(c.first, |f| f.min(c.first)));
    }
    report.all_time = coin_split(all);
    report.days = days
        .into_iter()
        .rev()
        .take(14)
        .map(|(day, (income, spent))| norrlog_api::CoinDay {
            date: log_date(day),
            income,
            spent,
        })
        .collect();
    let mut zones: Vec<norrlog_api::CoinZone> = zones
        .into_iter()
        .map(|(zone, income)| norrlog_api::CoinZone { zone, income })
        .collect();
    zones.sort_by(|a, b| b.income.cmp(&a.income).then(a.zone.cmp(&b.zone)));
    zones.truncate(8);
    report.zones = zones;
    Json(report)
}

pub(super) fn coin_split(
    by: std::collections::BTreeMap<norrlog_core::coin::CoinKind, u64>,
) -> norrlog_api::CoinSplit {
    use norrlog_core::coin::CoinKind as K;
    let get = |k| by.get(&k).copied().unwrap_or(0);
    let split = norrlog_api::CoinSplit {
        corpse: get(K::Corpse),
        autosold: get(K::AutoSold),
        merchant: get(K::Merchant),
        spent: get(K::Spent),
        income: 0,
    };
    norrlog_api::CoinSplit {
        income: split.corpse + split.autosold + split.merchant,
        ..split
    }
}

/// `YYYY-MM-DD` for a day number of the log's clock.
pub(super) fn log_date(day: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(day * 86_400)
        .map(|t| format!("{:04}-{:02}-{:02}", t.year(), t.month() as u8, t.day()))
        .unwrap_or_default()
}

/// `GET /api/crawls`: dungeon crawls by dungeon, tier and level band, over
/// the followed log and the character's other logs.
pub(super) async fn crawls(State(s): State<AppState>) -> Json<norrlog_api::CrawlReport> {
    // Log time is the player's clock read as UTC; see `lockouts`.
    let wall = chrono::Local::now().naive_local().and_utc().timestamp();
    let (mut runs, mut timeline, now, week_start) = {
        let e = s.engine.locked("engine");
        let now = e.now().max(wall);
        let week = e.lockout_report(now, &[]).week_start;
        (e.crawl_runs(), e.level_log().to_vec(), now, week)
    };
    for x in others(&s) {
        runs.extend(x.crawls.iter().cloned());
        timeline.extend(x.levels.iter().copied());
    }
    // One character's logs, so one level timeline: a run in a log that
    // stated no level near it takes the one another log stated last.
    norrlog_core::crawl::level_runs(&mut runs, &mut timeline);
    let groups = norrlog_core::crawl::summarize(&runs);
    let (count, motes) = (
        runs.len() as u32,
        runs.iter().map(|r| r.total_motes()).sum(),
    );
    runs.sort_by_key(|a| std::cmp::Reverse(a.completed));
    Json(norrlog_api::CrawlReport {
        groups,
        runs: count,
        motes,
        every: runs,
        now,
        week_start,
    })
}

/// `GET /api/lockouts`: the raid grid by tier and the week's void rewards,
/// over the followed log and the character's other logs.
pub(super) async fn lockouts(State(s): State<AppState>) -> Json<norrlog_api::LockoutReport> {
    let others = others(&s);
    let trackers: Vec<&norrlog_core::lockout::LockoutTracker> =
        others.iter().map(|x| &x.lockouts).collect();
    let e = s.engine.locked("engine");
    // The weeks and days are of now, not of the followed log's last line,
    // which can be days old when another log is the one being played. Log
    // times are the player's clock read as UTC, and the game runs on this
    // machine, so its local clock is the log's.
    let wall = chrono::Local::now().naive_local().and_utc().timestamp();
    let mut report = e.lockout_report(e.now().max(wall), &trackers);
    let mut runs = e.crawl_runs();
    drop(e);
    for x in &others {
        runs.extend(x.crawls.iter().cloned());
    }
    let steps = norrlog_core::crawl::reincarnation_steps(&runs, report.week_start);
    let held = super::sky::held_by_character(&s);
    for r in &mut report.reincarnation {
        if r.kind == "dungeon" {
            r.set_steps(steps.clone());
        }
        r.held = held.as_ref().map(|h| {
            h.get(&norrlog_core::items::match_key(&r.token))
                .copied()
                .unwrap_or(0)
        });
    }
    Json(report)
}

/// `?since=`: the stamp of the report the asker holds.
#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct BestiarySince {
    #[serde(default)]
    since: String,
}

/// The last report made and its stamp: it is rebuilt only when the stamp
/// moves, and an asker holding that stamp gets `unchanged` and no rows.
fn bestiary_cache() -> &'static Mutex<Option<std::sync::Arc<norrlog_api::BestiaryReport>>> {
    static C: std::sync::OnceLock<Mutex<Option<std::sync::Arc<norrlog_api::BestiaryReport>>>> =
        std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

/// `GET /api/bestiary`: every creature the character has fought, over the
/// followed log and its other logs, an alias's melee filed under the main.
pub(super) async fn bestiary(
    State(s): State<AppState>,
    Query(q): Query<BestiarySince>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let others =
        crate::extras::others_stamped(s.store.as_ref(), &crate::store::source_key(&s.log_path));
    let server = s
        .log_path
        .to_str()
        .and_then(norrlog_core::Parser::identity_from_filename)
        .map(|(_, server)| server);
    let list = crate::aliases::load();
    let (engine_stamp, game) = {
        let e = s.engine.locked("engine");
        (e.loot_stamp(), e.game())
    };
    let stamp = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        engine_stamp.hash(&mut h);
        s.log_path.hash(&mut h);
        format!("{list:?}").hash(&mut h);
        for (k, _) in &others {
            k.hash(&mut h);
        }
        format!("{:016x}", h.finish())
    };
    if !q.since.is_empty() && q.since == stamp {
        return Json(norrlog_api::BestiaryReport {
            game,
            stamp,
            unchanged: true,
            ..Default::default()
        })
        .into_response();
    }
    let cached = bestiary_cache().locked("bestiary cache").clone();
    if let Some(r) = cached.filter(|r| r.stamp == stamp) {
        return Json(&*r).into_response();
    }
    let (report, health, considers, mine) = {
        let e = s.engine.locked("engine");
        (
            e.bestiary_report(),
            e.bestiary_health_samples(),
            e.considers_seen().clone(),
            e.sightings(),
        )
    };
    let mut health = health;
    let mut considers = considers;
    let mut profiles = report.npcs;
    for (_, x) in &others {
        profiles.extend(x.bestiary.iter().cloned());
        health.extend(x.health.iter().cloned());
        for (k, (levels, rare)) in &x.considers {
            let e = considers.entry(k.clone()).or_default();
            for (l, n) in levels {
                *e.0.entry(*l).or_default() += n;
            }
            e.1 |= *rare;
        }
    }
    // An alias is the same character: its melee rows are filed under the
    // main name, so the merge folds them with the main's.
    if let Some(server) = &server {
        for p in &mut profiles {
            for m in &mut p.melee {
                m.character = crate::aliases::main_name(&list, &m.character, server);
            }
        }
    }
    let mut npcs = norrlog_core::bestiary::merge(profiles, &health);
    norrlog_core::bestiary::attach_considers(&mut npcs, &considers);
    let mut all: Vec<&crate::engine::Sightings> = vec![&mine];
    all.extend(others.iter().map(|(_, x)| &x.sightings));
    crate::engine::attach_drops(&mut npcs, &all);
    let r = std::sync::Arc::new(norrlog_api::BestiaryReport {
        game,
        npcs,
        stamp,
        ..Default::default()
    });
    *bestiary_cache().locked("bestiary cache") = Some(std::sync::Arc::clone(&r));
    Json(&*r).into_response()
}
