use super::*;
use std::time::Instant;

#[test]
fn only_this_daemons_own_pages_and_hosts_are_local() {
    assert!(is_local_origin("http://127.0.0.1:8777", 8777));
    assert!(is_local_origin("http://localhost:8777", 8777));
    assert!(is_local_origin("http://[::1]:8777", 8777));
    assert!(is_local_origin("file://", 8777), "the Electron app's pages");
    assert!(
        !is_local_origin("null", 8777),
        "a sandboxed frame on any site"
    );
    assert!(!is_local_origin("http://untrusted.example", 8777));
    assert!(
        !is_local_origin("http://127.0.0.1:9999", 8777),
        "another local server's page"
    );
    assert!(!is_local_origin("https://127.0.0.1:8777", 8777));
    assert!(!is_local_origin("http://127.0.0.1:8777.evil.example", 8777));
    assert!(is_local_host("LOCALHOST:8777", 8777));
    assert!(
        !is_local_host("rebound.example:8777", 8777),
        "DNS rebinding"
    );
    assert!(!is_local_host("127.0.0.1", 8777));
}
use norrlog_core::spell::SpellDb;

/// A long initial parse is not idleness: nobody can be answered during
/// it, so it once outlasted the idle exit and the daemon stopped before
/// it ever answered. Finishing starts the wait from then.
#[test]
fn the_initial_parse_holds_off_the_idle_exit() {
    let life = Life::new(test_hello());
    let now = Instant::now();
    life.set_parsing(true);
    assert_eq!(life.idle_for(now + secs(1000)), None);
    life.set_parsing(false);
    let idle = life.idle_for(Instant::now()).unwrap();
    assert!(
        idle < secs(5),
        "the wait starts when the parse ends, got {idle:?}"
    );
}

/// The tray's "keep running" holds off the idle exit, and letting go
/// starts the wait from then.
#[test]
fn staying_holds_off_the_idle_exit() {
    let life = Life::new(test_hello());
    let now = Instant::now();
    assert!(life
        .idle_for(now + secs(100))
        .is_some_and(|i| i >= secs(99)));
    life.set_stay(true);
    assert_eq!(life.idle_for(now + secs(100)), None);
    life.set_stay(false);
    assert!(life.idle_for(Instant::now()).is_some_and(|i| i < secs(5)));
}

/// Collecting while the game talks keeps the daemon up with no client,
/// and the idle wait starts when it stops, not from the last request.
#[test]
fn busy_holds_off_the_idle_exit() {
    let life = Life::new(test_hello());
    let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let flag = Arc::clone(&on);
    life.keep_up_while(move || flag.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(life.idle_for(Instant::now() + secs(3600)), None);
    on.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(life.idle_for(Instant::now()).is_some_and(|i| i < secs(5)));
}

pub(crate) fn test_hello() -> norrlog_api::Hello {
    norrlog_api::Hello {
        identity: norrlog_api::IDENTITY.into(),
        version: "test".into(),
        api_version: norrlog_api::API_VERSION,
        pid: 1,
        port: 8777,
        started_at: 0,
        game: "everquest-legends".into(),
        log: "eqlog_Test_freeport.txt".into(),
        character: "Test".into(),
        server: "freeport".into(),
        game_dir: None,
        clients: 0,
        idle_exit_secs: Some(60),
        clock_offset: None,
        zone: None,
        parsing: None,
    }
}

/// A connected client holds the daemon up; its leaving starts the clock.
#[test]
fn idle_counts_from_the_last_client_leaving() {
    let life = Arc::new(Life::new(test_hello()));
    let now = Instant::now();
    assert!(life.idle_for(now).is_some(), "nobody connected yet");
    let a = life.connect();
    let b = life.connect();
    assert_eq!(life.clients(), 2);
    assert_eq!(life.hello().clients, 2);
    assert_eq!(
        life.idle_for(now + secs(1000)),
        None,
        "a client is connected"
    );
    drop(a);
    assert_eq!(
        life.idle_for(now + secs(1000)),
        None,
        "one is still connected"
    );
    drop(b);
    assert_eq!(life.clients(), 0);
    // The clock starts at the close, not at the open.
    let idle = life.idle_for(Instant::now() + secs(30)).unwrap();
    assert!((secs(29)..=secs(31)).contains(&idle), "idle {idle:?}");
}

fn secs(n: u64) -> std::time::Duration {
    std::time::Duration::from_secs(n)
}

/// The largest timeout `--idle-exit` accepts is never reached, rather
/// than wrapping negative and reached at once.
#[test]
fn the_largest_idle_exit_never_fires() {
    let life = Life::new(test_hello());
    let later = Instant::now() + secs(10 * 365 * 86_400);
    assert!(life.idle_past(later, 60));
    assert!(!life.idle_past(later, u64::MAX));
    assert!(!life.idle_past(later, i64::MAX as u64 + 1));
}

#[tokio::test]
async fn only_hello_answers_while_the_log_is_read() {
    let st = state_with(&[]);
    st.life.set_parsing(true);
    let app = router(st);
    let get = |path: &str| {
        tower::ServiceExt::oneshot(
            app.clone(),
            axum::http::Request::get(path)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(get("/api/hello").await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        get("/api/encounters").await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(get("/overlay").await.unwrap().status(), StatusCode::OK);
    assert!(!waits_on_the_engine("/overlay.js"));
    assert!(waits_on_the_engine("/ws"));
}

/// `/api/hello` names the daemon and its API version, and every request
/// counts as activity.
#[tokio::test]
async fn hello_says_who_this_is() {
    let st = state_with(&[]);
    let life = Arc::clone(&st.life);
    // A value no request stores (they store milliseconds since the
    // daemon began, which can be 0 on a fast machine), so seeing it
    // replaced proves the request touched it.
    life.last_activity
        .store(u64::MAX, std::sync::atomic::Ordering::SeqCst);
    let app = router(st);
    let resp = tower::ServiceExt::oneshot(
        app,
        axum::http::Request::get("/api/hello")
            .body(axum::body::Body::empty())
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let h: norrlog_api::Hello = serde_json::from_slice(&body).unwrap();
    assert_eq!(h.identity, "norrlogd");
    assert_eq!(h.api_version, norrlog_api::API_VERSION);
    assert_ne!(
        life.last_activity.load(std::sync::atomic::Ordering::SeqCst),
        u64::MAX
    );
}

/// A log that would not open is named in `/api/hello`, and only then: a
/// client reading the shared `Hello` still reads the reply.
#[tokio::test]
async fn hello_says_why_the_log_would_not_open() {
    let st = state_with(&[]);
    let (_, body) = json_of(get_via_router(&st, "/api/hello").await).await;
    assert!(body.get("log_error").is_none(), "{body}");
    st.life
        .set_log_error(Some("cannot open eqlog_Test_freeport.txt: denied".into()));
    let (status, body) = json_of(get_via_router(&st, "/api/hello").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["log_error"],
        "cannot open eqlog_Test_freeport.txt: denied"
    );
    let h: norrlog_api::Hello = serde_json::from_value(body).unwrap();
    assert_eq!(h.identity, "norrlogd");
}

pub(super) fn state_with(lines: &[&str]) -> AppState {
    let mut engine = Engine::new("Tharn".to_string(), SpellDb::empty());
    for l in lines {
        engine.push_line(l);
    }
    let snap = engine.snapshot(50);
    let (tx, _) = broadcast::channel(4);
    let (events, _) = broadcast::channel(4);
    AppState {
        life: Arc::new(Life::new(test_hello())),
        events,
        store: None,
        log_path: std::path::PathBuf::from("eqlog_Test_freeport.txt"),
        logs_dir: None,
        engine: Arc::new(Mutex::new(engine)),
        snapshot: Arc::new(RwLock::new(snap)),
        updates: tx,
        panels: Default::default(),
    }
}

/// A class level the database refuses is an error, and the engine keeps
/// what it had; one it takes is in the engine and in the database a
/// restart reads.
#[tokio::test]
async fn a_class_level_is_shown_only_once_saved() {
    let dir = std::env::temp_dir().join(format!("norrlogd-classlevel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = dir.join("history.db");
    let mut s = state_with(&[]);
    let store = Arc::new(Mutex::new(
        crate::store::Store::open_as(&db, "Tharn", "halas").unwrap(),
    ));
    s.store = Some(Arc::clone(&store));
    let report = |s: &AppState| {
        serde_json::to_string(&s.engine.locked("engine").class_level_report()).unwrap()
    };
    let post = |s: &AppState, class: &str, level: u32| {
        set_class_level(
            State(s.clone()),
            Json(ClassLevelBody {
                class: class.into(),
                level,
            }),
        )
    };

    // Refused by validation: 400, nothing changes.
    let before = report(&s);
    assert_eq!(post(&s, "NOPE", 10).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(post(&s, "WAR", 0).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(report(&s), before);

    // The database unavailable (a panic while it was held): 500, and the
    // engine does not show a level that will not survive.
    {
        let held = Arc::clone(&store);
        let _ = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("poison the store");
        })
        .join();
    }
    let resp = post(&s, "WAR", 20).await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 16)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Not saved"));
    assert_eq!(report(&s), before);

    // A working database: 200, in the engine, and on disk for a restart.
    s.store = Some(Arc::new(Mutex::new(
        crate::store::Store::open_as(&db, "Tharn", "halas").unwrap(),
    )));
    assert_eq!(post(&s, "WAR", 20).await.status(), StatusCode::OK);
    assert_ne!(report(&s), before);
    drop(s);
    let reopened = crate::store::Store::open_as(&db, "Tharn", "halas").unwrap();
    assert!(reopened
        .class_levels()
        .unwrap()
        .iter()
        .any(|(c, l, _)| c == "WAR" && *l == 20));
    let _ = std::fs::remove_dir_all(dir);
}

/// Two corrections to one class at once: A is saved, then B is let in
/// before A is applied. Whichever the database ends with is the level
/// shown, so the live view and a restart agree.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_class_levels_end_as_the_database_does() {
    let dir = std::env::temp_dir().join(format!("norrlogd-classrace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = dir.join("history.db");
    let mut s = state_with(&[]);
    let store = Arc::new(Mutex::new(
        crate::store::Store::open_as(&db, "Tharn", "halas").unwrap(),
    ));
    s.store = Some(Arc::clone(&store));
    let post = |s: AppState, level: u32| async move {
        set_class_level(
            State(s),
            Json(ClassLevelBody {
                class: "WAR".into(),
                level,
            }),
        )
        .await
        .status()
    };
    let rt = tokio::runtime::Handle::current();
    let b = s.clone();
    let (done, finished) = std::sync::mpsc::channel();
    *super::character::BETWEEN.lock().unwrap() = Some(Box::new(move || {
        rt.spawn(async move {
            let _ = done.send(post(b, 30).await);
        });
        // Long enough for B to finish when nothing holds it back.
        let _ = finished.recv_timeout(std::time::Duration::from_millis(500));
    }));
    assert_eq!(post(s.clone(), 20).await, StatusCode::OK);
    // B, if it was held back, finishes now.
    for _ in 0..100 {
        let stored = store.locked("history").class_levels().unwrap();
        if stored.iter().any(|(c, l, _)| c == "WAR" && *l == 30) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let (stored, at) = store
        .locked("history")
        .class_levels()
        .unwrap()
        .into_iter()
        .find(|(c, _, _)| c == "WAR")
        .map(|(_, l, at)| (l, at))
        .unwrap();
    assert_eq!(stored, 30, "B was saved last");
    let mut expect = Engine::new("Tharn".to_string(), SpellDb::empty());
    expect.set_stated_level(norrlog_core::class::Class::Warrior, stored, at);
    assert_eq!(
        serde_json::to_string(&s.engine.locked("engine").class_level_report()).unwrap(),
        serde_json::to_string(&expect.class_level_report()).unwrap(),
        "the live level is not the saved {stored}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// The overlay's panels and the Settings tickboxes are two lists in two
/// files, and they drift. A comment above the second one already said
/// "adding one to the overlay means adding it here", and a panel was
/// still added to one and not the other — leaving it reachable only by
/// typing it into the options string by hand.
///
/// So the lists are checked against each other rather than trusted.
#[test]
fn every_overlay_panel_is_offered_in_settings() {
    // The desktop app's list, read as source: the daemon does not depend
    // on the app, and the two are in one workspace, so this always runs.
    let settings = include_str!("../../../norrlog/src/overlay_settings.rs");
    let settings = &settings[settings
        .find("pub const PANELS")
        .expect("overlay_settings.rs still has PANELS")..];
    let settings = &settings[..settings.find("];").expect("PANELS ends")];

    let panels = |src: &str, pat: &str| -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        let mut rest = src;
        while let Some(i) = rest.find(pat) {
            rest = &rest[i + pat.len()..];
            if let Some(j) = rest.find('"') {
                let name = &rest[..j];
                if !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase()) {
                    out.insert(name.to_string());
                }
            }
        }
        out
    };

    let mut in_overlay = panels(OVERLAY_JS, "panels.includes(\"");
    // An old name for `apps`, kept so saved URLs still work; Settings
    // ticks `apps` for it rather than offering it twice.
    in_overlay.remove("wanted");
    let in_settings = panels(settings, "(\"");
    assert!(!in_overlay.is_empty(), "found no panels in the overlay");

    let missing: Vec<&String> = in_overlay.difference(&in_settings).collect();
    assert!(
        missing.is_empty(),
        "the overlay has panels Settings cannot switch on: {missing:?} \
         — add them to PANELS in crates/norrlog/src/overlay_settings.rs"
    );
}

pub(super) const SAMPLE: &[&str] = &[
    "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
    "[Tue Jul 28 14:00:01 2026] You slash a lesser mummy for 100 points of damage.",
    "[Tue Jul 28 14:00:02 2026] You have slain a lesser mummy!",
    "[Tue Jul 28 14:00:03 2026] --You have looted a Mummy Wrap from a lesser mummy's corpse.--",
    "[Tue Jul 28 15:00:00 2026] You slash a giant rat for 40 points of damage.",
    "[Tue Jul 28 15:00:01 2026] You have slain a giant rat!",
    "[Tue Jul 28 16:00:00 2026] You slash a bat for 5 points of damage.",
];

#[tokio::test]
async fn snapshot_endpoint_returns_state() {
    let s = state_with(SAMPLE);
    let Json(snap) = snapshot(State(s)).await;
    assert_eq!(snap.player, "Tharn");
    // Two closed fights plus the one still open; totals count the fight in
    // progress so headline figures move during combat.
    assert_eq!(snap.totals.encounters, 3);
    assert_eq!(snap.zone.as_deref(), Some("West Commonlands"));
}

#[tokio::test]
async fn encounters_endpoint_is_newest_first() {
    let s = state_with(SAMPLE);
    let Json(v) = encounters(
        State(s),
        Query(Page::default()),
        Query(FightFilter::default()),
    )
    .await;
    assert_eq!(v["total"], 2);
    let list = v["encounters"].as_array().unwrap();
    assert_eq!(list[0]["title"], "a giant rat", "newest fight should lead");
}

#[tokio::test]
async fn encounters_endpoint_filters_by_search() {
    let s = state_with(SAMPLE);
    let Json(v) = encounters(
        State(s),
        Query(Page::default()),
        Query(FightFilter {
            search: Some("mummy".into()),
            ..FightFilter::default()
        }),
    )
    .await;
    assert_eq!(v["total"], 1);
    assert_eq!(v["encounters"][0]["title"], "a lesser mummy");
}

/// A creature folded into "+N more" is still findable by name.
///
/// A fight is titled after whichever creature took the most damage, so a
/// pull with adds hides the rest behind a count. Searching titles alone
/// found 32% of the fights that actually contained the named creature on
/// a real log, where two thirds of fights have more than one opponent —
/// which reads as the parser having missed them.
#[tokio::test]
async fn search_finds_a_mob_the_title_folded_away() {
    // One fight, two opponents: the rat took more damage, so it is the
    // title and the bat is the "+1 more".
    let s = state_with(&[
        "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
        "[Tue Jul 28 14:00:01 2026] You slash a giant rat for 100 points of damage.",
        "[Tue Jul 28 14:00:02 2026] You slash a dusty bat for 10 points of damage.",
        "[Tue Jul 28 14:00:03 2026] You have slain a dusty bat!",
        "[Tue Jul 28 14:00:04 2026] You have slain a giant rat!",
        // Far enough later to close the fight above: the list serves
        // closed encounters, and nothing in a log says a pull is over.
        "[Tue Jul 28 15:00:00 2026] You slash a lesser mummy for 5 points of damage.",
    ]);
    let query = |search: &str| FightFilter {
        search: Some(search.into()),
        ..FightFilter::default()
    };

    let Json(v) = encounters(
        State(s.clone()),
        Query(Page::default()),
        Query(query("giant rat")),
    )
    .await;
    assert_eq!(v["total"], 1, "the titled mob was always findable");
    assert_eq!(v["encounters"][0]["title"], "a giant rat (+1 more)");

    let Json(v) = encounters(State(s), Query(Page::default()), Query(query("dusty bat"))).await;
    assert_eq!(v["total"], 1, "the folded-away mob must be findable too");
    // And the row can say which creature matched, rather than showing a
    // title with the searched name nowhere in it.
    let foes = v["encounters"][0]["opponents"].as_array().unwrap();
    assert!(
        foes.iter().any(|o| o == "a dusty bat"),
        "opponents should name every creature: {foes:?}"
    );
}

/// A pull arrives as one row; asking for mobs breaks it into its creatures.
///
/// The unit a fight is measured in and the unit it is looked for in are
/// not the same. A meter wants the pull — your damage over it is one
/// number — and "how did I do against a skeletal monk" wants the creature.
#[tokio::test]
async fn the_mobs_view_splits_a_pull_into_its_creatures() {
    let s = state_with(&[
        "[Tue Jul 28 14:00:00 2026] You have entered West Commonlands.",
        "[Tue Jul 28 14:00:01 2026] You slash a giant rat for 100 points of damage.",
        "[Tue Jul 28 14:00:02 2026] You slash a dusty bat for 10 points of damage.",
        "[Tue Jul 28 14:00:03 2026] You have slain a dusty bat!",
        "[Tue Jul 28 14:00:04 2026] You have slain a giant rat!",
        "[Tue Jul 28 15:00:00 2026] You slash a lesser mummy for 5 points of damage.",
    ]);
    let query = |search: Option<&str>| FightFilter {
        search: search.map(Into::into),
        ..FightFilter::default()
    };

    // One fight, two creatures.
    let Json(v) = encounters(State(s.clone()), Query(Page::default()), Query(query(None))).await;
    assert_eq!(v["total"], 1, "the pull is still one fight");
    let Json(v) = mobs(State(s.clone()), Query(Page::default()), Query(query(None))).await;
    assert_eq!(v["total"], 2, "and two mobs");

    // Asking for one creature returns that creature, not its whole pull.
    let Json(v) = mobs(
        State(s),
        Query(Page::default()),
        Query(query(Some("dusty bat"))),
    )
    .await;
    assert_eq!(v["total"], 1);
    let row = &v["mobs"][0];
    assert_eq!(row["name"], "a dusty bat");
    assert_eq!(
        row["damage_done_to_it"], 10,
        "its own damage, not the pull's"
    );
    assert_eq!(row["kills"], 1);
    assert_eq!(row["shared_with"], 1, "and it says it shared the fight");
}

#[tokio::test]
async fn encounters_endpoint_paginates() {
    let s = state_with(SAMPLE);
    let Json(v) = encounters(
        State(s),
        Query(Page {
            limit: Some(1),
            offset: Some(1),
        }),
        Query(FightFilter::default()),
    )
    .await;
    assert_eq!(v["total"], 2, "total counts all matches, not the page");
    assert_eq!(v["encounters"].as_array().unwrap().len(), 1);
    assert_eq!(v["encounters"][0]["title"], "a lesser mummy");
}

/// The spell card reads this through the API crate's types. The site is
/// unreachable here, so the card is the spell file's alone; a name the
/// file does not know is `unknown`, which draws no card.
#[tokio::test]
async fn spell_lookup_matches_the_api_type() {
    use norrlog_core::class::{Class, CLASS_CANNOT_CAST, CLASS_COUNT};
    use norrlog_core::spell::Spell;
    let mut levels = [CLASS_CANNOT_CAST; CLASS_COUNT];
    levels[Class::Shaman.index()] = 49;
    let bolt = Spell {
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
        class_levels: levels,
        good_effect: 0,
        category_id: 0,
        timer: 0,
        is_charm: false,
        linked: Vec::new(),
        procs: Vec::new(),
    };
    let s = state_with(&[]);
    *s.engine.locked("test") =
        Engine::new("Tharn".into(), SpellDb::from_spells([(436, bolt)].into()));
    let ask = |name: &str| {
        let mut q = std::collections::HashMap::new();
        q.insert("name".to_string(), name.to_string());
        Query(q)
    };

    let resp = spell_lookup(State(s.clone()), ask("Envenomed Bolt X")).await;
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let d: norrlog_api::SpellLookup =
        serde_json::from_slice(&body).expect("lookup matches the API type");
    assert_eq!(d.source, "local");
    let local = d
        .local
        .expect("the spell file places the rank by its base name");
    assert_eq!(local.name, "Envenomed Bolt");
    assert_eq!(local.classes[Class::Shaman.index()], 49);

    let resp = spell_lookup(State(s), ask("slash")).await;
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let d: norrlog_api::SpellLookup = serde_json::from_slice(&body).unwrap();
    assert_eq!(d.source, "unknown");
}

#[tokio::test]
async fn encounter_detail_returns_404_for_unknown_id() {
    let s = state_with(SAMPLE);
    let resp = encounter_detail(State(s), AxPath(9999)).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn encounter_detail_returns_breakdown() {
    let s = state_with(SAMPLE);
    let resp = encounter_detail(State(s.clone()), AxPath(1)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    // The GPUI parser reads this through the API crate's type; a field
    // the daemon renames or drops has to fail here, not in a window.
    let body = axum::body::to_bytes(resp.into_body(), 1 << 22)
        .await
        .unwrap();
    let d: norrlog_api::EncounterDetail =
        serde_json::from_slice(&body).expect("detail matches the API type");
    assert_eq!(d.summary.id, 1);
    assert!(d.encounter.actors.contains_key("you"));
    assert!(!d.summary.meter.is_empty(), "the detail carries the meter");
}

/// The session opens like a fight: the same type, every fight in it.
#[tokio::test]
async fn session_detail_reads_as_an_encounter() {
    let s = state_with(SAMPLE);
    let Json(v) = session_detail(State(s)).await;
    let d: norrlog_api::SessionDetail =
        serde_json::from_value(v).expect("session matches the API type");
    assert_eq!(d.detail.summary.id, 0, "no fight's id");
    assert_eq!(d.detail.summary.title, "This session");
    assert_eq!(d.fights, 1);
    assert!(d.detail.encounter.actors.contains_key("you"));
    assert!(!d.detail.summary.meter.is_empty());
    assert_eq!(d.combat_seconds, d.detail.summary.duration);
    // Every rate is over combat, the groups and their abilities too.
    let per_combat = |dmg: u64| dmg as f64 / d.combat_seconds as f64;
    let s = &d.detail.summary;
    assert!((s.your_dps - per_combat(s.your_damage)).abs() < 1.0);
    for g in &s.outgoing_groups {
        assert!((g.dps - per_combat(g.damage)).abs() < 1.0, "{}", g.group);
        for a in &g.abilities {
            assert!((a.dps - per_combat(a.damage)).abs() < 1.0, "{}", a.name);
        }
    }
}

/// An alert edit or delete the history database refuses is an error the
/// client can show, and the engine keeps what the database has: what is
/// listed now is what a restart brings back.
#[tokio::test]
async fn alert_edits_and_deletes_are_live_only_once_saved() {
    let dir = std::env::temp_dir().join(format!("norrlogd-alertsave-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = dir.join("history.db");
    let mut s = state_with(&[]);
    let store = Arc::new(Mutex::new(
        crate::store::Store::open_as(&db, "Tharn", "halas").unwrap(),
    ));
    s.store = Some(Arc::clone(&store));
    let rule = |id: &str, name: &str| -> norrlog_core::alert::AlertRule {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "trigger": {"type": "contains", "text": "tells you"},
        }))
        .unwrap()
    };
    let listed = |s: &AppState| -> Vec<(String, String)> {
        s.engine
            .locked("engine")
            .alert_rules()
            .iter()
            .map(|r| (r.id.clone(), r.name.clone()))
            .collect()
    };
    let on_disk = |db: &std::path::Path| -> Vec<(String, String)> {
        crate::store::Store::open_as(db, "Tharn", "halas")
            .unwrap()
            .alerts()
            .unwrap()
            .into_iter()
            .map(|r| (r.id, r.name))
            .collect()
    };
    let delete = |s: &AppState, id: &str| {
        delete_alert(State(s.clone()), Json(AlertIdRequest { id: id.into() }))
    };

    // A working database: saved, live, and on disk for a restart.
    let resp = put_alert(State(s.clone()), Json(rule("a", "first"))).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let want = vec![("a".to_string(), "first".to_string())];
    assert_eq!(listed(&s), want);
    assert_eq!(on_disk(&db), want);

    // The database unavailable: an edit and a delete are both errors, and
    // neither changes the engine.
    {
        let held = Arc::clone(&store);
        let _ = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("poison the store");
        })
        .join();
    }
    let resp = put_alert(State(s.clone()), Json(rule("a", "renamed"))).await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 16)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Not saved"));
    let resp = delete(&s, "a").await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 16)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Not deleted"));
    assert_eq!(listed(&s), want, "still listed, as a restart would list it");
    assert_eq!(on_disk(&db), want);

    // A working database again: the delete goes through, live and on disk.
    s.store = Some(Arc::new(Mutex::new(
        crate::store::Store::open_as(&db, "Tharn", "halas").unwrap(),
    )));
    assert_eq!(delete(&s, "a").await.status(), StatusCode::OK);
    assert!(listed(&s).is_empty());
    assert!(on_disk(&db).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

// ---- helpers shared by the per-area test modules ---------------------------

/// A directory of its own under the system temp dir, removed when dropped.
/// Never anything under the user's config, data or game folders.
pub(super) struct TempDir(pub(super) std::path::PathBuf);

impl TempDir {
    pub(super) fn new(tag: &str) -> TempDir {
        let d = std::env::temp_dir().join(format!(
            "norrlogd-srv-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        TempDir(d)
    }

    pub(super) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A response's status and its body as JSON (`Null` when it is not JSON).
pub(super) async fn json_of(resp: Response) -> (StatusCode, serde_json::Value) {
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), 1 << 24)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
    )
}

/// A response's status, headers and body as text.
pub(super) async fn text_of(resp: Response) -> (StatusCode, axum::http::HeaderMap, String) {
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), 1 << 24)
        .await
        .unwrap();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

/// `GET uri` through the whole router, query parsing included.
pub(super) async fn get_via_router(s: &AppState, uri: &str) -> Response {
    tower::ServiceExt::oneshot(
        router(s.clone()),
        axum::http::Request::get(uri)
            .body(axum::body::Body::empty())
            .unwrap(),
    )
    .await
    .unwrap()
}

/// A mark that applies but cannot be saved says so, and is still in effect;
/// once the folder can be written, the next mark saves it along with its own.
/// The app shows that answer beside the control, so its words matter.
#[tokio::test]
async fn a_mark_that_cannot_be_saved_says_so_and_a_retry_saves_it() {
    let tmp = TempDir::new("mark-save");
    // A file where the settings folder should be: nothing can be written.
    let dir = tmp.path().join("settings");
    std::fs::write(&dir, "not a folder").unwrap();
    let s = state_with(&[]);
    {
        let mut engine = s.engine.locked("test");
        let e = std::mem::replace(
            &mut *engine,
            Engine::new("Tharn".to_string(), SpellDb::empty()),
        );
        *engine = e.with_settings_dir(Some(dir.clone()));
    }
    let post = |path: &'static str, body: serde_json::Value| {
        let s = s.clone();
        async move {
            json_of(
                tower::ServiceExt::oneshot(
                    router(s),
                    axum::http::Request::post(path)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap(),
            )
            .await
        }
    };
    let marked = |s: &AppState| -> Vec<String> {
        let mut v: Vec<_> = s
            .engine
            .locked("test")
            .actor_marks()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        v.sort();
        v
    };

    let (status, v) = post(
        "/api/actor-marks",
        serde_json::json!({ "name": "Orrin", "role": "player" }),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let why = v["error"].as_str().unwrap_or_default();
    assert!(why.starts_with("Changed for now, but not saved: "), "{v}");
    assert_eq!(marked(&s), ["orrin"], "in effect all the same");

    // The folder is put right; the retry saves both.
    std::fs::remove_file(&dir).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let (status, v) = post(
        "/api/actor-marks",
        serde_json::json!({ "name": "Garrow", "role": "player" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(marked(&s), ["garrow", "orrin"]);
    let file = std::fs::read_to_string(dir.join("actor-marks.json")).unwrap();
    assert!(
        file.contains("orrin") && file.contains("garrow"),
        "the unsaved mark went with the next: {file}"
    );
}

/// The bestiary answers `unchanged`, with no rows, to an asker holding the
/// current stamp, and in full to one holding an older one.
#[tokio::test]
async fn the_bestiary_is_sent_again_only_when_it_moved() {
    let s = state_with(SAMPLE);
    let get = |since: &str| {
        let app = router(s.clone());
        let path = format!("/api/bestiary?since={since}");
        async move {
            json_of(
                tower::ServiceExt::oneshot(
                    app,
                    axum::http::Request::get(path)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
            )
            .await
            .1
        }
    };
    let first = get("").await;
    let stamp = first["stamp"].as_str().unwrap().to_string();
    assert!(!stamp.is_empty());
    assert_eq!(first["unchanged"], false);
    assert!(!first["npcs"].as_array().unwrap().is_empty());
    let again = get(&stamp).await;
    assert_eq!(again["unchanged"], true);
    assert!(again["npcs"].as_array().unwrap().is_empty());
    let stale = get("0").await;
    assert_eq!(stale["unchanged"], false);
    assert_eq!(stale["stamp"], first["stamp"]);
}
