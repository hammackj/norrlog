//! The stored history: every fight history.db keeps for the followed
//! character, from every log read so far.
//!
//! `/api/encounters` lists the fights of the log being followed, because
//! that is all the engine holds, and only those have detail (meters, the
//! breakdowns, the death log). After a switch to a new log, or once the
//! client starts a new one, the earlier fights are still in history.db but
//! no longer show up there. This lists them, as the summaries the database
//! keeps. Each row says which logs hold the fight and, where the followed
//! log is one of them, the id that `/api/encounters/{id}` answers to. A row
//! with no id has no detail until its log is followed again.

use super::fights::build_matches;
use super::*;
use crate::locks::Guarded;

#[derive(Debug, Deserialize)]
pub(super) struct StoredQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    /// Case-insensitive substring of the title.
    search: Option<String>,
    /// Case-insensitive substring of the zone.
    zone: Option<String>,
    /// Only fights that ended at or after this unix time.
    since: Option<i64>,
    /// Only fights that started at or before this unix time.
    until: Option<i64>,
    /// Only fights at least this many seconds long.
    min_duration: Option<i64>,
    /// Classes that fought it, in any order: "war/dru/brd".
    build: Option<String>,
    /// Instance tier, 0-4.
    difficulty: Option<u8>,
}

impl StoredQuery {
    fn keeps(&self, e: &crate::store::StoredEncounter) -> bool {
        let has = |hay: &str, needle: &Option<String>| {
            needle
                .as_deref()
                .is_none_or(|n| hay.to_lowercase().contains(&n.to_lowercase()))
        };
        has(&e.title, &self.search)
            && has(&e.zone, &self.zone)
            && self.since.is_none_or(|t| e.end >= t)
            && self.until.is_none_or(|t| e.start <= t)
            && self.min_duration.is_none_or(|d| e.duration >= d)
            && self.difficulty.is_none_or(|d| e.difficulty == d)
            && self
                .build
                .as_deref()
                .is_none_or(|want| build_matches(want, &e.build))
    }
}

/// `GET /api/encounters/stored`: the stored fights, newest first, filtered
/// and paged like `/api/encounters`.
pub(super) async fn stored_encounters(
    State(s): State<AppState>,
    Query(q): Query<StoredQuery>,
) -> Response {
    let Some(store) = &s.store else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "no history is kept by this daemon",
        )
            .into_response();
    };
    // History, then the engine: nothing takes them the other way round.
    let rows = match store.lock() {
        Ok(st) => st.stored_encounters(),
        Err(_) => Err(anyhow::anyhow!("the history lock is poisoned")),
    };
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("history could not be read: {e}"),
            )
                .into_response()
        }
    };
    let kept: Vec<_> = rows.into_iter().filter(|(e, _)| q.keeps(e)).collect();
    let total = kept.len();
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(100).min(1000);
    let page: Vec<_> = kept.into_iter().skip(offset).take(limit).collect();

    let engine = s.engine.locked("engine");
    let live: HashMap<(i64, String), u64> = engine
        .encounters()
        .iter()
        .map(|e| ((e.start, e.title()), e.id))
        .collect();
    let encounters: Vec<_> = page
        .into_iter()
        .map(|(e, sources)| {
            let id = live.get(&(e.start, e.title.clone())).copied();
            serde_json::json!({
                "start": e.start,
                "end": e.end,
                "title": e.title,
                "zone": e.zone,
                "duration": e.duration,
                "your_damage": e.your_damage,
                "your_dps": e.your_dps,
                "total_damage": e.total_damage,
                "kills": e.kills,
                "deaths": e.deaths,
                "build": e.build,
                "difficulty": e.difficulty,
                "sources": sources,
                "id": id,
            })
        })
        .collect();
    Json(serde_json::json!({ "total": total, "offset": offset, "encounters": encounters }))
        .into_response()
}
