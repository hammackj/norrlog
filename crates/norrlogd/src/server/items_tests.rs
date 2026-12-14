//! The items endpoints: the id record, bags, the item database,
//! achievements and pickups. Every file is in a temp dir.

use super::tests::{dumps_in, get_via_router, json_of, state_with, store_in, TempDir};
use super::*;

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

/// Without a game folder there are no dumps: an empty answer, not an error.
#[tokio::test]
async fn without_a_game_folder_the_bags_are_empty() {
    let s = state_with(&[]);
    let (status, v) = json_of(get_via_router(&s, "/api/bags").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["items"].as_array().map(Vec::len), Some(0), "{v}");
}

/// Only the followed character's dumps, grades folded onto the base name.
#[tokio::test]
async fn bags_are_the_followed_characters_with_grades_folded() {
    let dir = TempDir::new("bags");
    let game = a_game_folder(dir.path());
    let mut s = state_with(&[]);
    s.dumps = Some(dumps_in(&game));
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
    s.dumps = Some(dumps_in(&game));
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
