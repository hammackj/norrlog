//! The Plane of Sky and the quest lines: the site overlay against a
//! stand-in site, stored turn-ins, quest lines read with dumps, and the
//! edits that are saved to a settings directory (always a temp dir here).

use super::tests::{
    fake_site, get_via_router, ids_in, json_of, post_via_router, state_with, store_in, TempDir,
};
use super::*;
use norrlog_core::game::Game;
use norrlog_core::spell::SpellDb;
use std::sync::atomic::{AtomicUsize, Ordering};

const SKY_PATH: &str = "/api/zone/the_plane_of_sky";

/// The site's zone record: the Warrior quest exactly as our table has it,
/// the Paladin quest drifted, nothing of the rest; and drops for a wanted
/// item (from a named and from trash) and for one nobody wants.
fn sky_record() -> serde_json::Value {
    serde_json::json!({
        "name": "The Plane of Sky",
        "quests": [
            {
                "name": "Warrior Test of Skill",
                "verified": true,
                "start": "Hail Torgon Blademaster, then say \"skill\".",
                "giver": "Torgon Blademaster",
                "reward": "Azure Ruby Ring",
                "items": ["Wind Rune Neza (rune)", "Azure Ring (3-Gorga)"],
                "notes": "made-up note",
                "contributors": ["Someone"],
            },
            {
                // Spelled differently, which is still the same quest.
                "name": "  paladin test of SPIRIT ",
                "draft": true,
                "start": "Hail Somebody, then say \"wrong\".",
                "giver": "Somebody Else Entirely",
                "reward": "A Different Reward",
                "items": ["Mystery Thing"],
            },
            {"verified": true},
            {"name": "A Quest Only The Site Has"},
        ],
        "drops": [
            {"item": "Azure Ring", "looted": 7, "sources": [
                {"npc": "Gorgalosk", "looted": 5},
                {"npc": "a gorgalask", "looted": 2},
                {"looted": 1},
            ]},
            {"item": "Fine Steel Long Sword", "looted": 3, "sources": [{"npc": "a sky drake"}]},
            {"looted": 9},
        ],
    })
}

/// A stand-in site serving `record` for the Sky zone, counting requests.
async fn sky_site(record: serde_json::Value, asked: Arc<AtomicUsize>) -> String {
    let routes = axum::Router::new().route(
        SKY_PATH,
        axum::routing::get(move || {
            let asked = Arc::clone(&asked);
            let record = record.clone();
            async move {
                asked.fetch_add(1, Ordering::SeqCst);
                Json(record)
            }
        }),
    );
    fake_site(routes).await
}

fn with_site(base: &str) -> AppState {
    let mut s = state_with(&[]);
    s.itemdb = Arc::new(crate::itemdb::ItemDb::new(vec![base.to_string()]));
    s
}

async fn sky_json(s: &AppState, query: &str) -> serde_json::Value {
    let (status, v) = json_of(get_via_router(s, &format!("/api/sky{query}")).await).await;
    assert_eq!(status, StatusCode::OK);
    v
}

#[tokio::test]
async fn sky_says_when_lookups_are_off_or_the_site_was_never_reached() {
    let mut s = state_with(&[]);
    s.itemdb = Arc::new(crate::itemdb::ItemDb::new(Vec::new()));
    let v = sky_json(&s, "").await;
    assert!(
        !v["quests"].as_array().unwrap().is_empty(),
        "our own table is served whatever the site says"
    );
    assert_eq!(v["site"]["ok"], false);
    assert_eq!(v["site"]["off"], true);

    // Unreachable (nothing listens on port 1) and nothing remembered.
    let s = state_with(&[]);
    let v = sky_json(&s, "?refresh=1").await;
    assert_eq!(v["site"]["ok"], false);
    assert!(v["site"].get("off").is_none());
    assert_eq!(v["site"]["base"], "http://127.0.0.1:1");
    assert!(v["site"]["error"]
        .as_str()
        .unwrap()
        .contains("never been fetched"));
}

#[tokio::test]
async fn the_sky_overlay_lines_the_site_up_with_our_table() {
    let asked = Arc::new(AtomicUsize::new(0));
    let base = sky_site(sky_record(), Arc::clone(&asked)).await;
    let s = with_site(&base);
    let ours = s.engine.locked("test").sky_report().quests.len();

    let v = sky_json(&s, "").await;
    let site = &v["site"];
    assert_eq!(site["ok"], true, "{site}");
    assert_eq!(site["base"], base.as_str());
    assert_eq!(site["zone"], "The Plane of Sky");
    assert_eq!(site["count"], 4, "every quest the site lists");
    assert_eq!(
        site["matched"], 2,
        "matched by name, case and spaces folded"
    );
    let missing: Vec<&str> = site["missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    assert_eq!(missing.len(), ours - 2);
    assert!(!missing.contains(&"Warrior Test of Skill"));

    let war = &site["quests"]["Warrior Test of Skill"];
    assert_eq!(war["verified"], true);
    assert_eq!(war["draft"], false);
    assert_eq!(war["notes"], "made-up note");
    assert_eq!(war["contributors"][0], "Someone");
    assert_eq!(war["items"][1]["name"], "Azure Ring");
    assert_eq!(war["items"][1]["source"], "3-Gorga");
    assert!(war["disagrees"].as_array().unwrap().is_empty(), "{war}");

    let pal = &site["quests"]["Paladin Test of Spirit"];
    assert_eq!(pal["draft"], true, "{site}");
    assert_eq!(pal["verified"], false);
    let drift: Vec<&str> = pal["disagrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap())
        .collect();
    for field in ["giver:", "reward:", "phrase:", "items:"] {
        assert!(
            drift.iter().any(|d| d.starts_with(field)),
            "{field} {drift:?}"
        );
    }

    // Drops only for items a quest asks for, each source placed if named.
    let drops = site["drops"].as_object().unwrap();
    assert_eq!(drops.len(), 1, "{drops:?}");
    let ring = &drops["Azure Ring"];
    assert_eq!(ring["looted"], 7);
    let sources = ring["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2, "a source with no npc is skipped");
    assert_eq!(sources[0]["island"], "3-Gorga");
    assert!(sources[1]["island"].is_null(), "trash is not placed");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// The record is remembered; `refresh` asks again, and a site that then
/// fails leaves the remembered one in place.
#[tokio::test]
async fn the_sky_record_is_remembered_until_refreshed() {
    let asked = Arc::new(AtomicUsize::new(0));
    let base = sky_site(sky_record(), Arc::clone(&asked)).await;
    let s = with_site(&base);
    sky_json(&s, "").await;
    sky_json(&s, "").await;
    sky_json(&s, "?refresh=0").await;
    assert_eq!(asked.load(Ordering::SeqCst), 1, "remembered");
    sky_json(&s, "?refresh=1").await;
    sky_json(&s, "?refresh=true").await;
    assert_eq!(asked.load(Ordering::SeqCst), 3, "asked again each time");
}

/// A site that answers with something that is not a zone record is not
/// taken for one.
#[tokio::test]
async fn a_record_without_a_name_is_not_a_zone() {
    let asked = Arc::new(AtomicUsize::new(0));
    let base = sky_site(serde_json::json!({"quests": []}), Arc::clone(&asked)).await;
    let v = sky_json(&with_site(&base), "").await;
    assert_eq!(v["site"]["ok"], false, "{v}");
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // A zone with no quests and no drops lists every one of ours missing.
    let base = sky_site(
        serde_json::json!({"name": "The Plane of Sky"}),
        Arc::new(AtomicUsize::new(0)),
    )
    .await;
    let s = with_site(&base);
    let v = sky_json(&s, "").await;
    assert_eq!(v["site"]["ok"], true);
    assert_eq!(v["site"]["count"], 0);
    assert_eq!(v["site"]["matched"], 0);
    assert_eq!(
        v["site"]["missing"].as_array().unwrap().len(),
        v["quests"].as_array().unwrap().len()
    );
    assert!(v["site"]["drops"].as_object().unwrap().is_empty());
}

/// Turn-ins from logs read before count towards a quest's completions.
#[tokio::test]
async fn stored_turn_ins_count_in_the_sky_report() {
    let dir = TempDir::new("sky-stored");
    let mut s = state_with(&[]);
    s.itemdb = Arc::new(crate::itemdb::ItemDb::new(Vec::new()));
    let store = store_in(dir.path(), "Tharn", "halas");
    store
        .lock()
        .unwrap()
        .put_sky_turnins(&[
            norrlog_core::skyquest::SkyTurnIn {
                quest: "Warrior Test of Skill".into(),
                at: 1_000,
                occurrence: 0,
            },
            norrlog_core::skyquest::SkyTurnIn {
                quest: "Warrior Test of Skill".into(),
                at: 2_000,
                occurrence: 0,
            },
        ])
        .unwrap();
    let war = |v: &serde_json::Value| {
        v["quests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| q["name"] == "Warrior Test of Skill")
            .cloned()
            .unwrap()
    };
    let before = war(&sky_json(&s, "").await);
    assert_eq!(before["completed"], 0);
    s.store = Some(store);
    let after = war(&sky_json(&s, "").await);
    assert_eq!(after["completed"], 2, "{after}");
    assert_eq!(after["last_completed"], 2_000);
}

/// A new quest goes into the table at once; saved, it is in the file.
#[tokio::test]
async fn a_defined_sky_quest_is_in_effect_and_saved_where_it_can_be() {
    let def = serde_json::json!({
        "name": "Made-up Test of Patience",
        "class": "Berserker",
        "giver": "Imaginary Giver",
        "phrase": "patience",
        "rune": "Wind Rune Imaginary",
        "items": [{"name": "Imaginary Feather", "source": "3-Gorga"}],
        "reward": "Imaginary Axe",
    });
    let has = |s: &AppState| {
        s.engine
            .locked("test")
            .sky_report()
            .quests
            .iter()
            .any(|q| q.name == "Made-up Test of Patience")
    };

    // No settings directory: in effect, and nothing to save to.
    let s = state_with(&[]);
    let resp = post_via_router(&s, "/api/sky", def.clone()).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(has(&s));

    // A settings directory: saved to it.
    let dir = TempDir::new("sky-define");
    let s = state_with(&[]);
    let e = std::mem::replace(
        &mut *s.engine.locked("test"),
        Engine::new("x".into(), SpellDb::empty()),
    );
    *s.engine.locked("test") = e.with_settings_dir(Some(dir.path().to_path_buf()));
    assert_eq!(
        post_via_router(&s, "/api/sky", def.clone()).await.status(),
        StatusCode::OK
    );
    let saved = std::fs::read_to_string(dir.path().join("sky-quests.json")).unwrap();
    assert!(saved.contains("Made-up Test of Patience"));

    // A settings "directory" that is a file: in effect, and said not saved.
    let file = dir.path().join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    let s = state_with(&[]);
    let e = std::mem::replace(
        &mut *s.engine.locked("test"),
        Engine::new("x".into(), SpellDb::empty()),
    );
    *s.engine.locked("test") = e.with_settings_dir(Some(file));
    let (status, v) = json_of(post_via_router(&s, "/api/sky", def.clone()).await).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(v["error"]
        .as_str()
        .unwrap()
        .starts_with("Changed for now, but not saved"));
    assert!(has(&s), "still in effect");

    // Not a quest at all.
    let bad = post_via_router(&s, "/api/sky", serde_json::json!({"name": "x"})).await;
    assert!(bad.status().is_client_error(), "{}", bad.status());
}

/// An EverQuest engine over `lines`, with a settings directory if given.
fn everquest(lines: &[&str], settings: Option<&std::path::Path>) -> AppState {
    let s = state_with(&[]);
    let mut e = Engine::with_game("Tharn".to_string(), SpellDb::empty(), Game::EverQuest)
        .with_settings_dir(settings.map(std::path::Path::to_path_buf));
    for l in lines {
        e.push_line(l);
    }
    *s.engine.locked("test") = e;
    s
}

async fn questline(s: &AppState, query: &str) -> (StatusCode, serde_json::Value) {
    json_of(get_via_router(s, &format!("/api/questlines{query}")).await).await
}

#[tokio::test]
async fn quest_lines_are_per_game_and_by_id() {
    // Legends ships none.
    let s = state_with(&[]);
    let (status, v) = questline(&s, "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(v["error"], "no such quest line in this game");

    let s = everquest(&[], None);
    let (status, v) = questline(&s, "").await;
    assert_eq!(status, StatusCode::OK);
    let r: norrlog_api::QuestlineReply = serde_json::from_value(v).expect("the API type");
    assert!(r.questlines.len() > 1);
    assert_eq!(r.report.id, r.questlines[0].0, "the first by default");
    assert!(r.report.bags_age_seconds.is_none(), "no dumps read");

    let (status, v) = questline(&s, "?id=hargar-fishing-pail").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["report"]["name"], "Hargar Brand Fishing Pail");
    for id in ["?id=no-such-line", "?id=", "?id=../../etc"] {
        let (status, _) = questline(&s, id).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{id}");
    }
}

/// The bags, recipes and achievements dumps all feed the quest lines.
#[tokio::test]
async fn quest_lines_read_the_followed_characters_dumps() {
    let dir = TempDir::new("questline-dumps");
    let game = dir.path().join("game");
    std::fs::create_dir_all(&game).unwrap();
    std::fs::write(
        game.join("Tharn_halas-Inventory.txt"),
        "Location\tName\tID\tCount\tSlots\n\
         General1\tDagnor's Bonefish\t1\t3\t0\n\
         Bank1\tDagnor's Bonefish\t1\t2\t0\n",
    )
    .unwrap();
    // Another character's fish are not this one's.
    std::fs::write(
        game.join("Mirela_halas-Inventory.txt"),
        "Location\tName\tID\tCount\tSlots\nGeneral1\tCazic Angler\t2\t4\t0\n",
    )
    .unwrap();
    std::fs::write(
        game.join("Tharn_halas-Baking-Recipes.txt"),
        "1\tFish Pie\n2\tBread\nnot a recipe line\n",
    )
    .unwrap();
    std::fs::write(game.join("Tharn_halas-Fishing-Recipes.txt"), "").unwrap();
    std::fs::write(
        game.join("Mirela_halas-Tailoring-Recipes.txt"),
        "1\tCloak\n",
    )
    .unwrap();
    std::fs::write(
        game.join("Tharn_halas-Achievements.txt"),
        "General: Made-up\nC\tAn Imaginary Deed\n",
    )
    .unwrap();

    let mut s = everquest(&[], None);
    s.store = Some(store_in(dir.path(), "Tharn", "halas"));
    s.ids = Some(ids_in(dir.path(), &game));

    let (_, extra) = questline_inputs(&s);
    let held = extra.held.as_ref().expect("the bags were read");
    assert_eq!(held.get("dagnor's bonefish"), Some(&5), "bank included");
    assert!(!held.contains_key("cazic angler"));
    assert_eq!(
        extra
            .recipes
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect::<Vec<_>>(),
        [("Baking", 2), ("Fishing", 0)]
    );
    assert!(extra.achievements_read);
    assert!(extra.bags_age_seconds.is_some());
    assert!(extra.held_at.is_some());

    let (status, v) = questline(&s, "?id=hargar-fishing-pail").await;
    assert_eq!(status, StatusCode::OK);
    let r: norrlog_api::QuestlineReply = serde_json::from_value(v.clone()).unwrap();
    assert!(r.report.bags_age_seconds.is_some());
    // Five held of the four wanted: the bonefish is no longer a need.
    assert!(
        !r.report.needs.iter().any(|n| n.item == "Dagnor's Bonefish"),
        "{:?}",
        r.report.needs
    );
    let wanted = |item: &str| r.report.needs.iter().find(|n| n.item == item);
    let angler = wanted("Cazic Angler").expect("Mirela's anglers are not Tharn's");
    assert_eq!((angler.count, angler.have), (4, 0));
    assert_eq!(r.report.needs.len(), 4, "the four other fish");
}

#[tokio::test]
async fn quest_items_here_are_for_the_zone_asked_or_the_one_you_are_in() {
    let s = everquest(&[], None);
    let here = |q: &'static str| {
        let s = s.clone();
        async move {
            let (status, v) =
                json_of(get_via_router(&s, &format!("/api/questlines/here{q}")).await).await;
            assert_eq!(status, StatusCode::OK, "{q}");
            serde_json::from_value::<norrlog_api::QuestlineHere>(v).expect("the API type")
        }
    };

    // Nowhere yet, and a blank zone is no zone.
    for q in ["", "?zone=", "?zone=%20%20"] {
        let h = here(q).await;
        assert_eq!(h.zone, None, "{q}");
        assert!(h.items.is_empty());
    }
    let h = here("?zone=Dagnor%27s%20Cauldron").await;
    assert_eq!(h.zone.as_deref(), Some("Dagnor's Cauldron"));
    assert!(
        h.items.iter().any(|n| n.item == "Dagnor's Bonefish"),
        "{:?}",
        h.items
    );
    let h = here("?zone=Nowhere%20Special").await;
    assert!(h.items.is_empty());

    // The zone the log says you are in, when none is asked.
    let s = everquest(
        &["[Tue Jul 28 10:00:00 2026] You have entered The Feerrott."],
        None,
    );
    let (_, v) = json_of(get_via_router(&s, "/api/questlines/here").await).await;
    assert_eq!(v["zone"], "The Feerrott");
    assert!(
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["item"] == "Cazic Angler"),
        "{v}"
    );
}

#[tokio::test]
async fn a_tick_needs_somewhere_to_keep_it() {
    let tick = |line: &str, on: bool| serde_json::json!({"line": line, "on": on});

    // Nowhere to keep it: refused, so the app does not show a tick that
    // will not survive.
    let s = everquest(&[], None);
    let (status, v) =
        json_of(post_via_router(&s, "/api/questlines/tick", tick("a/b", true)).await).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(v["error"].as_str().unwrap().contains("no config directory"));

    let dir = TempDir::new("questline-tick");
    let s = everquest(&[], Some(dir.path()));
    let resp = post_via_router(&s, "/api/questlines/tick", tick("hargar/1", true)).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = post_via_router(&s, "/api/questlines/tick", tick("hargar/2", true)).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        s.engine
            .locked("test")
            .questline_ticks()
            .into_iter()
            .collect::<Vec<_>>(),
        ["hargar/1", "hargar/2"]
    );
    let resp = post_via_router(&s, "/api/questlines/tick", tick("hargar/1", false)).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    // Unticking what was never ticked is not an error.
    let resp = post_via_router(&s, "/api/questlines/tick", tick("never", false)).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        s.engine
            .locked("test")
            .questline_ticks()
            .into_iter()
            .collect::<Vec<_>>(),
        ["hargar/2"]
    );
    let (_, extra) = questline_inputs(&s);
    assert!(extra.ticked.contains("hargar/2"));

    // A body that is not a tick.
    let resp = post_via_router(&s, "/api/questlines/tick", serde_json::json!({"line": 5})).await;
    assert!(resp.status().is_client_error());

    // A ticks file that cannot be read is never written over.
    std::fs::write(dir.path().join("questline-ticks.json"), "{ not json").unwrap();
    let resp = post_via_router(&s, "/api/questlines/tick", tick("x", true)).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("questline-ticks.json")).unwrap(),
        "{ not json"
    );
}
