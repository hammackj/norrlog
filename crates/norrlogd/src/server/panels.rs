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
    put_at(&mut s.panels.locked("panels"), id, p, unix_now());
    StatusCode::NO_CONTENT.into_response()
}

/// Put `p` up as `id` at `now`. Expired panels go first, whether or not
/// anything asks for the list, so a producer of new ids cannot pile them
/// up. A panel that is still up keeps its place; one whose time ran out
/// comes back as new.
pub(super) fn put_at(all: &mut Panels, id: String, p: norrlog_api::Panel, now: i64) {
    all.retain(|_, (_, _, exp)| *exp > now);
    let since = all.get(&id).map(|(_, at, _)| *at).unwrap_or(now);
    let expires = now + i64::from(p.ttl_secs);
    all.insert(id, (p, since, expires));
}

/// The panels up at `now`, oldest first. Drops the expired ones.
pub(super) fn up_at(all: &mut Panels, now: i64) -> Vec<norrlog_api::PanelUp> {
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
    up.into_iter().map(|(_, p)| p).collect()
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
    Json(norrlog_api::Panels {
        panels: up_at(&mut s.panels.locked("panels"), unix_now()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(ttl: u32) -> norrlog_api::Panel {
        norrlog_api::Panel {
            title: "t".into(),
            meta: String::new(),
            rows: Vec::new(),
            ttl_secs: ttl,
        }
    }

    /// Putting a panel up clears the expired ones without a GET, and an id
    /// put up again after its time ran out is new: it goes after the
    /// panels already up, not where it first stood.
    #[test]
    fn panels_expire_on_put_and_an_expired_id_comes_back_new() {
        let mut all = Panels::new();
        put_at(&mut all, "old".into(), panel(10), 100);
        put_at(&mut all, "a".into(), panel(10), 105);
        for i in 0..50 {
            put_at(&mut all, format!("p{i}"), panel(5), 106);
        }
        put_at(&mut all, "b".into(), panel(600), 112);
        // "old" (to 110) and the fifty (to 111) are gone, unasked; "a" (to
        // 115) and "b" remain.
        assert_eq!(all.len(), 2);
        put_at(&mut all, "old".into(), panel(10), 113);
        let ids: Vec<_> = up_at(&mut all, 113).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["a", "b", "old"]);
        // A panel still up keeps its place when refreshed.
        put_at(&mut all, "b".into(), panel(600), 114);
        let ids: Vec<_> = up_at(&mut all, 114).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["a", "b", "old"]);
    }
}
