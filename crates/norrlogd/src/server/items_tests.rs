//! The items endpoints: the id record, bags, the item database, lookups
//! through a stand-in companion site, icons, achievements and pickups.
//! Every file is in a temp dir and every site is a fake on port 0.

use super::tests::{fake_site, get_via_router, ids_in, json_of, state_with, store_in, TempDir};
use super::*;
use axum::extract::Query as AxQuery;
use norrlog_core::game::Game;
use norrlog_core::spell::SpellDb;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A game folder holding inventory dumps, as `/outputfile inventory`
/// writes them, for two made-up characters on one server.
fn a_game_folder(root: &std::path::Path) -> std::path::PathBuf {
    let game = root.join("game");
    std::fs::create_dir_all(&game).unwrap();
    std::fs::write(
        game.join("Tharn_halas-Inventory.txt"),
        "Location\tName\tID\tCount\tSlots\r\n\
         General1-Slot1\tLucky Cabbage +2\t2\t1\t0\r\n\
         General1-Slot2\tLucky Cabbage\t2\t3\t0\r\n\
         General1-Slot3\tEmpty\t0\t0\t0\r\n\
         Bank1\tRusty Shovel\t7\t1\t0\r\n",
    )
    .unwrap();
    std::fs::write(
        game.join("Mirela_halas-Inventory.txt"),
        "Location\tName\tID\tCount\tSlots\r\n\
         General1\tGlowing Pebble\t9\t4\t0\r\n",
    )
    .unwrap();
    game
}

fn names(q: &[(&str, &str)]) -> AxQuery<HashMap<String, String>> {
    AxQuery(
        q.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

#[tokio::test]
async fn without_a_record_the_id_and_bag_endpoints_say_why() {
    let s = state_with(&[]);
    for uri in ["/api/item-ids", "/api/bags"] {
        let (status, v) = json_of(get_via_router(&s, uri).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        assert!(
            v["error"].as_str().unwrap().contains("no config directory"),
            "{uri}: {v}"
        );
    }
}

#[tokio::test]
async fn the_id_record_is_served_whole() {
    let dir = TempDir::new("item-ids");
    let game = a_game_folder(dir.path());
    let mut s = state_with(&[]);
    let ids = ids_in(dir.path(), &game);
    s.ids = Some(Arc::clone(&ids));
    let (status, v) = json_of(get_via_router(&s, "/api/item-ids").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        v["path"].as_str().unwrap(),
        dir.path().join("item-ids.json").to_string_lossy()
    );
    assert!(v["registry"].is_object(), "{v}");
}

/// Only the followed character's dumps, grades folded onto the base name.
#[tokio::test]
async fn bags_are_the_followed_characters_with_grades_folded() {
    let dir = TempDir::new("bags");
    let game = a_game_folder(dir.path());
    let mut s = state_with(&[]);
    s.ids = Some(ids_in(dir.path(), &game));
    s.store = Some(store_in(dir.path(), "Tharn", "halas"));

    let (status, v) = json_of(get_via_router(&s, "/api/bags").await).await;
    assert_eq!(status, StatusCode::OK);
    let bags: norrlog_api::Bags = serde_json::from_value(v).expect("the API type");
    assert_eq!(
        (bags.character.as_str(), bags.server.as_str()),
        ("Tharn", "halas")
    );
    assert_eq!(bags.sources.len(), 1, "{:?}", bags.sources);
    assert_eq!(bags.sources[0].file, "Tharn_halas-Inventory.txt");
    assert!(bags.sources[0].age_seconds.is_some());
    let cabbage = bags
        .items
        .iter()
        .find(|i| i.name == "Lucky Cabbage")
        .expect("the cabbage");
    assert_eq!(cabbage.grades, [0, 2], "one row, both grades");
    assert!(bags.items.iter().any(|i| i.name == "Rusty Shovel"));
    assert!(
        !bags.items.iter().any(|i| i.name == "Glowing Pebble"),
        "another character's bags"
    );
    assert!(!bags
        .items
        .iter()
        .any(|i| i.name.eq_ignore_ascii_case("empty")));

    // Knowing nobody, every dump is read rather than none.
    s.store = None;
    let (_, v) = json_of(get_via_router(&s, "/api/bags").await).await;
    let bags: norrlog_api::Bags = serde_json::from_value(v).unwrap();
    assert_eq!(bags.character, "");
    assert_eq!(bags.sources.len(), 2);
    assert!(bags.items.iter().any(|i| i.name == "Glowing Pebble"));
}

#[test]
fn bag_items_skip_what_is_not_an_inventory() {
    let items = bag_items(&[
        ("garbage.txt".into(), "not a dump at all".into()),
        (
            "Tharn_halas-Inventory.txt".into(),
            "Location\tName\tID\tCount\tSlots\n\
             General1\tSilver Ring +1\t5\t1\t0\n\
             General2\tSILVER RING\t5\t1\t0\n"
                .into(),
        ),
    ]);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].grades, [0, 1]);
    assert!(bag_items(&[]).is_empty());
}

#[test]
fn bag_counts_need_a_name_and_a_count_column() {
    // No Count column at all: not something this can count.
    let c = bag_counts(&[(
        "x".into(),
        "Location\tName\tID\nGeneral1\tSilver Ring\t5\n".into(),
    )]);
    assert!(c.is_empty(), "{c:?}");
    // Nothing at all, a header alone, and rows that hold nothing.
    assert!(bag_counts(&[("x".into(), String::new())]).is_empty());
    let c = bag_counts(&[(
        "x".into(),
        "Name\tCount\n\
         Silver Ring\t0\n\
         \t4\n\
         Silver Ring\tmany\n\
         Silver Ring +2\t2\n"
            .into(),
    )]);
    assert_eq!(
        c.get("silver ring"),
        Some(&2),
        "only the counted row: {c:?}"
    );
    assert_eq!(c.len(), 1);
}

/// What the history holds for other logs is added to what this log says,
/// and another game's rows are left out.
#[tokio::test]
async fn the_item_database_adds_the_history_of_this_game_only() {
    let dir = TempDir::new("itemdb");
    let store = store_in(dir.path(), "Tharn", "halas");
    let read = |game: Game, lines: &[&str]| {
        let mut e = Engine::with_game("Tharn".to_string(), SpellDb::empty(), game);
        for l in lines {
            e.push_line(l);
        }
        Arc::new(Mutex::new(e))
    };
    let flush = |engine: &Arc<Mutex<Engine>>, log: &str| {
        crate::flush_history(
            engine,
            &store,
            &dir.path().join(log),
            Some(crate::tail::Mark::default()),
        )
        .unwrap();
    };
    // An older log: two wraps off two mummies, and a merchant.
    flush(
        &read(
            Game::EverQuestLegends,
            &[
                "[Mon Jul 27 10:00:00 2026] You have entered West Commonlands.",
                "[Mon Jul 27 10:00:01 2026] You slash a lesser mummy for 100 points of damage.",
                "[Mon Jul 27 10:00:02 2026] You have slain a lesser mummy!",
                "[Mon Jul 27 10:00:03 2026] --You have looted a Mummy Wrap from a lesser mummy's corpse.--",
                "[Mon Jul 27 11:00:01 2026] You slash a lesser mummy for 100 points of damage.",
                "[Mon Jul 27 11:00:02 2026] You have slain a lesser mummy!",
                "[Mon Jul 27 11:00:03 2026] --You have looted a Mummy Wrap from a lesser mummy's corpse.--",
                "[Mon Jul 27 12:00:00 2026] You purchased 20 Water Flask from Lheron Drast for 4 platinum.",
            ],
        ),
        "eqlog_Tharn_halas_old.txt",
    );
    // Another game's log, which must not leak in.
    flush(
        &read(
            Game::EverQuest,
            &[
                "[Mon Jul 27 10:00:01 2026] You slash a frost goblin for 100 points of damage.",
                "[Mon Jul 27 10:00:02 2026] You have slain a frost goblin!",
                "[Mon Jul 27 10:00:03 2026] --You have looted a Goblin Ear from a frost goblin's corpse.--",
            ],
        ),
        "eqlog_Tharn_live.txt",
    );

    // The log being followed now: one more mummy, one more wrap.
    let mut s = state_with(&[]);
    *s.engine.locked("test") = Engine::with_game(
        "Tharn".to_string(),
        SpellDb::empty(),
        Game::EverQuestLegends,
    );
    for l in [
        "[Tue Jul 28 10:00:01 2026] You slash a lesser mummy for 100 points of damage.",
        "[Tue Jul 28 10:00:02 2026] You have slain a lesser mummy!",
        "[Tue Jul 28 10:00:03 2026] --You have looted a Mummy Wrap from a lesser mummy's corpse.--",
    ] {
        s.engine.locked("test").push_line(l);
    }

    let Json(alone) = items(State(s.clone())).await;
    let wrap = alone.items.iter().find(|i| i.item == "Mummy Wrap").unwrap();
    assert_eq!(wrap.dropped_by.len(), 1);
    assert_eq!(wrap.dropped_by[0].looted, 1, "this log alone");
    assert!(alone.kills.is_empty() || alone.kills.iter().all(|(n, _)| !n.is_empty()));

    s.store = Some(Arc::clone(&store));
    let Json(db) = items(State(s)).await;
    let wrap = db.items.iter().find(|i| i.item == "Mummy Wrap").unwrap();
    assert_eq!(
        wrap.dropped_by.len(),
        1,
        "one creature: {:?}",
        wrap.dropped_by
    );
    assert_eq!(
        wrap.dropped_by[0].looted, 2,
        "the stored reading saw more, so it stands for the creature"
    );
    assert!(wrap.dropped_by[0].kills >= 2, "{:?}", wrap.dropped_by[0]);
    assert!(
        wrap.dropped_by[0].grades.is_empty() && wrap.dropped_by[0].places.is_empty(),
        "history records neither, and says so by leaving them empty"
    );
    assert!(
        !db.items.iter().any(|i| i.item == "Goblin Ear"),
        "another game's drops"
    );
    assert!(!db.kills.iter().any(|(n, _)| n.contains("goblin")));
    let flask = db
        .items
        .iter()
        .find(|i| i.item == "Water Flask")
        .expect("bought from a merchant on file");
    assert_eq!(flask.sold_by.len(), 1, "{flask:?}");
    assert_eq!(flask.sold_by[0].merchant, "Lheron Drast");
    assert_eq!(flask.sold_by[0].unit_copper, 200, "4 platinum for 20");
    assert_eq!(flask.merchant_copper, Some(200));
    // Sorted by name, and kills most first.
    let sorted: Vec<String> = db.items.iter().map(|i| i.item.to_lowercase()).collect();
    let mut want = sorted.clone();
    want.sort();
    assert_eq!(sorted, want);
    assert!(db.kills.windows(2).all(|w| w[0].1 >= w[1].1));
}

/// A stand-in for eqldb's item and spell API, counting what it is asked.
fn item_site(asked: Arc<AtomicUsize>) -> axum::Router {
    use axum::routing::get;
    axum::Router::new()
        .route(
            "/api/item",
            get(move |AxQuery(q): AxQuery<HashMap<String, String>>| {
                let asked = Arc::clone(&asked);
                async move {
                    asked.fetch_add(1, Ordering::SeqCst);
                    let name = q.get("name").cloned().unwrap_or_default();
                    match name.as_str() {
                        "lucky_cabbage" => Json(serde_json::json!({
                            "count": 1,
                            "matches": [{"name": "Lucky Cabbage",
                                         "icon": {"path": "/static/icons/1.png", "x": -40, "y": 0}}],
                        })),
                        "rusty_shovel" => Json(serde_json::json!({
                            "count": 1,
                            "matches": [{"name": "Rusty Shovel", "icon": null}],
                        })),
                        _ => Json(serde_json::json!({"count": 0, "matches": []})),
                    }
                }
            }),
        )
        .route(
            "/api/spell/{id}",
            get(|AxPath(id): AxPath<u32>| async move {
                if id == 436 {
                    Json(serde_json::json!({"id": 436, "name": "Envenomed Bolt"})).into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }),
        )
        .route(
            "/api/spell",
            get(|| async { Json(serde_json::json!({"count": 0, "matches": []})) }),
        )
        .route(
            "/static/icons/1.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png")], vec![0x89u8, b'P', b'N', b'G']) }),
        )
}

fn with_site(base: &str) -> AppState {
    let mut s = state_with(&[]);
    s.itemdb = Arc::new(crate::itemdb::ItemDb::new(vec![base.to_string()]));
    s
}

#[tokio::test]
async fn item_briefs_fold_grades_skip_blanks_and_stop_at_the_cap() {
    let asked = Arc::new(AtomicUsize::new(0));
    let base = fake_site(item_site(Arc::clone(&asked))).await;
    let s = with_site(&base);

    let (status, v) = json_of(
        get_via_router(
            &s,
            "/api/item-brief?names=Lucky%20Cabbage%20%2B2|%20|Rusty%20Shovel||Mystery%20Box",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["ok"], true);
    assert_eq!(v["base"], base.as_str());
    assert_eq!(v["count"], 3, "blanks are not names: {v}");
    let cabbage = &v["items"]["Lucky Cabbage +2"];
    assert_eq!(cabbage["on_site"], true, "the grade is folded off: {v}");
    assert_eq!(cabbage["slug"], "lucky_cabbage");
    assert_eq!(cabbage["icon"]["path"], "/static/icons/1.png");
    assert_eq!(cabbage["icon"]["x"], -40);
    assert_eq!(v["items"]["Rusty Shovel"]["on_site"], true);
    assert!(
        v["items"]["Rusty Shovel"]["icon"].is_null(),
        "a null icon is no icon"
    );
    assert_eq!(v["items"]["Mystery Box"]["on_site"], false);
    assert_eq!(v["items"]["Mystery Box"]["slug"], "mystery_box");

    // Asked again, the answers (misses included) come from memory.
    let before = asked.load(Ordering::SeqCst);
    let _ = get_via_router(&s, "/api/item-brief?names=Lucky%20Cabbage|Mystery%20Box").await;
    assert_eq!(asked.load(Ordering::SeqCst), before, "cached");

    // No names, and more names than one request may ask about.
    let (_, v) = json_of(get_via_router(&s, "/api/item-brief").await).await;
    assert_eq!(v["count"], 0);
    let many: Vec<String> = (0..200).map(|i| format!("Thing {i}")).collect();
    let (_, v) = json_of(
        get_via_router(
            &s,
            &format!(
                "/api/item-brief?names={}",
                many.join("|").replace(' ', "%20")
            ),
        )
        .await,
    )
    .await;
    assert_eq!(v["count"], BRIEF_MAX, "capped");
    assert!(v["items"].get("Thing 149").is_some());
    assert!(
        v["items"].get("Thing 150").is_none(),
        "the first 150, in order"
    );
}

#[tokio::test]
async fn item_and_spell_lookups_name_their_source() {
    let base = fake_site(item_site(Arc::new(AtomicUsize::new(0)))).await;
    let s = with_site(&base);

    let resp = item_lookup(State(s.clone()), names(&[("name", "Lucky Cabbage +1")])).await;
    let (_, v) = json_of(resp).await;
    let d: norrlog_api::ItemLookup = serde_json::from_value(v.clone()).expect("the API type");
    assert_eq!(d.name, "Lucky Cabbage");
    assert_eq!(d.source, "eqdb");
    assert_eq!(d.base.as_deref(), Some(base.as_str()));
    assert!(v["eqdb"]["matches"].is_array());

    let (_, v) =
        json_of(item_lookup(State(s.clone()), names(&[("name", "Mystery Box")])).await).await;
    assert_eq!(
        v["source"], "unknown",
        "the site answered and did not know it"
    );
    assert!(v["eqdb"].is_null());
    // No name at all is no item, not an error.
    let (status, v) = json_of(item_lookup(State(s.clone()), names(&[])).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["source"], "unknown");

    // A spell the file knows is asked for by its id.
    use norrlog_core::class::{CLASS_CANNOT_CAST, CLASS_COUNT};
    let bolt = norrlog_core::spell::Spell {
        id: 436,
        name: "Envenomed Bolt".into(),
        cast_time_ms: 3000,
        recovery_ms: 0,
        recast_ms: 0,
        duration_formula: 0,
        duration_cap: 0,
        mana: 409,
        landed_on_you: None,
        landed_on_other: None,
        fades: None,
        class_levels: [CLASS_CANNOT_CAST; CLASS_COUNT],
        good_effect: 0,
        category_id: 0,
        timer: 0,
        is_charm: false,
        restricted_to: None,
        linked: Vec::new(),
        procs: Vec::new(),
    };
    *s.engine.locked("test") =
        Engine::new("Tharn".into(), SpellDb::from_spells([(436, bolt)].into()));
    let (_, v) =
        json_of(spell_lookup(State(s.clone()), names(&[("name", "Envenomed Bolt")])).await).await;
    assert_eq!(v["source"], "eqdb", "{v}");
    assert_eq!(v["eqdb"]["id"], 436);
    assert_eq!(v["local"]["id"], 436);
    // By name when the file cannot place it; the site's empty list is a miss.
    let (_, v) =
        json_of(spell_lookup(State(s.clone()), names(&[("name", "Unheard Of")])).await).await;
    assert_eq!(v["source"], "unknown");
    // A blank name asks nobody.
    for blank in ["", "   "] {
        let (status, v) =
            json_of(spell_lookup(State(s.clone()), names(&[("name", blank)])).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["source"], "unknown");
        assert!(v.get("base").is_none(), "{v}");
    }
}

/// With lookups off nothing is asked and the answer says so.
#[tokio::test]
async fn with_lookups_off_items_are_unknown() {
    let mut s = state_with(&[]);
    s.itemdb = Arc::new(crate::itemdb::ItemDb::new(Vec::new()));
    let (_, v) =
        json_of(item_lookup(State(s.clone()), names(&[("name", "Lucky Cabbage")])).await).await;
    assert_eq!(v["source"], "unknown");
    assert_eq!(v["base"], "");
    let (_, v) = json_of(get_via_router(&s, "/api/item-brief?names=Lucky%20Cabbage").await).await;
    assert_eq!(v["items"]["Lucky Cabbage"]["on_site"], false);
}

#[tokio::test]
async fn icons_are_passed_through_from_the_site_and_nothing_else() {
    let base = fake_site(item_site(Arc::new(AtomicUsize::new(0)))).await;
    let s = with_site(&base);

    let resp = get_via_router(&s, "/api/item-icon?path=/static/icons/1.png").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        resp.headers()[header::CACHE_CONTROL],
        "public, max-age=3600"
    );
    let body = axum::body::to_bytes(resp.into_body(), 1 << 16)
        .await
        .unwrap();
    assert_eq!(&body[..], b"\x89PNG");

    for path in [
        "/static/icons/missing.png",
        "/static/../etc/passwd",
        "/api/item?name=x",
        "http://elsewhere.example/static/x.png",
        "",
    ] {
        let resp = item_icon(State(s.clone()), names(&[("path", path)])).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path:?}");
    }
}

/// The dump beside the inventory, read with the kills since it was taken.
#[tokio::test]
async fn achievements_read_the_dump_and_mark_kills_since() {
    let dir = TempDir::new("achievements");
    let game = a_game_folder(dir.path());
    let mut s = state_with(&[
        "[Tue Jul 28 10:00:00 2026] You slash a frost giant for 40 points of damage.",
        "[Tue Jul 28 10:00:01 2026] You have slain a frost giant!",
        "[Tue Jul 28 12:00:00 2026] You slash a gnoll pup for 1 points of damage.",
    ]);

    // No record, or no dump: nothing read.
    let (status, v) = json_of(get_via_router(&s, "/api/achievements").await).await;
    assert_eq!(status, StatusCode::OK);
    let r: norrlog_api::AchievementsReply = serde_json::from_value(v).unwrap();
    assert!(!r.read);
    s.ids = Some(ids_in(dir.path(), &game));
    s.store = Some(store_in(dir.path(), "Tharn", "halas"));
    let (_, v) = json_of(get_via_router(&s, "/api/achievements").await).await;
    assert_eq!(v["read"], false);

    let dump = game.join("Tharn_halas-Achievements.txt");
    std::fs::write(
        &dump,
        "Made-up Wastes: Hunts\r\n\
         I\tHunter of the Made-up Wastes\r\n\
         I\t\ta frost giant\r\n\
         I\t\tSnowfang the Unseen\r\n\
         C\t\ta returned icewolf\r\n",
    )
    .unwrap();
    // Another character's dump is not this one's.
    std::fs::write(
        game.join("Mirela_halas-Achievements.txt"),
        "Other: Hunts\r\nC\tSomething\r\n",
    )
    .unwrap();
    // Written before the kill, in the log's clock (the log file is absent,
    // so no zone offset applies).
    let before_kill = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_785_000_000);
    std::fs::File::options()
        .write(true)
        .open(&dump)
        .unwrap()
        .set_modified(before_kill)
        .unwrap();

    let (_, v) = json_of(get_via_router(&s, "/api/achievements").await).await;
    let r: norrlog_api::AchievementsReply = serde_json::from_value(v.clone()).unwrap();
    assert!(r.read);
    assert_eq!(r.categories.len(), 1, "{v}");
    assert_eq!(r.categories[0].expansion, "Made-up Wastes");
    assert_eq!(
        r.killed_since, 1,
        "the giant, and not the done icewolf: {v}"
    );
    assert!(r.age_seconds.unwrap() > 86_400);

    // Taken after the kill: nothing killed since.
    std::fs::File::options()
        .write(true)
        .open(&dump)
        .unwrap()
        .set_modified(std::time::SystemTime::now())
        .unwrap();
    let (_, v) = json_of(get_via_router(&s, "/api/achievements").await).await;
    assert_eq!(v["killed_since"], 0, "{v}");
    assert!(v["age_seconds"].as_u64().unwrap() < 3600);
}

#[tokio::test]
async fn pickups_are_the_last_hour_or_since_a_time() {
    let s = state_with(&[
        "[Tue Jul 28 10:00:00 2026] You slash a lesser mummy for 100 points of damage.",
        "[Tue Jul 28 10:00:01 2026] You have slain a lesser mummy!",
        "[Tue Jul 28 10:00:02 2026] --You have looted a Mummy Wrap from a lesser mummy's corpse.--",
        "[Tue Jul 28 12:00:00 2026] You slash a lesser mummy for 100 points of damage.",
        "[Tue Jul 28 12:00:01 2026] You have slain a lesser mummy!",
        "[Tue Jul 28 12:00:02 2026] --You have looted a Mummy Wrap from a lesser mummy's corpse.--",
        "[Tue Jul 28 12:00:03 2026] --You have looted a Lucky Cabbage +1 from a lesser mummy's corpse.--",
    ]);
    let now = s.engine.locked("test").now();
    let (status, v) = json_of(get_via_router(&s, "/api/pickups").await).await;
    assert_eq!(status, StatusCode::OK);
    let p: norrlog_api::Pickups = serde_json::from_value(v).expect("the API type");
    assert_eq!(p.since, now - 3600);
    assert_eq!(
        p.pickups.len(),
        1,
        "graded copies are left out: {:?}",
        p.pickups
    );
    assert_eq!(p.pickups[0].item, "Mummy Wrap");
    assert_eq!(p.pickups[0].count, 1, "the last hour's only");

    let (_, v) = json_of(get_via_router(&s, "/api/pickups?since=0").await).await;
    let p: norrlog_api::Pickups = serde_json::from_value(v).unwrap();
    assert_eq!(p.since, 0);
    assert_eq!(p.pickups[0].count, 2, "both");
    assert_eq!(p.pickups[0].source.as_deref(), Some("a lesser mummy"));

    let (_, v) =
        json_of(get_via_router(&s, &format!("/api/pickups?since={}", now + 1)).await).await;
    assert!(v["pickups"].as_array().unwrap().is_empty());
    assert_eq!(
        get_via_router(&s, "/api/pickups?since=noon").await.status(),
        StatusCode::BAD_REQUEST
    );
}
