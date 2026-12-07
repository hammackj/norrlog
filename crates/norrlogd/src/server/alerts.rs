//! Alert rules.

use super::*;

/// The rule set, as the engine holds it.
///
/// Served from the engine rather than the database so a rule whose regular
/// expression failed to compile comes back carrying its error — the store only
/// knows what was written, not whether it works.
pub(super) async fn alerts(State(s): State<AppState>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    Json(serde_json::json!({
        "rules": engine.alert_rules(),
        "persisted": s.store.is_some(),
    }))
}

/// Add or replace one rule.
pub(super) async fn put_alert(
    State(s): State<AppState>,
    Json(rule): Json<norrlog_core::alert::AlertRule>,
) -> Response {
    if rule.id.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "an alert needs an id").into_response();
    }
    if rule.name.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "an alert needs a name").into_response();
    }
    let Some(store) = &s.store else {
        // No history is kept: the rule lasts until norrlogd stops, which
        // `GET /api/alerts` says with `persisted: false`.
        s.engine.locked("engine").put_alert_rule(rule.clone());
        return stored_rule(&s, &rule.id);
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // History, then the engine, with the history lock held across both: a
    // rule the database refused is never live, so a restart cannot bring
    // back something different from what was shown, and two edits to one
    // rule end in the engine as they do on disk.
    let saved = with_history(store, |st| {
        st.put_alert(&rule, now)?;
        s.engine.locked("engine").put_alert_rule(rule.clone());
        Ok(())
    });
    if let Err(e) = saved {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Not saved: {e}"));
    }
    stored_rule(&s, &rule.id)
}

/// The rule as the engine holds it, so the client sees a pattern error
/// straight away rather than on the next load.
fn stored_rule(s: &AppState, id: &str) -> Response {
    let engine = s.engine.locked("engine");
    match engine.alert_rules().iter().find(|r| r.id == id) {
        Some(r) => Json(r).into_response(),
        None => (StatusCode::OK, "ok").into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct AlertIdRequest {
    pub(super) id: String,
}

/// Remove one rule. With a history database the rule leaves the engine
/// only once it has left the database: a delete that did not reach the disk
/// is an error, and the rule stays listed rather than coming back on restart.
pub(super) async fn delete_alert(
    State(s): State<AppState>,
    Json(req): Json<AlertIdRequest>,
) -> Response {
    let Some(store) = &s.store else {
        s.engine.locked("engine").remove_alert_rule(&req.id);
        return (StatusCode::OK, "ok").into_response();
    };
    let deleted = with_history(store, |st| {
        st.delete_alert(&req.id)?;
        s.engine.locked("engine").remove_alert_rule(&req.id);
        Ok(())
    });
    match deleted {
        Ok(()) => (StatusCode::OK, "ok").into_response(),
        Err(e) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Not deleted: {e}"),
        ),
    }
}

/// Run `f` with the history database, holding it throughout. A lock left
/// poisoned by an earlier panic is refused rather than written through: what
/// that panic left half-done is not something to commit on top of.
fn with_history(
    store: &Mutex<crate::store::Store>,
    f: impl FnOnce(&mut crate::store::Store) -> anyhow::Result<()>,
) -> Result<(), String> {
    match store.lock() {
        Ok(mut st) => f(&mut st).map_err(|e| format!("{e:#}")),
        Err(_) => Err("the history database is unavailable after an earlier failure".to_string()),
    }
}
