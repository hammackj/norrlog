//! The correction endpoints: a value they take is saved, `null` takes it
//! back, and anything else is refused without touching what is saved.
//! Made-up names throughout.

use super::tests::{json_of, state_with, TempDir};
use super::*;
use norrlog_core::spell::SpellDb;

/// An engine that saves its marks in `dir`, as the daemon's does in the
/// config folder.
/// It has seen Bobbin fight, so the meter shows the class marked for him.
fn engine_in(dir: &std::path::Path) -> Engine {
    let mut e = Engine::new("Tharn".to_string(), SpellDb::empty())
        .with_settings_dir(Some(dir.to_path_buf()));
    e.push_line(
        "[Tue Jul 28 14:00:01 2026] Bobbin slashes a lesser mummy for 100 points of damage.",
    );
    e
}

async fn post(s: &AppState, uri: &str, body: serde_json::Value) -> StatusCode {
    let resp = tower::ServiceExt::oneshot(
        router(s.clone()),
        axum::http::Request::post(uri)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap(),
    )
    .await
    .unwrap();
    json_of(resp).await.0
}

fn buff_marks(e: &Engine) -> Vec<(String, String)> {
    e.buff_marks()
        .into_iter()
        .map(|(n, m)| (n, format!("{m:?}")))
        .collect()
}

fn actor_marks(e: &Engine) -> Vec<(String, String, Option<String>, Option<String>)> {
    e.actor_marks()
        .into_iter()
        .map(|(n, m)| (n, format!("{:?}", m.role), m.owner, m.merc_type))
        .collect()
}

/// The class the live meter shows for `name`.
fn class_of(e: &Engine, name: &str) -> Option<String> {
    let snap = serde_json::to_value(e.snapshot(50)).unwrap();
    let row = snap["current"]["meter"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .cloned()
        .expect("on the meter");
    row["class"].as_str().map(str::to_string)
}

#[tokio::test]
async fn a_misspelled_buff_mark_is_refused_and_keeps_the_saved_one() {
    let dir = TempDir::new("buffmarks");
    let s = state_with(&[]);
    *s.engine.locked("test") = engine_in(dir.path());
    let uri = "/api/buff-marks";

    let ok = serde_json::json!({ "name": "Aura of Testing", "mark": "aura" });
    assert_eq!(post(&s, uri, ok).await, StatusCode::OK);
    let saved = buff_marks(&s.engine.locked("test"));
    assert_eq!(saved.len(), 1);

    let typo = serde_json::json!({ "name": "Aura of Testing", "mark": "auar" });
    assert_eq!(post(&s, uri, typo).await, StatusCode::BAD_REQUEST);
    let empty = serde_json::json!({ "name": "Aura of Testing", "mark": "" });
    assert_eq!(post(&s, uri, empty).await, StatusCode::BAD_REQUEST);
    assert_eq!(buff_marks(&s.engine.locked("test")), saved);
    assert_eq!(buff_marks(&engine_in(dir.path())), saved, "after reopen");

    let clear = serde_json::json!({ "name": "Aura of Testing", "mark": null });
    assert_eq!(post(&s, uri, clear).await, StatusCode::OK);
    assert!(buff_marks(&s.engine.locked("test")).is_empty());
    assert!(
        buff_marks(&engine_in(dir.path())).is_empty(),
        "after reopen"
    );
}

#[tokio::test]
async fn an_unknown_role_or_job_is_refused_and_keeps_the_saved_mark() {
    let dir = TempDir::new("actormarks");
    let s = state_with(&[]);
    *s.engine.locked("test") = engine_in(dir.path());
    let uri = "/api/actor-marks";

    let ok = serde_json::json!({
        "name": "Bobbin", "role": "mercenary", "owner": "Tharn", "merc_type": "healer",
    });
    assert_eq!(post(&s, uri, ok).await, StatusCode::OK);
    let saved = actor_marks(&s.engine.locked("test"));
    assert_eq!(saved.len(), 1);

    for bad in [
        serde_json::json!({ "name": "Bobbin", "role": "mercenery" }),
        serde_json::json!({ "name": "Bobbin", "role": "" }),
        serde_json::json!({ "name": "Bobbin", "role": "mercenary", "merc_type": "heeler" }),
    ] {
        assert_eq!(
            post(&s, uri, bad.clone()).await,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
        assert_eq!(actor_marks(&s.engine.locked("test")), saved, "{bad}");
    }
    assert_eq!(actor_marks(&engine_in(dir.path())), saved, "after reopen");

    let clear = serde_json::json!({ "name": "Bobbin", "role": null });
    assert_eq!(post(&s, uri, clear).await, StatusCode::OK);
    assert!(actor_marks(&s.engine.locked("test")).is_empty());
    assert!(
        actor_marks(&engine_in(dir.path())).is_empty(),
        "after reopen"
    );
}

#[tokio::test]
async fn an_unknown_class_is_refused_and_keeps_the_saved_class() {
    let dir = TempDir::new("actorclasses");
    let s = state_with(&[]);
    *s.engine.locked("test") = engine_in(dir.path());
    let uri = "/api/actor-classes";

    let ok = serde_json::json!({ "name": "Bobbin", "class": "Rogue" });
    assert_eq!(post(&s, uri, ok).await, StatusCode::OK);
    assert_eq!(
        class_of(&s.engine.locked("test"), "Bobbin").as_deref(),
        Some("Rogue")
    );

    let typo = serde_json::json!({ "name": "Bobbin", "class": "Rouge" });
    assert_eq!(post(&s, uri, typo).await, StatusCode::BAD_REQUEST);
    assert_eq!(
        class_of(&s.engine.locked("test"), "Bobbin").as_deref(),
        Some("Rogue")
    );
    assert_eq!(
        class_of(&engine_in(dir.path()), "Bobbin").as_deref(),
        Some("Rogue"),
        "after reopen"
    );

    let clear = serde_json::json!({ "name": "Bobbin", "class": null });
    assert_eq!(post(&s, uri, clear).await, StatusCode::OK);
    assert_eq!(class_of(&s.engine.locked("test"), "Bobbin"), None);
    assert_eq!(
        class_of(&engine_in(dir.path()), "Bobbin"),
        None,
        "after reopen"
    );
}
