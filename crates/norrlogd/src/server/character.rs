//! The character: class levels, classes, procs, charm and spell lookups.

use super::*;

/// Everything that fired on its own, and how often per minute of combat.
pub(super) async fn procs(State(s): State<AppState>) -> Json<norrlog_core::procs::ProcReport> {
    Json(s.engine.locked("engine").proc_report())
}

/// What level each class in the loadout is.
///
/// Classes level independently, so one number cannot describe a loadout.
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

/// Charm state and recent charm failures, for the resist overlay.
pub(super) async fn charm(State(s): State<AppState>) -> Json<crate::engine::CharmReport> {
    let engine = s.engine.locked("engine");
    Json(engine.charm_report())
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

/// One spell, for a tooltip: which classes can cast it and at what level,
/// from the local spell file.
pub(super) async fn spell_lookup(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let name = q.get("name").cloned().unwrap_or_default();
    if name.trim().is_empty() {
        return Json(serde_json::json!({ "name": name, "source": "unknown" })).into_response();
    }

    // What this binary knows by itself, from spells_us.txt.
    let local = {
        let engine = s.engine.locked("engine");
        let db = engine.spell_db();
        let base = norrlog_core::spell::base_spell_name(&name);
        let mut ids = db.candidates_for_name(&name).to_vec();
        if ids.is_empty() {
            ids = db.candidates_for_name(base).to_vec();
        }
        ids.first().and_then(|&i| db.get(i)).map(|sp| {
            serde_json::json!({
                "id": sp.id,
                "name": sp.name,
                "is_charm": sp.is_charm,
                "classes": db.class_levels_for_name(&sp.name),
            })
        })
    };

    let source = if local.is_some() { "local" } else { "unknown" };
    Json(serde_json::json!({
        "name": name,
        "source": source,
        "local": local,
    }))
    .into_response()
}
