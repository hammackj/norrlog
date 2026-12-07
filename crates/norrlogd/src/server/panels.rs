//! Panels saved by the app.

use super::*;

/// A panel id: what an app names its panel by, kept to a URL-safe word.
pub(super) fn panel_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Rows a panel may carry. The overlay sits over the game; a panel longer
/// than this is a list, and a list belongs in the app's own window.
pub(super) const PANEL_ROWS: usize = 8;

/// `PUT /api/panels/{id}`: put a panel up, or refresh it.
pub(super) async fn panel_put(
    State(s): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(mut p): Json<norrlog_api::Panel>,
) -> Response {
    if !panel_id_ok(&id) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "a panel id is 1-64 of A-Z a-z 0-9 - _ .",
        );
    }
    if p.rows.len() > PANEL_ROWS {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("a panel carries at most {PANEL_ROWS} rows"),
        );
    }
    p.ttl_secs = p.ttl_secs.clamp(5, 600);
    let now = unix_now();
    let mut all = s.panels.locked("panels");
    let put_at = all.get(&id).map(|(_, at, _)| *at).unwrap_or(now);
    let expires = now + i64::from(p.ttl_secs);
    all.insert(id, (p, put_at, expires));
    StatusCode::NO_CONTENT.into_response()
}

/// `DELETE /api/panels/{id}`: take a panel down. Taking down one that is not
/// up is not an error: the outcome asked for is the one that holds.
pub(super) async fn panel_delete(
    State(s): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> StatusCode {
    s.panels.locked("panels").remove(&id);
    StatusCode::NO_CONTENT
}

/// `GET /api/panels`: the panels still up, oldest first, so one does not
/// jump above another when it is refreshed.
pub(super) async fn panels_list(State(s): State<AppState>) -> Json<norrlog_api::Panels> {
    let now = unix_now();
    let mut all = s.panels.locked("panels");
    all.retain(|_, (_, _, exp)| *exp > now);
    let mut up: Vec<(i64, norrlog_api::PanelUp)> = all
        .iter()
        .map(|(id, (p, at, _))| {
            (
                *at,
                norrlog_api::PanelUp {
                    id: id.clone(),
                    panel: p.clone(),
                },
            )
        })
        .collect();
    up.sort_by(|a, b| (a.0, &a.1.id).cmp(&(b.0, &b.1.id)));
    Json(norrlog_api::Panels {
        panels: up.into_iter().map(|(_, p)| p).collect(),
    })
}
