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
    {
        let mut engine = s.engine.locked("engine");
        engine.put_alert_rule(rule.clone());
    }
    if let Some(store) = &s.store {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Err(e) = store.locked("history").put_alert(&rule, now) {
            // The rule is live either way; say plainly that it will not
            // survive a restart rather than pretend it saved.
            return (StatusCode::OK, format!("active, but not saved: {e}")).into_response();
        }
    }
    // Hand back the stored rule so the client sees a pattern error straight
    // away rather than on the next load.
    let engine = s.engine.locked("engine");
    match engine.alert_rules().iter().find(|r| r.id == rule.id) {
        Some(r) => Json(r).into_response(),
        None => (StatusCode::OK, "ok").into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct AlertIdRequest {
    pub(super) id: String,
}

pub(super) async fn delete_alert(
    State(s): State<AppState>,
    Json(req): Json<AlertIdRequest>,
) -> Response {
    {
        let mut engine = s.engine.locked("engine");
        engine.remove_alert_rule(&req.id);
    }
    if let Some(store) = &s.store {
        let _ = store.locked("history").delete_alert(&req.id);
    }
    (StatusCode::OK, "ok").into_response()
}
