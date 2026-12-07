//! The character: experience, levels, AAs, lockouts, tasks and the other
//! per-character reports.

use super::*;

/// Level-progression analysis: per-level history, best zones, best mobs.
/// Everything that fired on its own, and how often per minute of combat.
pub(super) async fn procs(State(s): State<AppState>) -> Json<norrlog_core::procs::ProcReport> {
    Json(s.engine.locked("engine").proc_report())
}

pub(super) async fn experience(State(s): State<AppState>) -> Json<crate::engine::ExperienceReport> {
    let engine = s.engine.locked("engine");
    let now = engine.now();
    Json(engine.experience_report(now))
}

/// What level each class in the loadout is.
///
/// Separate from `/api/experience`, which reports progress through whatever
/// level the client last announced. Classes level independently here, so one
/// number cannot describe a loadout.
pub(super) async fn class_levels(
    State(s): State<AppState>,
) -> Json<norrlog_core::classlevel::ClassLevelReport> {
    let engine = s.engine.locked("engine");
    Json(engine.class_level_report())
}

#[derive(Debug, Deserialize)]
pub(super) struct ClassLevelBody {
    /// Class abbreviation, e.g. "WAR".
    pub(super) class: String,
    pub(super) level: u32,
}

/// Record a level the player read off their own character sheet.
///
/// Persisted, because it is the answer to the cases inference cannot reach —
/// and because retyping it after every restart would be absurd.
///
/// Saved first, then applied: a correction the database refused would show
/// as made and then be gone at the next start. The database stays locked
/// until it is applied, so two corrections at once are applied in the order
/// they were saved, and the level shown is the one a restart reads. A refusal is an error status
/// with the reason, and the engine is left as it was. With no history kept
/// at all (no data directory), the level is applied for this run and the
/// answer says it was not saved, as the settings endpoints do.
pub(super) async fn set_class_level(
    State(s): State<AppState>,
    Json(body): Json<ClassLevelBody>,
) -> Response {
    let Some(class) = norrlog_core::class::parse_class_list(&body.class)
        .into_iter()
        .next()
    else {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("unknown class {:?}", body.class),
        );
    };
    let (cap, at) = {
        let engine = s.engine.locked("engine");
        (engine.level_cap(), engine.now())
    };
    if body.level == 0 || body.level > cap {
        return api_error(StatusCode::BAD_REQUEST, format!("a level from 1 to {cap}"));
    }
    let apply = || {
        s.engine
            .locked("engine")
            .set_stated_level(class, body.level, at);
    };
    let Some(store) = &s.store else {
        apply();
        return saved_or_not(Err(anyhow::anyhow!(
            "no history is kept, so it lasts until norrlogd stops"
        )));
    };
    // History, then the engine: nothing takes them the other way round.
    let saved = match store.lock() {
        Ok(mut st) => st
            .put_class_level(class.abbrev(), body.level, at)
            .map(|()| {
                #[cfg(test)]
                between_save_and_apply();
                apply();
                drop(st);
            })
            .map_err(|e| e.to_string()),
        Err(_) => Err("the history database is unavailable after an earlier failure".to_string()),
    };
    match saved {
        Ok(()) => {
            Json(serde_json::json!({"ok": true, "class": class.abbrev(), "level": body.level}))
                .into_response()
        }
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Not saved: {e}")),
    }
}

/// Run once, by the next correction, after it is saved and before it is
/// applied: where a second writer can be let in to test the ordering.
#[cfg(test)]
pub(super) static BETWEEN: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
fn between_save_and_apply() {
    let hook = BETWEEN.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(hook) = hook {
        hook();
    }
}

/// Weekly/daily boss lockouts, as a boss x difficulty grid.
pub(super) async fn lockouts(
    State(s): State<AppState>,
) -> Json<norrlog_core::lockout::LockoutReport> {
    let engine = s.engine.locked("engine");
    let now = engine.now();
    Json(engine.lockout_report(now))
}

/// Missions' replay timers: those still running and those run out within
/// a day.
pub(super) async fn missions(State(s): State<AppState>) -> Json<norrlog_api::ReplayReport> {
    let engine = s.engine.locked("engine");
    let now = engine.now();
    Json(engine.replay_report(now))
}

/// Tradeskill progress, combines and component use.
pub(super) async fn tradeskills(
    State(s): State<AppState>,
) -> Json<norrlog_core::tradeskill::TradeskillReport> {
    let engine = s.engine.locked("engine");
    Json(engine.tradeskill_report())
}

#[derive(Debug, Deserialize)]
pub(super) struct XpBarRequest {
    /// What the bar shows now, in percent; `null` forgets the reading.
    pub(super) percent: Option<f64>,
}

/// `POST /api/xp-bar`: what the experience bar shows now. The log prints
/// gains, never the bar, so its count falls short of a level it did not see
/// begin; this sets the figure the count goes on from, until the level
/// changes. Answers with the experience summary as it now stands.
///
/// Set for this run either way; a reading the history database refused is
/// an error status saying so ("Changed for now, but not saved"), as the
/// settings endpoints answer, so a client can tell it from a saved one. The
/// database is held from the change to the save, so two readings at once
/// are saved in the order they were made.
pub(super) async fn put_xp_bar(
    State(s): State<AppState>,
    Json(req): Json<XpBarRequest>,
) -> Response {
    if req.percent.is_some_and(|p| !(0.0..=100.0).contains(&p)) {
        return (
            StatusCode::BAD_REQUEST,
            "the bar is between 0 and 100 percent",
        )
            .into_response();
    }
    // History, then the engine: nothing takes them the other way round.
    let mut history = s.store.as_ref().map(|st| st.lock());
    let (bar, snap) = {
        let mut engine = s.engine.locked("engine");
        // A reading that is not a number; JSON cannot carry one, and the
        // range check above refuses it, so this is the engine's own word.
        let bar = match engine.set_xp_bar(req.percent) {
            Ok(bar) => bar,
            Err(e) => return api_error(StatusCode::BAD_REQUEST, e.to_string()),
        };
        (bar, engine.snapshot(crate::SNAPSHOT_RECENT))
    };
    let exp = serde_json::to_value(&snap.exp).unwrap_or_default();
    // Out at once rather than on the next log line, which in town could be
    // minutes away.
    *s.snapshot.writing("snapshot") = snap;
    let _ = s.updates.send(());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let saved = match history.as_mut() {
        None => Err("no history is kept, so it lasts until norrlogd stops".to_string()),
        Some(Ok(st)) => st.put_xp_bar(bar, now).map_err(|e| e.to_string()),
        Some(Err(_)) => {
            Err("the history database is unavailable after an earlier failure".to_string())
        }
    };
    drop(history);
    match saved {
        Ok(()) => Json(exp).into_response(),
        Err(e) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Changed for now, but not saved: {e}"),
        ),
    }
}

/// Assigned tasks with step counts, and achievements earned.
pub(super) async fn tasks(State(s): State<AppState>) -> Json<norrlog_core::task::TaskReport> {
    let engine = s.engine.locked("engine");
    Json(engine.task_report())
}

/// Seed a task's objectives. The client never reports them, so this is the
/// only way they can ever be known.
pub(super) async fn define_task(
    State(s): State<AppState>,
    Json(def): Json<norrlog_core::task::TaskDef>,
) -> Response {
    let saved = s.engine.locked("engine").define_task(def);
    saved_or_not(saved)
}

/// Private conversations, threaded by correspondent.
pub(super) async fn tells(State(s): State<AppState>) -> Json<norrlog_core::tells::TellReport> {
    let engine = s.engine.locked("engine");
    Json(engine.tell_report())
}

/// Charm state and recent charm failures, for the resist overlay.
pub(super) async fn charm(State(s): State<AppState>) -> Json<crate::engine::CharmReport> {
    let engine = s.engine.locked("engine");
    Json(engine.charm_report())
}

/// The AA catalogue read from `/alt list`.
pub(super) async fn aa(State(s): State<AppState>) -> Json<norrlog_core::aa::AaReport> {
    let engine = s.engine.locked("engine");
    Json(engine.aa_report())
}

#[derive(Debug, Deserialize)]
pub(super) struct ClassQuery {
    /// Return every class with evidence, not just the chosen trio. The trio is
    /// a judgement call; seeing what it rejected is how you check it.
    #[serde(default)]
    pub(super) all: bool,
}

pub(super) async fn classes(
    State(s): State<AppState>,
    Query(q): Query<ClassQuery>,
) -> Json<serde_json::Value> {
    if q.all {
        let engine = s.engine.locked("engine");
        return Json(serde_json::json!({ "ranked": engine.class_ranking() }));
    }
    let snap = s.snapshot.reading("snapshot");
    Json(serde_json::json!({ "current": snap.classes }))
}

// ---------------------------------------------------------------------------
// Typed endpoints (norrlog-api)
// ---------------------------------------------------------------------------
