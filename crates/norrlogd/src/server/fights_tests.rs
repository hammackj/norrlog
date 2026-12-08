//! The fights endpoints: the browser's filters, the exports, history, raid
//! kills, search and the smaller readers. Made-up characters throughout.

use super::tests::{get_via_router, json_of, state_with, store_in, text_of, TempDir, SAMPLE};
use super::*;
use norrlog_core::spell::SpellDb;

/// A Legends engine (three class slots, so a spell set names a build) over
/// `lines`.
fn legends_state(lines: &[&str]) -> AppState {
    let s = state_with(&[]);
    let mut e = Engine::with_game(
        "Tharn".to_string(),
        SpellDb::empty(),
        norrlog_core::game::Game::EverQuestLegends,
    );
    for l in lines {
        e.push_line(l);
    }
    *s.engine.locked("test") = e;
    s
}

/// Three closed fights and one still open, each with something to filter on:
///
/// - 1: a rat in West Commonlands, 2 seconds, as WAR/DRU/BRD.
/// - 2: a ghoul in a tier-3 instance, 21 seconds, as WAR/DRU/BRD.
/// - 3: two creatures in the same instance, 5 seconds, as SHM/ENC/MAG
///   (labelled SHM/MAG/ENC: a build is named in the classes' own order).
const FIGHTS: &[&str] = &[
    "[Tue Jul 28 10:00:00 2026] You have entered West Commonlands.",
    "[Tue Jul 28 10:00:01 2026] Spell set WAR / DRU / BRD loaded.",
    "[Tue Jul 28 10:00:10 2026] You slash a giant rat for 40 points of damage.",
    "[Tue Jul 28 10:00:12 2026] You have slain a giant rat!",
    "[Tue Jul 28 11:00:00 2026] You have entered Ruined Keep - Solo 3 (Fused).",
    "[Tue Jul 28 11:00:10 2026] You slash a pale ghoul for 100 points of damage.",
    "[Tue Jul 28 11:00:20 2026] You slash a pale ghoul for 100 points of damage.",
    "[Tue Jul 28 11:00:31 2026] You have slain a pale ghoul!",
    "[Tue Jul 28 13:00:00 2026] Spell set SHM / ENC / MAG loaded.",
    "[Tue Jul 28 13:00:10 2026] You slash a cave bat for 30 points of damage.",
    "[Tue Jul 28 13:00:12 2026] You slash a moss snake for 20 points of damage.",
    "[Tue Jul 28 13:00:15 2026] You have slain a cave bat!",
    // Far enough on to close the fight above; this one stays open.
    "[Tue Jul 28 15:00:00 2026] You slash a gnoll pup for 5 points of damage.",
];

/// The log's clock for a time on Jul 28 2026 in FIGHTS.
fn at(hms: &str) -> i64 {
    let s = state_with(&[&format!(
        "[Tue Jul 28 {hms} 2026] You slash a test dummy for 1 points of damage."
    )]);
    let t = s.engine.locked("test").last_timestamp();
    assert!(t > 0, "the time line was read");
    t
}

async fn list(s: &AppState, query: &str) -> serde_json::Value {
    let (status, v) = json_of(get_via_router(s, &format!("/api/encounters{query}")).await).await;
    assert_eq!(status, StatusCode::OK, "{query}: {v}");
    v
}

fn titles(v: &serde_json::Value) -> Vec<String> {
    v["encounters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["title"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn the_browser_filters_by_zone_time_length_tier_and_build() {
    let s = legends_state(FIGHTS);
    let all = list(&s, "").await;
    assert_eq!(all["total"], 3, "closed fights only: {all}");
    assert_eq!(
        titles(&all),
        ["a cave bat", "a pale ghoul", "a giant rat"],
        "newest first"
    );

    // Zone: a case-insensitive part of the name.
    assert_eq!(
        titles(&list(&s, "?zone=COMMONLANDS").await),
        ["a giant rat"]
    );
    assert_eq!(list(&s, "?zone=Nowhere%20At%20All").await["total"], 0);

    // Time: a fight counts if any of it falls inside the window.
    let ghoul_start = at("11:00:10");
    let ghoul_end = at("11:00:31");
    assert_eq!(
        titles(&list(&s, &format!("?since={ghoul_end}&until={ghoul_start}")).await),
        ["a pale ghoul"]
    );
    assert_eq!(
        list(&s, &format!("?since={}", at("14:00:00"))).await["total"],
        0,
        "nothing closed after two"
    );
    assert_eq!(
        titles(&list(&s, &format!("?until={}", at("10:30:00"))).await),
        ["a giant rat"]
    );

    // Length: trash pulls drop out.
    assert_eq!(
        titles(&list(&s, "?min_duration=10").await),
        ["a pale ghoul"]
    );

    // Tier, from the instance's name.
    assert_eq!(
        titles(&list(&s, "?difficulty=3").await),
        ["a cave bat", "a pale ghoul"]
    );
    assert_eq!(titles(&list(&s, "?difficulty=0").await), ["a giant rat"]);
    assert_eq!(list(&s, "?difficulty=4").await["total"], 0);

    // Build: in any order and any separator, or one class of it.
    assert_eq!(
        titles(&list(&s, "?build=brd%20war%20dru").await),
        ["a pale ghoul", "a giant rat"]
    );
    assert_eq!(titles(&list(&s, "?build=mag").await), ["a cave bat"]);
    assert_eq!(list(&s, "?build=BER").await["total"], 0);

    // Filters combine.
    assert_eq!(
        titles(&list(&s, "?difficulty=3&build=WAR").await),
        ["a pale ghoul"]
    );
}

#[tokio::test]
async fn the_browser_pages_past_the_end_and_caps_the_page() {
    let s = legends_state(FIGHTS);
    let v = list(&s, "?offset=10").await;
    assert_eq!(v["total"], 3, "the total is every match");
    assert_eq!(v["offset"], 10);
    assert!(v["encounters"].as_array().unwrap().is_empty());
    assert!(list(&s, "?limit=0").await["encounters"]
        .as_array()
        .unwrap()
        .is_empty());

    // More fights than one page may hold.
    let lines: Vec<String> = (0..1005)
        .flat_map(|i| {
            let (h, m) = (i / 60, i % 60);
            [
                format!("[Tue Jul 28 {h:02}:{m:02}:00 2026] You slash a giant rat for 4 points of damage."),
                format!("[Tue Jul 28 {h:02}:{m:02}:01 2026] You have slain a giant rat!"),
            ]
        })
        .collect();
    let s = state_with(&lines.iter().map(String::as_str).collect::<Vec<_>>());
    let v = list(&s, "?limit=5000").await;
    assert!(v["total"].as_u64().unwrap() >= 1000, "{}", v["total"]);
    assert_eq!(
        v["encounters"].as_array().unwrap().len(),
        1000,
        "a page is at most a thousand rows"
    );
    assert_eq!(
        list(&s, "").await["encounters"].as_array().unwrap().len(),
        100
    );
}

/// Nothing parsed is an empty page, not an error.
#[tokio::test]
async fn an_empty_log_lists_nothing() {
    let s = state_with(&[]);
    let v = list(&s, "?search=rat&zone=x&build=WAR").await;
    assert_eq!(v["total"], 0);
    let (status, v) = json_of(get_via_router(&s, "/api/mobs").await).await;
    assert_eq!(status, StatusCode::OK);
    let page: norrlog_api::MobPage = serde_json::from_value(v).unwrap();
    assert_eq!(page.total, 0);
    assert!(page.mobs.is_empty());
}

/// A parameter of the wrong type is refused before any handler runs,
/// rather than read as absent.
#[tokio::test]
async fn bad_list_parameters_are_refused() {
    let s = legends_state(FIGHTS);
    for uri in [
        "/api/encounters?limit=lots",
        "/api/encounters?offset=-1",
        "/api/encounters?since=yesterday",
        "/api/encounters?difficulty=300",
        "/api/mobs?min_duration=1.5",
        "/api/encounters/abc",
        "/api/encounters/-1",
        "/api/encounters/export?difficulty=x",
        "/api/incoming?encounter=first",
        "/api/lines?since=-5",
        "/api/search",
    ] {
        let status = get_via_router(&s, uri).await.status();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }
}

#[tokio::test]
async fn the_mobs_view_takes_the_same_filters() {
    let s = legends_state(FIGHTS);
    let mobs = |q: &'static str| {
        let s = s.clone();
        async move {
            let (status, v) = json_of(get_via_router(&s, &format!("/api/mobs{q}")).await).await;
            assert_eq!(status, StatusCode::OK, "{q}");
            serde_json::from_value::<norrlog_api::MobPage>(v).unwrap()
        }
    };
    let names =
        |p: &norrlog_api::MobPage| p.mobs.iter().map(|m| m.name.clone()).collect::<Vec<_>>();

    let all = mobs("").await;
    assert_eq!(all.total, 4, "the pull of two is two rows");
    assert_eq!(names(&mobs("?zone=west").await), ["a giant rat"], "zone");
    assert_eq!(names(&mobs("?min_duration=10").await), ["a pale ghoul"]);
    let tier = mobs("?difficulty=3").await;
    assert_eq!(tier.total, 3);
    assert!(tier.mobs.iter().all(|m| m.difficulty == 3));
    let shm = mobs("?build=SHM").await;
    assert_eq!(shm.total, 2);
    assert!(shm.mobs.iter().all(|m| m.build == "SHM/MAG/ENC"), "{shm:?}");
    assert!(shm.mobs.iter().all(|m| m.shared_with == 1));
    assert_eq!(mobs("?build=WAR&difficulty=3").await.total, 1);
    assert_eq!(mobs("?search=GHOUL").await.total, 1);
    assert_eq!(mobs("?search=dragon").await.total, 0);

    let since = at("12:00:00");
    let s2 = s.clone();
    let (_, v) = json_of(get_via_router(&s2, &format!("/api/mobs?since={since}")).await).await;
    assert_eq!(v["total"], 2, "only the pull after noon");
    let (_, v) = json_of(get_via_router(&s2, &format!("/api/mobs?until={since}")).await).await;
    assert_eq!(v["total"], 2, "only the two before noon");

    let page = mobs("?limit=1&offset=3").await;
    assert_eq!((page.total, page.offset, page.mobs.len()), (4, 3, 1));
    assert_eq!(page.mobs[0].name, "a giant rat", "the oldest, last");
}

#[test]
fn a_build_matches_in_any_order_case_or_separator() {
    assert!(build_matches("WAR/DRU/BRD", "WAR/DRU/BRD"));
    assert!(build_matches("brd dru war", "WAR/DRU/BRD"));
    assert!(build_matches("brd,dru, war", "WAR/DRU/BRD"));
    assert!(build_matches("dru", "WAR/DRU/BRD"), "part of a build");
    assert!(!build_matches("SHM", "WAR/DRU/BRD"));
    assert!(!build_matches("WAR/DRU/SHM", "WAR/DRU/BRD"));
    // Nothing asked for is not "everything".
    assert!(!build_matches("", "WAR/DRU/BRD"));
    assert!(!build_matches(" / ", "WAR/DRU/BRD"));
    // A fight with no known build matches no build.
    assert!(!build_matches("WAR", ""));
    // Whole class names, not letters of one.
    assert!(!build_matches("WA", "WAR/DRU/BRD"));
}

#[test]
fn durations_read_as_minutes_and_hours() {
    assert_eq!(fmt_hms(0), "0s");
    assert_eq!(fmt_hms(59), "59s");
    assert_eq!(fmt_hms(60), "1m 0s");
    assert_eq!(fmt_hms(3725), "62m 5s");

    assert_eq!(hms(0.0), "—", "no timing");
    assert_eq!(hms(-3.0), "—");
    assert_eq!(hms(0.4), "0m00s");
    assert_eq!(hms(59.6), "1m00s", "rounded, not truncated");
    assert_eq!(hms(492.0), "8m12s");
    assert_eq!(hms(3723.0), "1h02m03s");
}

#[tokio::test]
async fn the_fight_export_takes_ids_and_filters_and_two_formats() {
    let s = legends_state(FIGHTS);
    let export = |q: &'static str| {
        let s = s.clone();
        async move { text_of(get_via_router(&s, &format!("/api/encounters/export{q}")).await).await }
    };

    // Markdown by default, every closed fight, oldest first.
    let (status, h, md) = export("").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "text/markdown; charset=utf-8");
    assert_eq!(
        h[header::CONTENT_DISPOSITION],
        "attachment; filename=\"encounters.md\""
    );
    assert!(md.starts_with("# Encounters\n"));
    let rat = md.find("## a giant rat").expect("the rat");
    let ghoul = md.find("## a pale ghoul").expect("the ghoul");
    assert!(rat < ghoul, "oldest first");
    assert!(md.contains("(d3)"), "the tier is named");
    assert!(md.contains("**Build** WAR/DRU/BRD"));
    assert!(md.contains("### What was fought"));
    assert!(md.contains("- **Result** 1 kills"));

    // Ids: junk and unknown ids are skipped, not an error.
    let (status, _, md) = export("?ids=2,%20x,,999").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(md.matches("\n## ").count(), 1, "{md}");
    assert!(md.contains("## a pale ghoul"));
    let (_, _, md) = export("?ids=").await;
    assert_eq!(md, "# Encounters\n", "an empty list chooses nothing");

    // The browser's filters.
    let (_, _, md) = export("?search=SNAKE").await;
    assert!(md.contains("## a cave bat") && md.matches("\n## ").count() == 1);
    let (_, _, md) = export("?difficulty=0").await;
    assert!(md.contains("## a giant rat") && md.matches("\n## ").count() == 1);
    let (_, _, md) = export("?build=enc&difficulty=3").await;
    assert!(md.contains("## a cave bat") && md.matches("\n## ").count() == 1);

    // CSV: a header and one row per fight.
    let (status, h, csv) = export("?format=csv").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "text/csv; charset=utf-8");
    assert_eq!(
        h[header::CONTENT_DISPOSITION],
        "attachment; filename=\"encounters.csv\""
    );
    let rows: Vec<&str> = csv.lines().collect();
    assert_eq!(rows.len(), 4, "{csv}");
    assert!(rows[0].starts_with("start,title,zone,difficulty,build,"));
    assert!(rows[1].contains(",\"a giant rat\",\"West Commonlands\",0,WAR/DRU/BRD,2,40,"));
    assert!(rows[2].contains(",3,WAR/DRU/BRD,"));

    // Anything but csv is markdown.
    let (_, h, _) = export("?format=pdf").await;
    assert_eq!(h[header::CONTENT_TYPE], "text/markdown; charset=utf-8");
}

/// The write-up of one fight, from a summary built by hand so every
/// optional section is exercised.
#[test]
fn a_fight_write_up_has_every_section_it_has_data_for() {
    let summary = |extra: serde_json::Value| -> crate::engine::EncounterSummary {
        let mut v = serde_json::json!({
            "id": 7, "title": "Vexil the \"Cruel\"", "zone": null,
            "start": 1_785_232_800, "end": 1_785_232_865, "duration": 65,
            "total_damage": 900, "damage_to_enemies": 900, "your_damage": 600,
            "your_dps": 9.23, "your_hps": 0.0, "your_healing": 0,
            "your_damage_taken": 120, "your_deaths": 1, "charm_uptime": 0.0,
            "charm_breaks": 0, "kills": 0, "loot_count": 0, "coin_copper": 0,
            "build": "", "difficulty": 0, "meter": [],
        });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        serde_json::from_value(v).expect("a summary")
    };

    let bare = render_encounters_markdown(&[summary(serde_json::json!({}))]);
    assert!(bare.contains("## Vexil the \"Cruel\""));
    assert!(bare.contains("**1m 5s**"));
    assert!(bare.contains("- **Zone** unknown\n"), "{bare}");
    assert!(bare.contains("- **Build** unknown\n"));
    assert!(bare.contains("- **You** 600 damage, 9 dps · 120 taken · 1 deaths\n"));
    assert!(
        !bare.contains("**Result**"),
        "no kills and no loot: no line"
    );
    assert!(!bare.contains("###"), "no sections without data");
    assert!(bare.contains("**When** 2026-07-28 10:00 ·"), "UTC: {bare}");

    let full = render_encounters_markdown(&[summary(serde_json::json!({
        "zone": "Ruined Keep - Solo 4 (Fused)", "difficulty": 4,
        "build": "WAR/DRU/BRD", "kills": 1, "loot_count": 2,
        "mobs": [{"name": "Vexil", "damage_done_to_it": 600, "damage_it_did": 120,
                  "kills": 1, "loot": 2, "resists": 1}],
        "outgoing_groups": [{"group": "Melee", "damage": 600, "share": 1.0, "dps": 9.2,
            "abilities": [{"name": "Slash", "damage": 600, "hits": 6, "crits": 1,
                           "max": 150, "average": 100.0, "casts": 0, "share": 1.0, "dps": 9.2}]}],
        "resists": [
            {"spell": "Envenomed Bolt", "resisted": 1, "landed": 3, "targets": []},
            {"spell": "Nothing Tried", "resisted": 0, "landed": 0, "targets": []},
        ],
    }))]);
    assert!(full.contains("- **Zone** Ruined Keep - Solo 4 (Fused) (d4)\n"));
    assert!(full.contains("- **Result** 1 kills, 2 items\n"));
    assert!(full.contains("| Vexil | 1 | 600 | 120 | 2 |"));
    assert!(full.contains("### Melee — 600 (9 dps, 100% of your damage)"));
    assert!(full.contains("| Slash | 600 | 9.2 | 6 | 1 | 150 | 100 |"));
    assert!(full.contains("| Envenomed Bolt | 1 | 3 | 25% |"));
    assert!(
        full.contains("| Nothing Tried | 0 | 0 | — |"),
        "no attempts is no rate, not 0%"
    );

    // A quote in a title cannot end the CSV field early.
    let csv = render_encounters_csv(&[summary(serde_json::json!({}))]);
    assert!(csv
        .lines()
        .nth(1)
        .unwrap()
        .contains(",\"Vexil the 'Cruel'\",\"\","));
}

fn kill(ts: i64, boss: &str, build: &str, difficulty: u8, dps: f64) -> crate::store::StoredKill {
    crate::store::StoredKill {
        timestamp: ts,
        boss: boss.into(),
        difficulty,
        zone: format!("Ruined Keep - Solo {difficulty} (Fused)"),
        solo: true,
        build: build.into(),
        duration: if dps > 0.0 { 300 } else { 0 },
        your_damage: (dps * 300.0) as u64,
        your_dps: dps,
    }
}

#[tokio::test]
async fn the_raid_export_needs_the_history_database() {
    let s = state_with(SAMPLE);
    for uri in ["/api/export", "/api/raid-kills"] {
        let (status, _, body) = text_of(get_via_router(&s, uri).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        assert!(
            body.contains("history database unavailable"),
            "{uri}: {body}"
        );
    }
    let (status, v) = json_of(get_via_router(&s, "/api/history").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["available"], false);
    assert!(v["reason"]
        .as_str()
        .unwrap()
        .contains("could not be opened"));
}

#[tokio::test]
async fn the_raid_export_groups_by_build_and_filters_on_one() {
    let dir = TempDir::new("raid-export");
    let mut s = state_with(SAMPLE);
    let store = store_in(dir.path(), "Tharn", "halas");
    s.store = Some(Arc::clone(&store));

    // Nothing on file yet.
    let (status, _, md) = text_of(get_via_router(&s, "/api/export").await).await;
    assert_eq!(status, StatusCode::OK);
    assert!(md.contains("No boss kills recorded yet."), "{md}");
    let (_, _, csv) = text_of(get_via_router(&s, "/api/export?format=csv").await).await;
    assert_eq!(csv.lines().count(), 1, "the header alone: {csv}");

    store
        .lock()
        .unwrap()
        .put_kills(&[
            kill(100, "Vexil", "WAR/DRU/BRD", 3, 50.0),
            kill(200, "Vexil", "WAR/DRU/BRD", 3, 70.0),
            kill(300, "Vexil", "", 2, 0.0),
            kill(400, "Morgrath", "SHM/ENC/MAG", 4, 90.0),
        ])
        .unwrap();

    let (status, h, md) = text_of(get_via_router(&s, "/api/export").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "text/markdown; charset=utf-8");
    assert_eq!(
        h[header::CONTENT_DISPOSITION],
        "attachment; filename=\"raids.md\""
    );
    assert!(md.starts_with("# Raid history\n"));
    assert!(md.contains("## unknown build\n"), "{md}");
    assert!(md.contains("## WAR/DRU/BRD\n\n2 boss kills across 1 entries."));
    assert!(
        md.contains("| Vexil | d3 | 2 | 5m00s | 5m00s | 60 | 70 |"),
        "{md}"
    );
    assert!(
        md.contains("| Vexil | d2 | 1 | — | — | 0 | 0 |"),
        "an unbounded kill has no timing: {md}"
    );
    // Builds are sorted, the unknown one first.
    let unknown = md.find("## unknown build").unwrap();
    let shm = md.find("## SHM/ENC/MAG").unwrap();
    let war = md.find("## WAR/DRU/BRD").unwrap();
    assert!(unknown < shm && shm < war);

    let (_, h, csv) =
        text_of(get_via_router(&s, "/api/export?format=csv&build=WAR/DRU/BRD").await).await;
    assert_eq!(h[header::CONTENT_TYPE], "text/csv; charset=utf-8");
    let rows: Vec<&str> = csv.lines().collect();
    assert_eq!(rows.len(), 2, "{csv}");
    assert_eq!(
        rows[1],
        "\"WAR/DRU/BRD\",\"Vexil\",3,2,300,300,60.0,70.0,100,200"
    );

    // An empty build is no filter; one nobody played is an empty table.
    let (_, _, md) = text_of(get_via_router(&s, "/api/export?build=").await).await;
    assert!(md.contains("Morgrath"));
    let (_, _, md) = text_of(get_via_router(&s, "/api/export?build=BER/BER/BER").await).await;
    assert!(md.contains("No boss kills recorded yet."));

    // The history endpoint counts the same kills.
    let (_, v) = json_of(get_via_router(&s, "/api/history").await).await;
    assert_eq!(v["available"], true);
    assert_eq!(v["counts"]["kills"], 4);
    assert_eq!(v["kills"].as_array().unwrap().len(), 4);
    assert!(v["sources"].as_array().unwrap().is_empty());
}

/// Every character's kills, but never the test server's.
#[tokio::test]
async fn raid_kills_cover_every_played_character_and_not_the_test_server() {
    let dir = TempDir::new("raid-kills");
    let mut s = state_with(SAMPLE);
    let main = store_in(dir.path(), "Tharn", "halas");
    main.lock()
        .unwrap()
        .put_kills(&[kill(100, "Vexil", "WAR/DRU/BRD", 3, 50.0)])
        .unwrap();
    store_in(dir.path(), "Mirela", "halas")
        .lock()
        .unwrap()
        .put_kills(&[kill(150, "Morgrath", "SHM/ENC/MAG", 4, 80.0)])
        .unwrap();
    store_in(dir.path(), "Tharn", "test")
        .lock()
        .unwrap()
        .put_kills(&[kill(200, "Vexil", "WAR/DRU/BRD", 3, 999.0)])
        .unwrap();
    s.store = Some(main);

    let (status, v) = json_of(get_via_router(&s, "/api/raid-kills").await).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let mut covers: Vec<(String, String)> = v["covers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["character"].as_str().unwrap().to_string(),
                c["server"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    covers.sort();
    assert_eq!(
        covers,
        [
            ("Mirela".to_string(), "halas".to_string()),
            ("Tharn".to_string(), "halas".to_string())
        ]
    );
    let kills = v["kills"].as_array().unwrap();
    assert_eq!(kills.len(), 2, "{v}");
    assert!(kills.iter().all(|k| k["your_dps"] != 999.0));
    assert_eq!(v["orphans"], 2, "no fights on file to place them in");
}

#[tokio::test]
async fn incoming_reads_one_fight_or_all_of_them() {
    let s = state_with(&[
        "[Tue Jul 28 10:00:00 2026] You slash a giant rat for 40 points of damage.",
        "[Tue Jul 28 10:00:01 2026] A giant rat bites YOU for 7 points of damage.",
        "[Tue Jul 28 10:00:02 2026] You have slain a giant rat!",
        "[Tue Jul 28 12:00:00 2026] You slash a cave bat for 40 points of damage.",
        "[Tue Jul 28 12:00:01 2026] A cave bat bites YOU for 3 points of damage.",
        "[Tue Jul 28 12:00:02 2026] You have slain a cave bat!",
        "[Tue Jul 28 14:00:00 2026] You slash a gnoll pup for 1 points of damage.",
    ]);
    let (status, every) = json_of(get_via_router(&s, "/api/incoming").await).await;
    assert_eq!(status, StatusCode::OK);
    let (_, one) = json_of(get_via_router(&s, "/api/incoming?encounter=1").await).await;
    let (_, none) = json_of(get_via_router(&s, "/api/incoming?encounter=999").await).await;
    let every_t = serde_json::to_string(&every).unwrap();
    let one_t = serde_json::to_string(&one).unwrap();
    let none_t = serde_json::to_string(&none).unwrap();
    assert!(
        every_t.contains("giant rat") && every_t.contains("cave bat"),
        "{every_t}"
    );
    assert!(
        one_t.contains("giant rat") && !one_t.contains("cave bat"),
        "{one_t}"
    );
    assert!(
        !none_t.contains("giant rat") && !none_t.contains("cave bat"),
        "an unknown fight has nothing: {none_t}"
    );
}

/// Lines are only kept once the follower says the log is live.
#[tokio::test]
async fn lines_are_empty_until_the_log_is_live() {
    let s = state_with(SAMPLE);
    let (status, v) = json_of(get_via_router(&s, "/api/lines").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["live"], false);
    assert!(v["lines"].as_array().unwrap().is_empty());
    let (_, v) = json_of(get_via_router(&s, "/api/lines?since=99999").await).await;
    assert!(v["lines"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn the_session_meter_is_this_session_or_this_zone() {
    let s = state_with(SAMPLE);
    let (status, v) = json_of(get_via_router(&s, "/api/session").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["zone_only"], false);
    assert!(v["fights"].as_u64().unwrap() >= 1, "{v}");
    assert!(v["combat_seconds"].is_number());
    let (_, z) = json_of(get_via_router(&s, "/api/session?scope=zone").await).await;
    assert_eq!(z["zone_only"], true);
    assert!(z["fights"].as_u64().unwrap() <= v["fights"].as_u64().unwrap());
    let (_, other) = json_of(get_via_router(&s, "/api/session?scope=galaxy").await).await;
    assert_eq!(other["zone_only"], false, "anything else is the session");
}

/// Search reads the followed log, or another in its folder by name, and
/// refuses anything that is not one.
#[tokio::test]
async fn search_reads_the_log_and_refuses_what_is_not_one() {
    let dir = TempDir::new("search");
    let followed = dir.path().join("eqlog_Tharn_halas.txt");
    let other = dir.path().join("eqlog_Mirela_halas.txt");
    std::fs::write(
        &followed,
        "[Tue Jul 28 10:00:00 2026] You slash a giant rat for 40 points of damage.\n\
         [Tue Jul 28 10:00:01 2026] You have slain a giant rat!\n\
         [Tue Jul 28 10:00:02 2026] A Giant Rat bites YOU for 3 points of damage.\n",
    )
    .unwrap();
    std::fs::write(
        &other,
        "[Tue Jul 28 11:00:00 2026] You have slain a cave bat!\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("notes.txt"), "a giant rat\n").unwrap();

    let mut s = state_with(&[]);
    s.log_path = followed.clone();
    let search = |q: &str| {
        let s = s.clone();
        let uri = format!("/api/search?{q}");
        async move {
            let resp = get_via_router(&s, &uri).await;
            let (status, v) = json_of(resp).await;
            (status, v)
        }
    };

    let (status, v) = search("q=giant%20rat").await;
    assert_eq!(status, StatusCode::OK);
    let r: norrlog_api::SearchReply = serde_json::from_value(v).unwrap();
    assert_eq!(r.total, 3, "case-insensitive by default");
    assert_eq!(r.log, "eqlog_Tharn_halas.txt");
    let (_, v) = search("q=giant%20rat&case=1").await;
    assert_eq!(v["total"], 2);
    let (_, v) = search("q=giant%20rat&limit=1").await;
    assert_eq!(v["total"], 3, "the total is every match");
    assert_eq!(v["hits"].as_array().unwrap().len(), 1);
    let (_, v) = search("q=sl.*n%20a%20%5Cw%2B%20rat&regex=1").await;
    assert_eq!(v["total"], 1, "{v}");

    // A bad pattern is an answer saying so, not a failure.
    let (status, v) = search("q=(unclosed&regex=1").await;
    assert_eq!(status, StatusCode::OK);
    assert!(v["error"].is_string(), "{v}");

    // Another log in the same folder, by file name.
    let (status, v) = search("q=cave%20bat&log=eqlog_Mirela_halas.txt").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["total"], 1);
    assert_eq!(v["log"], "eqlog_Mirela_halas.txt");

    // Nothing to search for, a file that is not a log, or a path out.
    for q in [
        "q=",
        "q=rat&log=notes.txt",
        "q=rat&log=..%2F..%2Fetc%2Fpasswd",
        "q=rat&log=eqlog_..%2Fx.txt",
    ] {
        let (status, _) = search(q).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{q}");
    }
    // A log name that is well formed but not on disk is an answer that
    // says so.
    let (status, v) = search("q=rat&log=eqlog_Nobody_halas.txt").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["total"], 0);
    assert!(v["error"].is_string(), "{v}");
    // An empty log name is the followed log.
    let (status, v) = search("q=giant&log=").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["log"], "eqlog_Tharn_halas.txt");
}

/// The session reads like a fight even when nothing has been fought.
#[tokio::test]
async fn an_empty_session_is_still_an_encounter() {
    let s = state_with(&[]);
    let (status, v) = json_of(get_via_router(&s, "/api/encounters/session").await).await;
    assert_eq!(status, StatusCode::OK);
    let d: norrlog_api::SessionDetail = serde_json::from_value(v).expect("the API type");
    assert_eq!(d.fights, 0);
    assert_eq!(d.detail.summary.your_damage, 0);
    assert!(d.detail.encounter.actors.is_empty());
}
