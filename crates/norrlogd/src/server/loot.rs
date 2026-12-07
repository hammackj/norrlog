//! Loot, coin, drops, forage and the bestiary.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct LootQuery {
    /// Restrict to the current play session.
    ///
    /// Taken as a string rather than a bool so `session=1` works as well as
    /// `session=true`. A strict bool rejects the whole request for a URL a
    /// person would reasonably type, and the other overlay options here
    /// already use `1`.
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

pub(super) async fn loot(
    State(s): State<AppState>,
    Query(q): Query<LootQuery>,
) -> Json<norrlog_api::LootList> {
    let engine = s.engine.locked("engine");
    let start = engine.session_start();
    let items = engine.loot_tally_since(q.session().then_some(start));
    Json(norrlog_api::LootList {
        total: items.len(),
        items,
        // Always reported, so the UI can label the session without a second
        // request and can say when it began even while showing everything.
        session_start: start,
        session_coin_copper: engine.session_coin(),
    })
}

/// This session's coin and rate, and the total across every log on file.
///
/// The total is the history's rows for every other log, and for the one
/// being followed whichever covers more of it. Read from its start, the
/// engine is the whole log and fresher than its last flush. Read from a
/// `--since` window, it is only the window, so the log's stored rows (its
/// last whole read) stand for the log, and the engine adds only the coin
/// after the last of them. A window over a log with nothing stored has no
/// more to go on than the window: all-time is then a floor, which the next
/// whole read of the log (catch-up, once another log is followed) raises.
pub(super) async fn coin(State(s): State<AppState>) -> Json<norrlog_api::CoinReport> {
    use norrlog_core::collect::CoinKind;
    let source = crate::store::source_key(&s.log_path);
    let game = s.engine.locked("engine").game();
    // The stored reading of this log, when the engine holds only part of it.
    let baseline: Vec<crate::store::CoinRow> = match (s.life.window(), &s.store) {
        (Some(_), Some(st)) => st
            .locked("history")
            .coin_rows_of(game, &source)
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let covered = baseline.iter().map(|r| r.last).max();
    let (mut report, live) = {
        let e = s.engine.locked("engine");
        let (start, now) = (e.session_start(), e.now());
        let session = if start > 0 {
            coin_split(e.coin().by_kind_since(start))
        } else {
            norrlog_api::CoinSplit::default()
        };
        let elapsed = now - start;
        let report = norrlog_api::CoinReport {
            session_start: start,
            now,
            session,
            per_hour: (start > 0 && elapsed >= 300)
                .then(|| (session.income as f64 * 3600.0 / elapsed as f64).round() as u64),
            last_hour: e.coin().income_since(now - 3600),
            ..Default::default()
        };
        // With nothing stored to stand for the log, all of the engine's.
        let live = coin_after(e.coin(), covered.unwrap_or(i64::MIN));
        (report, live)
    };
    let stored = s
        .store
        .as_ref()
        .and_then(|st| st.locked("history").coin_rows(game, &source).ok())
        .unwrap_or_default();
    let mut all: std::collections::BTreeMap<CoinKind, u64> = Default::default();
    let mut days: std::collections::BTreeMap<i64, (u64, u64)> = Default::default();
    let mut zones: std::collections::HashMap<String, u64> = Default::default();
    for r in stored.iter().chain(&baseline).chain(&live) {
        let Some(kind) = CoinKind::parse(&r.kind) else {
            continue;
        };
        *all.entry(kind).or_default() += r.copper;
        let d = days.entry(r.day).or_default();
        if kind.income() {
            d.0 += r.copper;
            if !r.zone.is_empty() {
                *zones.entry(r.zone.clone()).or_default() += r.copper;
            }
        } else {
            d.1 += r.copper;
        }
        report.since = Some(report.since.map_or(r.first, |f| f.min(r.first)));
    }
    report.all_time = coin_split(all);
    // A window over a log with no whole read on file: all-time is a floor.
    report.partial = s.life.window().is_some()
        && !s.store.as_ref().is_some_and(|st| {
            st.locked("history")
                .source_marks()
                .is_ok_and(|m| m.contains_key(&source))
        });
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

/// The engine's coin after `t`, by day, zone and kind.
///
/// A row wholly after `t` is taken as it is. One that straddles `t` (only
/// `t`'s own day can) is split by the engine's moves, which have times
/// but no zone: what that day's moves after `t` add up to, less the rows
/// wholly after it, is filed under the straddling zone seen last. Coin in
/// the very second of `t` counts as before it, so it is never counted
/// twice.
fn coin_after(coin: &norrlog_core::collect::CoinCollector, t: i64) -> Vec<crate::store::CoinRow> {
    use norrlog_core::collect::CoinKind;
    let row = |(day, zone, kind): &(i64, String, CoinKind),
               c: &norrlog_core::collect::CoinTotal| crate::store::CoinRow {
        day: *day,
        zone: zone.clone(),
        kind: kind.as_str().to_string(),
        copper: c.copper,
        times: c.times,
        first: c.first,
        last: c.last,
    };
    let mut out = Vec::new();
    let mut straddling: std::collections::BTreeMap<CoinKind, crate::store::CoinRow> =
        Default::default();
    let mut after_on_day: std::collections::BTreeMap<CoinKind, u64> = Default::default();
    let day = norrlog_core::collect::log_day(t);
    for (key, c) in coin.totals() {
        if c.last <= t {
            continue;
        }
        if c.first > t {
            if key.0 == day {
                *after_on_day.entry(key.2).or_default() += c.copper;
            }
            out.push(row(key, c));
        } else if straddling.get(&key.2).is_none_or(|r| c.last > r.last) {
            straddling.insert(key.2, row(key, c));
        }
    }
    if !straddling.is_empty() {
        let (from, to) = (
            coin.by_kind_since(t + 1),
            coin.by_kind_since((day + 1) * 86_400),
        );
        for (kind, r) in straddling {
            let on_day =
                from.get(&kind).copied().unwrap_or(0) - to.get(&kind).copied().unwrap_or(0);
            let rest = on_day.saturating_sub(after_on_day.get(&kind).copied().unwrap_or(0));
            if rest > 0 {
                out.push(crate::store::CoinRow {
                    copper: rest,
                    first: t + 1,
                    ..r
                });
            }
        }
    }
    out
}

pub(super) fn coin_split(
    by: std::collections::BTreeMap<norrlog_core::collect::CoinKind, u64>,
) -> norrlog_api::CoinSplit {
    use norrlog_core::collect::CoinKind as K;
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

#[derive(Debug, Deserialize)]
pub(super) struct LootItemQuery {
    pub(super) item: String,
}

/// Drill into one item: which creatures dropped it, how often against how many
/// kills, where, and what it was worth.
///
/// Takes the name as a query parameter rather than a path segment: item names
/// contain slashes, apostrophes and plus signs, and routing on them means
/// fighting the encoding for no benefit.
pub(super) async fn loot_item(
    State(s): State<AppState>,
    Query(q): Query<LootItemQuery>,
) -> Response {
    let engine = s.engine.locked("engine");
    match engine.loot_detail(&q.item) {
        Some(d) => Json(d).into_response(),
        None => (StatusCode::NOT_FOUND, "no such item in this log").into_response(),
    }
}

/// Creature profiles: one per (zone, mode, difficulty, name).
///
/// Every log on file, not only the one being followed. The stored side
/// deliberately excludes the current log — those rows exist too, flushed on a
/// timer, and counting them as well as the engine's live view would double
/// every kill in the file open right now. So: history from every *other* log,
/// plus the engine for this one, which also keeps the figures current between
/// flushes rather than up to a flush interval stale.
pub(super) async fn bestiary(
    State(s): State<AppState>,
) -> Json<norrlog_core::bestiary::BestiaryReport> {
    let (mut live, live_health, game, mut seen) = {
        let e = s.engine.locked("engine");
        (
            e.bestiary_report(),
            e.bestiary_health_samples(),
            e.game(),
            e.considers_seen(),
        )
    };

    // Without the history to fill it in, a window is all there is.
    live.partial = s.life.window().is_some();
    let Some(store) = &s.store else {
        norrlog_core::bestiary::attach_considers(&mut live.npcs, &seen);
        return Json(live);
    };
    let Ok(st) = store.lock() else {
        norrlog_core::bestiary::attach_considers(&mut live.npcs, &seen);
        return Json(live);
    };
    let source = crate::store::source_key(&s.log_path);
    // Rows for other games are left out rather than pooled: the same creature
    // need not have the same health or hit as hard in both.
    let Ok((stored, stored_health)) = st.bestiary_excluding(game.slug(), &source) else {
        norrlog_core::bestiary::attach_considers(&mut live.npcs, &seen);
        return Json(live);
    };

    // The live log's considers are not on file until the next flush, and
    // once they are, this excludes them, so nothing is counted twice.
    if let Ok(stored_seen) = st.considers_excluding(game, &source) {
        for (k, (levels, rare)) in stored_seen {
            let e = seen.entry(k).or_default();
            for (level, times) in levels {
                *e.0.entry(level).or_default() += times;
            }
            e.1 |= rare;
        }
    }
    // Followed from a `--since` window, the engine holds only the window,
    // and the log's stored rows (its last whole read) are the rest. Each
    // creature takes whichever of the two saw more of it, as the coin
    // report takes whichever covers more, so nothing is counted twice; its
    // health takes the stored samples from before the window and the
    // engine's from in it. Without a whole read on file the window is all
    // there is, and the report says so.
    let mut partial = false;
    let mut live_npcs = live.npcs;
    let mut live_health = live_health;
    if let Some(start) = s.life.window() {
        let read_whole = st
            .source_marks()
            .map(|m| m.contains_key(&source))
            .unwrap_or(false);
        match st.bestiary_of(game.slug(), &source) {
            Ok((own, own_health)) if read_whole => {
                live_npcs = whichever_saw_more(live_npcs, own);
                live_health.extend(own_health.into_iter().filter(|h| h.at < start));
            }
            _ => partial = true,
        }
    }
    let health = [live_health, stored_health].concat();
    let mut npcs = norrlog_core::bestiary::merge(live_npcs.into_iter().chain(stored), &health);
    norrlog_core::bestiary::attach_considers(&mut npcs, &seen);
    Json(norrlog_core::bestiary::BestiaryReport {
        game,
        npcs,
        partial,
    })
}

/// One log's creatures from two readings of it, the engine's window and
/// the store's last whole read: for each, the reading that saw it die more
/// often (the stored one on a tie, which covers the log from its start).
fn whichever_saw_more(
    window: Vec<norrlog_core::bestiary::NpcProfile>,
    stored: Vec<norrlog_core::bestiary::NpcProfile>,
) -> Vec<norrlog_core::bestiary::NpcProfile> {
    type Key = (String, String, norrlog_core::zone::Mode, u8);
    let key = |p: &norrlog_core::bestiary::NpcProfile| -> Key {
        (p.key.to_lowercase(), p.zone.clone(), p.mode, p.difficulty)
    };
    let mut by: std::collections::HashMap<Key, norrlog_core::bestiary::NpcProfile> =
        stored.into_iter().map(|p| (key(&p), p)).collect();
    for p in window {
        match by.get(&key(&p)) {
            Some(kept) if kept.kills >= p.kills => {}
            _ => {
                by.insert(key(&p), p);
            }
        }
    }
    let mut out: Vec<_> = by.into_values().collect();
    out.sort_by_key(key);
    out
}

/// What was seen dropping from what, with the kill counts behind it.
pub(super) async fn drops(State(s): State<AppState>) -> Json<norrlog_core::drops::DropReport> {
    let engine = s.engine.locked("engine");
    Json(engine.drop_report())
}

/// What forage has yielded, per zone.
///
/// The log's own stem is the source tag, the same one every other record
/// report carries.
pub(super) async fn forage(State(s): State<AppState>) -> Json<crate::record::ForageReport> {
    // The history, not the live engine: a forage record is the whole of what
    // has ever been seen, and the engine holds only the log it is following.
    // The engine is the fallback for a daemon started without a store.
    let game = s.engine.locked("engine").game();
    if let Some(store) = &s.store {
        let st = store.locked("history");
        if let Ok(r) = st.record_reports(game) {
            return Json(r.forage);
        }
    }
    let engine = s.engine.locked("engine");
    Json(engine.record().forage("live"))
}
