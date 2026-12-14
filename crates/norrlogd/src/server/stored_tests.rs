//! `/api/encounters/stored`: fights from every log read, not only the one
//! being followed. Made-up characters throughout.

use super::tests::{get_via_router, json_of, state_with};
use super::*;
use crate::store::{Store, StoredEncounter};

fn stored(start: i64, title: &str, zone: &str, duration: i64) -> StoredEncounter {
    StoredEncounter {
        start,
        end: start + duration,
        title: title.into(),
        zone: zone.into(),
        duration,
        your_damage: 100,
        your_dps: 10.0,
        total_damage: 100,
        kills: 1,
        deaths: 0,
        build: "WAR/DRU/BRD".into(),
        difficulty: 0,
    }
}

const LIVE: &[&str] = &[
    "[Tue Jul 28 10:00:00 2026] You have entered West Commonlands.",
    "[Tue Jul 28 10:00:10 2026] You slash a giant rat for 40 points of damage.",
    "[Tue Jul 28 10:00:12 2026] You have slain a giant rat!",
    "[Tue Jul 28 12:00:00 2026] You slash a gnoll pup for 5 points of damage.",
];

/// A daemon following a new log after an older one was read: the older
/// log's fights are still listed, without an id, and the fight the new log
/// also holds lists once, with the id its detail answers to.
#[tokio::test]
async fn fights_from_earlier_logs_are_listed_after_a_switch() {
    let mut s = state_with(LIVE);
    let (rat_start, rat_title, rat_id) = {
        let e = s.engine.locked("test");
        let rat = &e.encounters()[0];
        (rat.start, rat.title(), rat.id)
    };
    let mut store = Store::in_memory().unwrap();
    store
        .put_encounters(
            "eqlog_Test_old.txt",
            &[
                stored(rat_start - 86_400, "a pale ghoul", "Ruined Keep", 30),
                stored(rat_start, &rat_title, "West Commonlands", 2),
            ],
        )
        .unwrap();
    store
        .put_encounters(
            "eqlog_Test_freeport.txt",
            &[stored(rat_start, &rat_title, "West Commonlands", 2)],
        )
        .unwrap();
    s.store = Some(Arc::new(Mutex::new(store)));

    let (status, v) = json_of(get_via_router(&s, "/api/encounters/stored").await).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 2, "{v}");
    let rows = v["encounters"].as_array().unwrap();
    assert_eq!(rows[0]["title"], rat_title.as_str());
    assert_eq!(rows[0]["id"], rat_id, "the followed log has its detail");
    assert_eq!(
        rows[0]["sources"],
        serde_json::json!(["eqlog_Test_freeport.txt", "eqlog_Test_old.txt"])
    );
    assert_eq!(rows[1]["title"], "a pale ghoul");
    assert!(rows[1]["id"].is_null(), "only its own log has the detail");

    // Filters and paging, as the live browser has them.
    for (query, want) in [
        ("?search=GHOUL", vec!["a pale ghoul"]),
        ("?zone=commonlands", vec![rat_title.as_str()]),
        ("?min_duration=10", vec!["a pale ghoul"]),
        (
            "?build=brd%20war%20dru&limit=1&offset=1",
            vec!["a pale ghoul"],
        ),
        ("?since=9999999999", vec![]),
    ] {
        let (_, v) =
            json_of(get_via_router(&s, &format!("/api/encounters/stored{query}")).await).await;
        let titles: Vec<_> = v["encounters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["title"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(titles, want, "{query}");
    }
}

/// Without a history database there is nothing stored to list, and the
/// daemon says so rather than answering with an empty list.
#[tokio::test]
async fn no_history_is_an_error_not_an_empty_list() {
    let s = state_with(LIVE);
    let resp = get_via_router(&s, "/api/encounters/stored").await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
}
