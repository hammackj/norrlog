use super::*;

/// A bundle carries only what was played, and the daemon's own reads do
/// not change.
#[test]
fn a_bundle_leaves_out_the_test_server_and_scratch_logs() {
    let s = Store::in_memory().unwrap();
    for (server, source, item, n) in [
        (
            "freeport",
            "/mnt/Logs/eqlog_Tharn_freeport.txt",
            "Rusty Dagger",
            3,
        ),
        (
            "test",
            "/mnt/Logs/eqlog_Brennagh_test.txt",
            "Rusty Dagger",
            5,
        ),
        (
            "freeport",
            "/tmp/scratch/eqlog_Capped_freeport.txt",
            "Bone Chips",
            7,
        ),
    ] {
        s.conn
            .execute(
                "INSERT INTO item_drops (game, character, server, source, item, npc,
                                         zones, looted, quantity, first_seen, last_seen)
                 VALUES ('everquest-legends', 'X', ?1, ?2, ?3, 'a skeleton', '', ?4, ?4, 1, 2)",
                params![server, source, item, n],
            )
            .unwrap();
        s.conn
            .execute(
                "INSERT INTO npc_kills (game, character, server, source, npc, kills)
                 VALUES ('everquest-legends', 'X', ?1, ?2, 'a skeleton', ?3)",
                params![server, source, n],
            )
            .unwrap();
        s.conn
            .execute(
                "INSERT INTO sources (path, last_seen, bytes) VALUES (?1, 2, 1)",
                params![source],
            )
            .unwrap();
    }
    let b = crate::bundle::build(&s, None, "operator", 10).unwrap();
    let drops: Vec<(String, u64)> = b.drops.iter().map(|d| (d.item.clone(), d.looted)).collect();
    assert_eq!(drops, [("Rusty Dagger".to_string(), 3)]);
    assert_eq!(b.kills.iter().map(|k| k.kills).sum::<u64>(), 3);
    let logs: Vec<String> = b.logs.iter().map(|l| l.id.clone()).collect();
    assert_eq!(
        logs,
        [crate::bundle::log_id("/mnt/Logs/eqlog_Tharn_freeport.txt")]
    );

    // Gone with the guard: the daemon's own pages still see every log.
    let all: u64 = s.all_drops().unwrap().iter().map(|d| d.looted).sum();
    assert_eq!(all, 15);
    assert_eq!(s.sources().unwrap().len(), 3);
}

/// The raid-kill export obeys the same guard as a bundle.
///
/// One history held 46 test-server kills, and the first export sent every
/// one of them to the site.
#[test]
fn the_raid_kill_export_leaves_out_the_test_server() {
    let s = Store::in_memory().unwrap();
    for (at, character, server) in [(100, "Tharn", "freeport"), (200, "Brennagh", "test")] {
        s.conn
            .execute(
                "INSERT INTO boss_kills (timestamp, boss, difficulty, character, server)
                 VALUES (?1, 'Lady Vox', 0, ?2, ?3)",
                params![at, character, server],
            )
            .unwrap();
    }
    {
        let _played = s.played_only().unwrap();
        let kills: Vec<String> = s
            .exported_kills()
            .unwrap()
            .into_iter()
            .map(|k| k.character)
            .collect();
        assert_eq!(kills, ["Tharn"]);
        assert_eq!(
            s.kill_scopes().unwrap(),
            [("Tharn".to_string(), "freeport".to_string())]
        );
    }
    assert_eq!(
        s.exported_kills().unwrap().len(),
        2,
        "unguarded, the daemon sees both"
    );
}

/// A record built the way the engine builds one, so these exercise the
/// real collectors rather than hand-written rows.
fn record_over(text: &str) -> crate::record::Settled {
    let mut e = crate::engine::Engine::with_game(
        "Tharn".to_string(),
        norrlog_core::spell::SpellDb::empty(),
        norrlog_core::game::Game::EverQuestLegends,
    );
    for line in text.lines() {
        e.push_line(line);
    }
    e.record()
}

const RIVERVALE: &str = "\
[Tue Jul 28 15:03:10 2026] You have entered Rivervale.
[Tue Jul 28 15:03:11 2026] You say, '--EQLCartographer--Ranger Guildmaster'
[Tue Jul 28 15:03:12 2026] You say, 'Hail, Megosh Thistlethorn'
[Tue Jul 28 15:03:13 2026] Your Location is -27.08, -440.14, -11.75
[Tue Jul 28 15:03:14 2026] Megosh Thistlethorn glowers at you dubiously -- what would you like your tombstone to say? (Lvl: 70)
[Tue Jul 28 15:03:15 2026] [50 WAR/DRU/BRD] Tharn (Ogre) ZONE: Rivervale (rivervale)
[Tue Jul 28 15:03:16 2026] You have become better at Baking! (42)
";

/// The same log read as each game files two sets of rows, and rows filed
/// as Legends before the games were told apart move when their log's
/// path says it was live EverQuest.
#[test]
fn the_two_games_records_are_kept_apart_and_old_live_rows_move() {
    let dir = std::env::temp_dir().join(format!("eqlp-retag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("history.db");
    let live = "/games/Everquest/Logs/eqlog_Dorrak_drinal.txt";
    let legends = "/games/EverquestLegends/Logs/eqlog_Dorrak_drinal.txt";
    let nameless = "/tmp/eqlog_Dorrak_drinal.txt";
    {
        let mut st = Store::open_as(&db, "Dorrak", "drinal").unwrap();
        let rec = record_over(RIVERVALE);
        st.put_record(Game::EverQuest, live, &rec).unwrap();
        st.put_record(Game::EverQuestLegends, legends, &rec)
            .unwrap();
        let n = |g| st.record_reports(g).unwrap().consider.considers.len();
        assert!(n(Game::EverQuest) > 0);
        assert_eq!(
            n(Game::EverQuest),
            n(Game::EverQuestLegends),
            "the same inputs, kept apart"
        );
        assert_eq!(n(Game::Unknown), 0, "neither game's rows read as unknown");
        // Rows filed before the games were told apart: all `eql`.
        st.put_record(Game::EverQuestLegends, live, &rec).unwrap();
        st.put_record(Game::EverQuestLegends, nameless, &rec)
            .unwrap();
    }
    let st = Store::open_as(&db, "Dorrak", "drinal").unwrap();
    let sources = |g: &str| -> Vec<String> {
        st.conn
            .prepare("SELECT DISTINCT source FROM considers WHERE game = ?1 ORDER BY source")
            .unwrap()
            .query_map(params![g], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(
        sources("eq"),
        [live],
        "the live install's rows moved off eql"
    );
    assert_eq!(
        sources("eql"),
        [legends, nameless],
        "a path naming neither game is not guessed at"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// What went in comes back out.
#[test]
fn the_record_survives_a_round_trip() {
    let mut st = Store::in_memory().unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &record_over(RIVERVALE))
        .unwrap();
    let r = st.record_reports(Game::EverQuestLegends).unwrap();

    assert_eq!(r.players.source, "history");
    assert!(r.players.players.iter().any(|p| p.name == "Tharn"));
    assert!(r
        .consider
        .considers
        .iter()
        .any(|c| c.creature.contains("Megosh")));
    assert_eq!(
        r.skills
            .skills
            .iter()
            .find(|s| s.skill == "Baking")
            .map(|s| s.at_least),
        Some(42)
    );
    assert_eq!(
        r.carto
            .markers
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Megosh Thistlethorn"]
    );
    assert_eq!(r.carto.zones.len(), 1);
}

/// Re-reading a log replaces that log's rows and nothing else. Without the
/// per-source key a second parse would double every count.
#[test]
fn re_reading_one_log_replaces_only_its_own_rows() {
    let mut st = Store::in_memory().unwrap();
    let rec = record_over(RIVERVALE);
    st.put_record(Game::EverQuestLegends, "log-a", &rec)
        .unwrap();
    let once = st.record_reports(Game::EverQuestLegends).unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &rec)
        .unwrap();
    let twice = st.record_reports(Game::EverQuestLegends).unwrap();
    assert_eq!(
        once.consider.considers[0].considers, twice.consider.considers[0].considers,
        "a second read of the same log is the same reading, not twice as much"
    );
    assert_eq!(once.carto.markers.len(), twice.carto.markers.len());

    // A second log adds to it.
    st.put_record(Game::EverQuestLegends, "log-b", &rec)
        .unwrap();
    let both = st.record_reports(Game::EverQuestLegends).unwrap();
    assert_eq!(
        both.consider.considers[0].considers,
        twice.consider.considers[0].considers * 2,
        "two logs that saw the same thing saw it twice"
    );
}

/// Where a drop happened survives the trip to disk, folds a graded name
/// onto its base the way the parent row does, and does not double when
/// the same log is read twice.
///
/// The fold is the part worth a test. `all_drops` folds
/// `Woven Skull Cap +1` onto `Woven Skull Cap`; if the breakdown did not
/// fold identically, a row would carry places summing to more loots than
/// the row itself records, and the difference would look like a parser
/// fault rather than a join.
#[test]
fn drop_places_survive_the_round_trip_and_fold_like_their_row() {
    use norrlog_core::drops::{DropPlace, DropReport, DropSighting, ItemDrops};
    use norrlog_core::game::Game;

    let sighting = |zone: &str, mode: &str, difficulty: u8, looted: u64| DropSighting {
        npc: "a black wolf".into(),
        zones: vec![zone.to_string()],
        places: vec![DropPlace {
            zone: zone.to_string(),
            mode: mode.to_string(),
            difficulty,
            looted,
            quantity: looted,
        }],
        looted,
        left: 0,
        quantity: looted,
        kills: looted,
        grades: Vec::new(),
        first_seen: 1,
        last_seen: 2,
    };
    let report = DropReport {
        game: Game::EverQuestLegends,
        kills: Vec::new(),
        items: vec![
            ItemDrops {
                item: "Woven Skull Cap".into(),
                game: Game::EverQuestLegends,
                sources: vec![sighting("rivervale", "open", 0, 5)],
                looted: 5,
                left: 0,
                quantity: 5,
                grades: Vec::new(),
            },
            // The same item under its graded name, as rows written before
            // the ungraded key are still on file.
            ItemDrops {
                item: "Woven Skull Cap +1".into(),
                game: Game::EverQuestLegends,
                sources: vec![sighting("misty thicket", "instance", 1, 3)],
                looted: 3,
                left: 0,
                quantity: 3,
                grades: Vec::new(),
            },
        ],
    };

    let mut st = Store::in_memory().unwrap();
    st.put_drops("everquest-legends", "log-a", &report).unwrap();
    st.put_drops("everquest-legends", "log-a", &report).unwrap();

    let places = st.all_drop_places().unwrap();
    let key = (
        "everquest-legends".to_string(),
        "woven skull cap".to_string(),
        "a black wolf".to_string(),
    );
    let got = places
        .get(&key)
        .expect("both names fold onto the base item");
    assert_eq!(got.len(), 2, "two places, not four: {got:?}");
    assert_eq!(
        got.iter().map(|p| p.3).sum::<u64>(),
        8,
        "reading one log twice is not twice as many loots: {got:?}"
    );
    // Biggest first.
    assert_eq!(got[0].0, "rivervale");
    assert_eq!(got[0].1, "open");
    assert_eq!(got[1].2, 1, "the instance tier is kept, not flattened");
}

/// A place that stops being reported is gone, not left behind.
///
/// The parent row is keyed on the pairing so a rewrite replaces it. A
/// place is keyed on the place, so `INSERT OR REPLACE` alone would leave
/// a zone nothing supports any more sitting on file forever.
#[test]
fn a_place_that_stops_being_reported_is_removed() {
    use norrlog_core::drops::{DropPlace, DropReport, DropSighting, ItemDrops};
    use norrlog_core::game::Game;

    let report = |zone: &str| DropReport {
        game: Game::EverQuestLegends,
        kills: Vec::new(),
        items: vec![ItemDrops {
            item: "Chunk of Meat".into(),
            game: Game::EverQuestLegends,
            sources: vec![DropSighting {
                npc: "a black wolf".into(),
                zones: vec![zone.to_string()],
                places: vec![DropPlace {
                    zone: zone.to_string(),
                    mode: "open".into(),
                    difficulty: 0,
                    looted: 1,
                    quantity: 1,
                }],
                looted: 1,
                left: 0,
                quantity: 1,
                kills: 1,
                grades: Vec::new(),
                first_seen: 1,
                last_seen: 2,
            }],
            looted: 1,
            left: 0,
            quantity: 1,
            grades: Vec::new(),
        }],
    };

    let mut st = Store::in_memory().unwrap();
    st.put_drops("everquest-legends", "log-a", &report("rivervale"))
        .unwrap();
    st.put_drops("everquest-legends", "log-a", &report("misty thicket"))
        .unwrap();
    let places = st.all_drop_places().unwrap();
    let got = places
        .get(&(
            "everquest-legends".to_string(),
            "chunk of meat".to_string(),
            "a black wolf".to_string(),
        ))
        .expect("the pairing is on file");
    assert_eq!(
        got.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
        vec!["misty thicket"],
        "the zone the re-read no longer reports is gone: {got:?}"
    );
}

/// A pairing whose spelling changed is replaced, not kept beside the new
/// one.
///
/// A build up to September wrote "lizardman broodling" where the current
/// one writes "a lizardman broodling" for the same loot line. Keyed on
/// the spelling, the re-read added a row instead of replacing one, and
/// Tharn's log counted 35,965 loots against the 22,817 lines it holds.
#[test]
fn a_respelled_pairing_replaces_the_old_row() {
    use norrlog_core::drops::{DropPlace, DropReport, DropSighting, ItemDrops};
    use norrlog_core::game::Game;

    let report = |npc: &str| DropReport {
        game: Game::EverQuestLegends,
        kills: vec![(npc.to_string(), 4)],
        items: vec![ItemDrops {
            item: "Lizardman Scale".into(),
            game: Game::EverQuestLegends,
            sources: vec![DropSighting {
                npc: npc.into(),
                zones: vec!["the feerrott".into()],
                places: vec![DropPlace {
                    zone: "the feerrott".into(),
                    mode: "open".into(),
                    difficulty: 0,
                    looted: 3,
                    quantity: 3,
                }],
                looted: 3,
                left: 0,
                quantity: 3,
                kills: 4,
                grades: Vec::new(),
                first_seen: 1,
                last_seen: 2,
            }],
            looted: 3,
            left: 0,
            quantity: 3,
            grades: Vec::new(),
        }],
    };

    let mut st = Store::in_memory().unwrap();
    st.put_drops("everquest-legends", "log-a", &report("lizardman broodling"))
        .unwrap();
    // Another log's rows are not this log's to clear.
    st.put_drops("everquest-legends", "log-b", &report("lizardman broodling"))
        .unwrap();
    st.put_drops(
        "everquest-legends",
        "log-a",
        &report("a lizardman broodling"),
    )
    .unwrap();

    let rows = |table: &str, source: &str| -> Vec<String> {
        let mut q = st
            .conn
            .prepare(&format!(
                "SELECT npc FROM {table} WHERE source = ?1 ORDER BY npc"
            ))
            .unwrap();
        q.query_map([source], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        rows("item_drops", "log-a"),
        ["a lizardman broodling"],
        "the old spelling is gone"
    );
    assert_eq!(rows("npc_kills", "log-a"), ["a lizardman broodling"]);
    assert_eq!(rows("item_drops", "log-b"), ["lizardman broodling"]);
    assert_eq!(rows("npc_kills", "log-b"), ["lizardman broodling"]);
}

/// Logs with drops on file are read again once, so the respelled rows
/// `put_drops` used to leave behind are cleared by the next whole read.
#[test]
fn logs_with_drops_are_read_again_once() {
    let mut st = Store::in_memory().unwrap();
    st.note_source("/logs/a.txt", 500, 1).unwrap();
    st.note_source("/logs/b.txt", 700, 1).unwrap();
    st.conn
        .execute(
            "INSERT INTO item_drops (game, character, server, source, item, npc, zones,
             looted, quantity, first_seen, last_seen)
             VALUES ('everquest-legends','Test','test','/logs/a.txt','Bone Chips',
             'a decaying skeleton','',1,1,1,1)",
            [],
        )
        .unwrap();
    st.reread_logs_with_drops_once().unwrap();
    let bytes = |st: &Store| {
        st.sources()
            .unwrap()
            .into_iter()
            .map(|(p, _, b)| (p, b))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let got = bytes(&st);
    assert_eq!(got["/logs/a.txt"], 0, "a log with drops is read again");
    assert_eq!(got["/logs/b.txt"], 700, "one without is left alone");

    st.note_source("/logs/a.txt", 500, 2).unwrap();
    st.reread_logs_with_drops_once().unwrap();
    assert_eq!(bytes(&st)["/logs/a.txt"], 500, "and only once");
}

/// A skill ceiling is the highest anybody reached, so a shorter re-read
/// cannot lower it — the one table here that is not a running total.
#[test]
fn a_skill_ceiling_never_falls() {
    let mut st = Store::in_memory().unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &record_over(RIVERVALE))
        .unwrap();
    let lower = "[Tue Jul 28 15:03:16 2026] You have become better at Baking! (7)\n";
    st.put_record(Game::EverQuestLegends, "log-a", &record_over(lower))
        .unwrap();
    let r = st.record_reports(Game::EverQuestLegends).unwrap();
    assert_eq!(
        r.skills
            .skills
            .iter()
            .find(|s| s.skill == "Baking")
            .map(|s| s.at_least),
        Some(42),
        "a lower reading is an older one"
    );
}

/// Levels and their counts come back exactly, one row per level.
///
/// The shape that makes this worth asserting is a creature seen at two
/// levels: the store holds one row per level and the reader has to fold
/// them back into one creature without summing them into a single number.
/// A level that changed between patches is two readings, not one
/// overwriting the other.
#[test]
fn a_creature_seen_at_two_levels_keeps_both() {
    let log = "\
[Tue Jul 28 15:03:14 2026] a rat glowers at you dubiously -- what would you like your tombstone to say? (Lvl: 12)
[Tue Jul 28 15:04:14 2026] a rat glowers at you dubiously -- what would you like your tombstone to say? (Lvl: 12)
[Tue Jul 28 15:05:14 2026] a rat glowers at you dubiously -- what would you like your tombstone to say? (Lvl: 13)
";
    let settled = record_over(log);
    let mut st = Store::in_memory().unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &settled)
        .unwrap();
    let r = st.record_reports(Game::EverQuestLegends).unwrap();

    let row = r.consider.considers.first().expect("the rat");
    assert_eq!(row.creature, "rat");
    assert_eq!(
        row.levels
            .iter()
            .map(|l| (l.level, l.times))
            .collect::<Vec<_>>(),
        vec![(12, 2), (13, 1)],
        "two levels, each with its own count"
    );
    assert_eq!(row.considers, 3, "and the total is their sum");
}

/// A bestiary built the way the engine builds one, so the test exercises
/// the real report rather than hand-written rows.
fn bestiary(
    character: &str,
    zone: &str,
    level: u32,
    kills: &[(i64, u64)],
) -> (
    norrlog_core::bestiary::BestiaryReport,
    Vec<norrlog_core::bestiary::HealthSample>,
) {
    use norrlog_core::bestiary::{Bestiary, Swing};
    let mut b = Bestiary::new(norrlog_core::game::Game::EverQuestLegends, character);
    b.on_level(level);
    b.on_stance("defensive");
    b.on_zone(zone);
    for (at, hp) in kills {
        b.on_damage_to(*at, "a fire giant", *hp);
        b.on_kill(*at, "a fire giant");
        b.on_swing(*at, "a fire giant", Swing::Hit(*hp / 100));
    }
    (b.report(), b.health_samples())
}

/// A re-read that spells a creature differently replaces the old row
/// rather than sitting beside it.
///
/// Older builds filed "fire giant" where this one files "a fire giant".
/// Keyed on the spelling, the re-read left both, and the merge, which
/// folds on identity, added their kills: the live history had 2,755
/// creatures counted twice this way. The proved body type comes across.
#[test]
fn a_respelled_creature_replaces_its_old_row() {
    use norrlog_core::bestiary::CreatureKind;
    let mut s = Store::in_memory().unwrap();
    let zone = "Nagafen's Lair - Solo 4 (Refined)";

    let (mut old, mut old_hp) = bestiary("Tharn", zone, 50, &[(100, 20000), (200, 21000)]);
    for p in &mut old.npcs {
        p.name = "fire giant".into();
        p.key = String::new();
        p.kind = Some(CreatureKind::Undead);
    }
    for h in &mut old_hp {
        h.name = "fire giant".into();
    }
    s.put_bestiary("everquest-legends", "/logs/one.txt", &old, &old_hp)
        .unwrap();

    let (new, new_hp) = bestiary("Tharn", zone, 50, &[(100, 20000), (200, 21000)]);
    s.put_bestiary("everquest-legends", "/logs/one.txt", &new, &new_hp)
        .unwrap();

    let (profiles, health) = s.bestiary_excluding("everquest-legends", "").unwrap();
    let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["a fire giant"], "the old spelling is gone");
    assert_eq!(health.len(), 2, "and so are its health samples");
    let merged = norrlog_core::bestiary::merge(profiles, &health);
    assert_eq!(merged[0].kills, 2, "counted once, not twice");
    assert_eq!(merged[0].melee.iter().map(|m| m.swings).sum::<u64>(), 2);
    assert_eq!(merged[0].kind, Some(CreatureKind::Undead), "the proof kept");
}

/// A body type is proved by a single spell landing, which may happen once
/// in one log and never again. So it has to survive the round trip, survive
/// a re-parse of a log that no longer reaches that cast, and reach a
/// creature the other log only ever hit with a sword.
#[test]
fn a_proved_body_type_outlives_the_cast_that_proved_it() {
    use norrlog_core::bestiary::CreatureKind;
    let mut s = Store::in_memory().unwrap();
    let zone = "Nagafen's Lair - Solo 4 (Refined)";

    let (mut proved, proved_hp) = bestiary("Tharn", zone, 50, &[(100, 20000)]);
    proved.npcs[0].kind = Some(CreatureKind::Undead);
    s.put_bestiary("everquest-legends", "/logs/one.txt", &proved, &proved_hp)
        .unwrap();

    // The same log flushed again after the casts scrolled out of range,
    // and a second log that never saw one at all.
    let (bare, bare_hp) = bestiary("Tharn", zone, 50, &[(100, 20000)]);
    assert_eq!(bare.npcs[0].kind, None, "this one proves nothing");
    s.put_bestiary("everquest-legends", "/logs/one.txt", &bare, &bare_hp)
        .unwrap();
    s.put_bestiary("everquest-legends", "/logs/two.txt", &bare, &bare_hp)
        .unwrap();

    let (profiles, health) = s
        .bestiary_excluding("everquest-legends", "/no/such/log.txt")
        .unwrap();
    let merged = norrlog_core::bestiary::merge(profiles, &health);
    assert_eq!(merged.len(), 1);
    assert_eq!(
        merged[0].kind,
        Some(CreatureKind::Undead),
        "nothing may unprove it"
    );
}

/// The whole reason the bestiary is persisted: a creature's record has to
/// outlive the log file it was seen in, and two logs have to add up.
///
/// Re-reading one log replaces its own rows rather than doubling them —
/// the same property the drop and vendor tables need, and the one that
/// makes a periodic flush safe to run as often as we like.
#[test]
fn a_creature_survives_its_log_and_two_logs_add_up() {
    let mut s = Store::in_memory().unwrap();
    let zone = "Nagafen's Lair - Solo 4 (Refined)";
    let (first, first_hp) = bestiary("Tharn", zone, 50, &[(100, 20000), (200, 22000)]);
    let (second, second_hp) = bestiary("Tharn", zone, 50, &[(900, 24000)]);

    s.put_bestiary("everquest-legends", "/logs/one.txt", &first, &first_hp)
        .unwrap();
    // Flushed twice, as the daemon really does on its timer.
    s.put_bestiary("everquest-legends", "/logs/one.txt", &first, &first_hp)
        .unwrap();
    s.put_bestiary("everquest-legends", "/logs/two.txt", &second, &second_hp)
        .unwrap();

    let (profiles, health) = s
        .bestiary_excluding("everquest-legends", "/no/such/log.txt")
        .unwrap();
    let merged = norrlog_core::bestiary::merge(profiles, &health);

    assert_eq!(merged.len(), 1, "one creature across both logs: {merged:?}");
    let p = &merged[0];
    assert_eq!(
        p.kills, 3,
        "a second flush of the same log must not double it"
    );
    assert_eq!(p.zone, "Nagafen's Lair");
    assert_eq!((p.mode, p.difficulty), (norrlog_core::zone::Mode::Solo, 4));
    assert_eq!((p.first_seen, p.last_seen), (100, 900));
    assert_eq!(
        (
            p.health_samples,
            p.health_min,
            p.health_median,
            p.health_max
        ),
        (3, 20000, 22000, 24000),
        "every sample kept, and the median taken over all of them"
    );
    // Melee round-trips with the pairing intact, stance and all.
    assert_eq!(p.melee.len(), 1);
    assert_eq!(
        (
            p.melee[0].character.as_str(),
            p.melee[0].level,
            p.melee[0].stance.as_str()
        ),
        ("Tharn", 50, "defensive")
    );
    assert_eq!(p.melee[0].swings, 3);
}

/// The exclusion the API depends on. The followed log is stored *and*
/// live in the engine, so the stored side must be able to leave it out —
/// otherwise every kill in the open file counts twice.
#[test]
fn the_followed_log_can_be_left_out_of_the_stored_side() {
    let mut s = Store::in_memory().unwrap();
    let zone = "Befallen 2 (Adaptive)";
    let (old, old_hp) = bestiary("Tharn", zone, 30, &[(100, 1000)]);
    let (live, live_hp) = bestiary("Tharn", zone, 30, &[(500, 1200), (600, 1100)]);
    s.put_bestiary("everquest-legends", "/logs/old.txt", &old, &old_hp)
        .unwrap();
    s.put_bestiary("everquest-legends", "/logs/live.txt", &live, &live_hp)
        .unwrap();

    let (profiles, health) = s
        .bestiary_excluding("everquest-legends", "/logs/live.txt")
        .unwrap();
    // Only the old log came back...
    assert_eq!(
        norrlog_core::bestiary::merge(profiles.clone(), &health)[0].kills,
        1
    );

    // ...so adding the engine's own view gives each kill exactly once.
    let combined = norrlog_core::bestiary::merge(
        live.npcs.clone().into_iter().chain(profiles),
        &[health, live_hp].concat(),
    );
    assert_eq!(combined[0].kills, 3);
    assert_eq!(combined[0].health_samples, 3);
}

/// The level a rolled log has to be told, and where each answer comes
/// from. Getting this wrong files hours of swings under a pairing that
/// never rejoins the real one.
#[test]
fn the_last_known_level_prefers_direct_evidence_over_inference() {
    let mut s = Store::in_memory().unwrap();
    assert_eq!(
        s.last_known_level().unwrap(),
        0,
        "nothing on file is not level zero, and the caller must not seed it"
    );

    // A completed level 49 means 50 was reached — the row itself never
    // says 50, which is exactly the trap.
    s.put_levels(&[StoredLevel {
        level: 49,
        started: 10,
        ended: 20,
        seconds: 10,
        kills: 5,
        percent: 100.0,
        build: String::new(),
        zones: "[]".into(),
    }])
    .unwrap();
    assert_eq!(s.last_known_level().unwrap(), 50);

    // The bestiary's own rows outrank that inference.
    let (report, health) = bestiary("Test", "Befallen 2 (Adaptive)", 52, &[(100, 900)]);
    s.put_bestiary("everquest-legends", "/logs/one.txt", &report, &health)
        .unwrap();
    assert_eq!(s.last_known_level().unwrap(), 52);

    // And a level stated by hand still counts when it is the highest.
    s.put_class_level("WAR", 60, 30).unwrap();
    assert_eq!(s.last_known_level().unwrap(), 60);
}

/// Another character's level must not leak into this one's — an alt who
/// has never left Qeynos would otherwise be seeded at the main's cap.
#[test]
fn an_xp_bar_reading_is_kept_per_character_and_can_be_forgotten() {
    let mut s = Store::in_memory().unwrap();
    assert_eq!(s.xp_bar().unwrap(), None);
    let bar = crate::engine::XpBar {
        level: 68,
        stated: 3.331,
        counted: 1.25,
    };
    s.put_xp_bar(Some(bar), 1).unwrap();
    assert_eq!(s.xp_bar().unwrap(), Some(bar));
    let me = s.character.clone();
    s.character = "Someone".into();
    assert_eq!(s.xp_bar().unwrap(), None, "another character's bar");
    s.character = me;
    s.put_xp_bar(None, 2).unwrap();
    assert_eq!(s.xp_bar().unwrap(), None);
}

#[test]
fn the_last_known_level_is_per_character() {
    let dir = std::env::temp_dir().join("norrlog-bestiary-level-test");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("history.db");

    let mut main = Store::open_as(&path, "Tharn", "freeport").unwrap();
    let (report, health) = bestiary("Tharn", "Befallen 2 (Adaptive)", 52, &[(100, 900)]);
    main.put_bestiary("everquest-legends", "/logs/one.txt", &report, &health)
        .unwrap();
    assert_eq!(main.last_known_level().unwrap(), 52);
    drop(main);

    let alt = Store::open_as(&path, "Grimhide", "freeport").unwrap();
    assert_eq!(
        alt.last_known_level().unwrap(),
        0,
        "an alt starts from nothing, not from the main's level"
    );
}

/// Two games are two sets of creatures. Pooling them would assert that a
/// fire giant in EverQuest has the health of one in Legends.
#[test]
fn one_game_never_reads_back_anothers_creatures() {
    let mut s = Store::in_memory().unwrap();
    let (eql, eql_hp) = bestiary("Tharn", "Nagafen's Lair", 50, &[(100, 20000)]);
    s.put_bestiary("everquest-legends", "/logs/eql.txt", &eql, &eql_hp)
        .unwrap();
    s.put_bestiary("everquest", "/logs/eq.txt", &eql, &eql_hp)
        .unwrap();

    let (profiles, health) = s.bestiary_excluding("everquest", "/none").unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(health.len(), 1);
    assert_eq!(profiles[0].game, norrlog_core::game::Game::EverQuest);
}

/// A creature's identity includes the tier, in storage as much as in
/// memory. If the table pooled them, the harder one's health would be
/// averaged away with the easier one's.
#[test]
fn stored_tiers_stay_separate_creatures() {
    let mut s = Store::in_memory().unwrap();
    let (t1, t1_hp) = bestiary(
        "Tharn",
        "Nagafen's Lair - Solo 1 (Awakened)",
        50,
        &[(100, 5000)],
    );
    let (t4, t4_hp) = bestiary(
        "Tharn",
        "Nagafen's Lair - Solo 4 (Refined)",
        50,
        &[(200, 30000)],
    );
    // One log that fought it at both tiers: one report, as a whole read
    // writes it.
    let mut both = t1;
    both.npcs.extend(t4.npcs);
    let both_hp: Vec<_> = t1_hp.into_iter().chain(t4_hp).collect();
    s.put_bestiary("everquest-legends", "/logs/one.txt", &both, &both_hp)
        .unwrap();

    let (profiles, health) = s.bestiary_excluding("everquest-legends", "/none").unwrap();
    let merged = norrlog_core::bestiary::merge(profiles, &health);
    assert_eq!(
        merged.len(),
        2,
        "same name and place, two tiers: {merged:?}"
    );
    let easy = merged.iter().find(|p| p.difficulty == 1).unwrap();
    let hard = merged.iter().find(|p| p.difficulty == 4).unwrap();
    assert_eq!((easy.health_median, hard.health_median), (5000, 30000));
}

fn price(
    item: &str,
    merchant: &str,
    zone: &str,
    copper: u64,
    bought: u64,
    at: i64,
) -> norrlog_core::tradeskill::ItemPrice {
    norrlog_core::tradeskill::ItemPrice {
        item: item.into(),
        unit_copper: copper,
        bought,
        quoted: 0,
        last_bought: at,
        vendors: vec![norrlog_core::tradeskill::VendorPrice {
            merchant: merchant.into(),
            zone: Some(zone.into()),
            unit_copper: copper,
            bought,
            quoted: 0,
            last_bought: at,
        }],
    }
}

/// A writer that has never heard of a column must not be able to erase it.
///
/// The reason this is a test and not a comment: for one afternoon a
/// leftover daemon from a previous build sat resetting `quoted` to 0 on
/// every row it touched, while a newly built one wrote it correctly.
/// Nothing errored, nothing conflicted, and the count simply never moved.
/// The statement is confined to the columns it names now, so a stale
/// writer is out of date rather than destructive.
#[test]
fn an_older_writer_cannot_blank_a_column_it_does_not_know() {
    let mut s = Store::in_memory().unwrap();
    // The same identity put_vendors writes under, or the stale-writer
    // statement below lands on a different row and proves nothing.
    let (who, server) = {
        let (c, sv) = s.identity();
        (c.to_string(), sv.to_string())
    };

    // A current writer records a price it was quoted but never bought.
    let mut quoted_only = price("Elf Leaf", "Isslana", "The Oasis of Marr", 500, 0, 10);
    quoted_only.quoted = 3;
    quoted_only.vendors[0].quoted = 3;
    s.put_vendors("everquest-legends", "/logs/a.txt", &[quoted_only])
        .unwrap();

    // Exactly what a build predating the column writes: the same row,
    // every column it knows about, and no mention of `quoted`.
    s.conn
        .execute(
            "INSERT INTO item_vendors
               (game, character, server, source, item, merchant, zone,
                unit_copper, bought, last_bought)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(game, character, server, source, item, merchant)
             DO UPDATE SET
               zone = excluded.zone,
               unit_copper = excluded.unit_copper,
               bought = excluded.bought,
               last_bought = excluded.last_bought",
            params![
                "everquest-legends",
                who,
                server,
                "/logs/a.txt",
                "Elf Leaf",
                "Isslana",
                "The Oasis of Marr",
                500i64,
                0i64,
                20i64
            ],
        )
        .unwrap();

    let rows: i64 = s
        .conn
        .query_row("SELECT COUNT(*) FROM item_vendors", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "the stale write should have hit the same row");
    let (quoted, last): (i64, i64) = s
        .conn
        .query_row(
            "SELECT quoted, last_bought FROM item_vendors WHERE item = 'Elf Leaf'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        quoted, 3,
        "an older writer erased a column it never knew about"
    );
    assert_eq!(
        last, 20,
        "the columns it does know about should still update"
    );
}

/// Merchant prices have to survive the log they came from. Re-reading one
/// log replaces its own rows; a second log adds to them. Getting this
/// wrong either doubles the totals or throws away everything but the log
/// currently open.
#[test]
fn vendor_prices_accumulate_across_logs_and_survive_a_reparse() {
    let mut s = Store::in_memory().unwrap();
    let log_a = "/logs/eqlog_Tharn_freeport.txt";
    let log_b = "/logs/eqlog_Alt_freeport.txt";

    s.put_vendors(
        "everquest-legends",
        log_a,
        &[price(
            "Duskglow Vine",
            "Sithgok",
            "Innothule Swamp",
            654,
            1000,
            100,
        )],
    )
    .unwrap();
    // The same log read again: same keys, so the row is replaced.
    s.put_vendors(
        "everquest-legends",
        log_a,
        &[price(
            "Duskglow Vine",
            "Sithgok",
            "Innothule Swamp",
            654,
            1000,
            100,
        )],
    )
    .unwrap();

    let v = s.all_vendors().unwrap();
    assert_eq!(v.len(), 1, "a re-parse is not a second set of purchases");
    assert_eq!(v[0].5, 1000, "still a thousand, not two");

    // A different log is genuinely more data, and adds.
    s.put_vendors(
        "everquest-legends",
        log_b,
        &[price(
            "Duskglow Vine",
            "Sithgok",
            "Innothule Swamp",
            700,
            500,
            200,
        )],
    )
    .unwrap();
    let v = s.all_vendors().unwrap();
    assert_eq!(v.len(), 1, "one merchant, one item");
    assert_eq!(v[0].5, 1500, "both logs' purchases");
    assert_eq!(v[0].4, 700, "the price as of the most recent purchase");
    assert_eq!(v[0].3, "Innothule Swamp");
}

/// Two games are two datasets. The same merchant name in each must not be
/// pooled, because the price need not be the same.
#[test]
fn vendor_prices_are_not_pooled_across_games() {
    let mut s = Store::in_memory().unwrap();
    s.put_vendors(
        "everquest",
        "/logs/a.txt",
        &[price(
            "Water Flask",
            "Clork",
            "Innothule Swamp",
            10,
            100,
            100,
        )],
    )
    .unwrap();
    s.put_vendors(
        "everquest-legends",
        "/logs/b.txt",
        &[price(
            "Water Flask",
            "Clork",
            "Innothule Swamp",
            99,
            100,
            100,
        )],
    )
    .unwrap();

    let v = s.all_vendors().unwrap();
    assert_eq!(v.len(), 2, "one row per game: {v:?}");
    let games: Vec<&str> = v.iter().map(|r| r.0.as_str()).collect();
    assert!(games.contains(&"everquest") && games.contains(&"everquest-legends"));
}

fn kill(ts: i64, boss: &str, build: &str) -> StoredKill {
    StoredKill {
        timestamp: ts,
        boss: boss.into(),
        difficulty: 2,
        zone: "Nagafen's Lair - Solo 2".into(),
        solo: true,
        build: build.into(),
        duration: 100,
        your_damage: 5000,
        your_dps: 50.0,
    }
}

/// The whole point: re-reading a log must not double-count.
#[test]
fn writing_the_same_kill_twice_stores_it_once() {
    let mut s = Store::in_memory().unwrap();
    s.put_kills(&[kill(1000, "Lord Nagafen", "WAR/DRU/BRD")])
        .unwrap();
    s.put_kills(&[kill(1000, "Lord Nagafen", "WAR/DRU/BRD")])
        .unwrap();
    assert_eq!(s.kills().unwrap().len(), 1);
    assert_eq!(s.counts().unwrap().0, 1);
}

/// A later parse that knows more must improve the row, not be ignored:
/// the build label depends on evidence that may only arrive afterwards.
#[test]
fn a_later_parse_replaces_a_row_with_better_information() {
    let mut s = Store::in_memory().unwrap();
    s.put_kills(&[kill(1000, "Lord Nagafen", "")]).unwrap();
    s.put_kills(&[kill(1000, "Lord Nagafen", "WAR/DRU/BRD")])
        .unwrap();
    let k = s.kills().unwrap();
    assert_eq!(k.len(), 1);
    assert_eq!(k[0].build, "WAR/DRU/BRD");
}

/// Two bosses dying in the same second are different kills.
#[test]
fn kills_at_the_same_instant_are_kept_apart_by_name() {
    let mut s = Store::in_memory().unwrap();
    s.put_kills(&[kill(1000, "Lord Nagafen", "x"), kill(1000, "Lady Vox", "x")])
        .unwrap();
    assert_eq!(s.kills().unwrap().len(), 2);
}

#[test]
fn history_survives_reopening_the_database() {
    let dir = std::env::temp_dir().join("norrlog-store-test");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("history.db");
    {
        let mut s = Store::open_as(&path, "Tharn", "freeport").unwrap();
        s.put_kills(&[kill(1000, "Cazic-Thule", "WAR/DRU/BRD")])
            .unwrap();
    }
    let s = Store::open_as(&path, "Tharn", "freeport").unwrap();
    assert_eq!(s.kills().unwrap()[0].boss, "Cazic-Thule");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A history written before the AA table carried a game gets one filled
/// in from what each character's *own* kills say — never from whichever
/// log happens to be open when the migration runs.
#[test]
fn the_aa_game_is_backfilled_from_evidence() {
    let dir = std::env::temp_dir().join("norrlog-aa-game-test");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("history.db");

    {
        let s = Store::open_as(&path, "Orrin", "teek").unwrap();
        // Two characters' purchases, and kills that say which game each
        // of them plays. A third character has purchases and no kills:
        // nothing can speak for it.
        s.conn
            .execute_batch(
                "
            INSERT INTO npc_kills VALUES
                ('everquest-legends','Tharn','freeport','a.txt','a bat',1),
                ('everquest','Orrin','teek','b.txt','a rat',1);
            INSERT INTO aa_purchases VALUES
                ('','Tharn','freeport','Unbound Cascade',1,0,10),
                ('','Orrin','teek','Mental Clarity',1,2,20),
                ('','Ghost','nowhere','Innate Run Speed',1,1,30);
            -- Back to the shape it had before the game was a column.
            CREATE TABLE aa_old (
                character TEXT NOT NULL, server TEXT NOT NULL,
                ability TEXT NOT NULL, rank INTEGER NOT NULL,
                spent INTEGER NOT NULL DEFAULT 0, at INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (character, server, ability, rank)
            );
            INSERT INTO aa_old
                SELECT character, server, ability, rank, spent, at FROM aa_purchases;
            DROP TABLE aa_purchases;
            ALTER TABLE aa_old RENAME TO aa_purchases;
            ",
            )
            .unwrap();
    }

    // Reopening as the EverQuest character runs the migration. The
    // Legends rows must not become EverQuest ones just because that is
    // who opened the database.
    let s = Store::open_as(&path, "Orrin", "teek").unwrap();
    let mut stmt = s
        .conn
        .prepare("SELECT game FROM aa_purchases WHERE character = ?1")
        .unwrap();
    let mut game_of = |who: &str| -> String {
        stmt.query_row(params![who], |r| r.get::<_, String>(0))
            .unwrap()
    };
    assert_eq!(game_of("Tharn"), "everquest-legends");
    assert_eq!(game_of("Orrin"), "everquest");
    // Nothing could speak for this one, so it says nothing rather than
    // claiming the game of the log that opened the database.
    assert_eq!(game_of("Ghost"), "");
    drop(stmt);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two characters sharing one database must not share one history.
#[test]
fn characters_do_not_see_each_others_history() {
    let dir = std::env::temp_dir().join("norrlog-identity-test");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("history.db");

    let mut a = Store::open_as(&path, "Tharn", "freeport").unwrap();
    a.put_kills(&[StoredKill {
        timestamp: 100,
        boss: "Innoruuk".into(),
        difficulty: 4,
        zone: "Plane of Hate".into(),
        solo: false,
        build: "WAR/BRD/DRU".into(),
        duration: 300,
        your_damage: 24_274,
        your_dps: 80.9,
    }])
    .unwrap();
    a.put_sky_turnins(&[turn_in("Nature", 100, 0)]).unwrap();
    drop(a);

    let mut b = Store::open_as(&path, "Alt", "freeport").unwrap();
    assert_eq!(b.kills().unwrap().len(), 0, "an alt starts empty");
    assert_eq!(b.sky_turnin_counts().unwrap().len(), 0);
    b.put_kills(&[StoredKill {
        timestamp: 200,
        boss: "Cazic Thule".into(),
        difficulty: 1,
        zone: "Plane of Fear".into(),
        solo: true,
        build: "ROG".into(),
        duration: 60,
        your_damage: 10,
        your_dps: 1.0,
    }])
    .unwrap();
    // Same character name on a different server is a different character.
    let c = Store::open_as(&path, "Tharn", "other").unwrap();
    assert_eq!(c.kills().unwrap().len(), 0);
    drop(b);
    drop(c);

    let a = Store::open_as(&path, "Tharn", "freeport").unwrap();
    let kills = a.kills().unwrap();
    assert_eq!(kills.len(), 1);
    assert_eq!(kills[0].boss, "Innoruuk");
    assert_eq!(a.counts().unwrap().0, 1);
    assert_eq!(a.sky_turnin_counts().unwrap().len(), 1);

    let mut seen = a.characters().unwrap();
    seen.sort();
    assert_eq!(
        seen,
        vec![
            ("Alt".to_string(), "freeport".to_string(), 1),
            ("Tharn".to_string(), "freeport".to_string(), 1),
        ]
    );
    drop(a);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A log read again from its start replaces its span: the fight titled
/// after you, and the one you were never in, go; a fight outside the
/// span, from another log, stays.
#[test]
fn a_whole_read_replaces_its_span_of_fights() {
    let fight = |start: i64, title: &str| StoredEncounter {
        start,
        end: start + 10,
        title: title.into(),
        zone: "Guild Lobby".into(),
        duration: 10,
        your_damage: 0,
        your_dps: 0.0,
        total_damage: 10,
        kills: 0,
        deaths: 0,
        build: String::new(),
        difficulty: 0,
    };
    let mut s = Store::in_memory().unwrap();
    s.put_encounters(
        "eqlog_Test_test.txt",
        &[
            fight(50, "a rat"),
            fight(100, "Unknown encounter"),
            fight(200, "Tharn"),
            fight(300, "a bat"),
        ],
    )
    .unwrap();
    s.replace_encounters(
        "eqlog_Test_test.txt",
        &[fight(200, "a goblin"), fight(300, "a bat")],
    )
    .unwrap();
    let mut got: Vec<(i64, String)> = s
        .conn
        .prepare("SELECT start, title FROM encounters ORDER BY start")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            (50, "a rat".to_string()),
            (100, "Unknown encounter".to_string()),
            (200, "a goblin".to_string()),
            (300, "a bat".to_string()),
        ],
        "100 is before this read's first fight, so it is not this read's to judge"
    );
    s.replace_encounters(
        "eqlog_Test_test.txt",
        &[fight(100, "a goblin"), fight(300, "a bat")],
    )
    .unwrap();
    let n: i64 = s
        .conn
        .query_row(
            "SELECT count(*) FROM encounters WHERE title IN ('Unknown encounter', 'Tharn')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0, "both stale rows sat inside the span");
}

fn a_fight(start: i64, title: &str) -> StoredEncounter {
    StoredEncounter {
        start,
        end: start + 10,
        title: title.into(),
        zone: "Guild Lobby".into(),
        duration: 10,
        your_damage: 0,
        your_dps: 0.0,
        total_damage: 10,
        kills: 0,
        deaths: 0,
        build: String::new(),
        difficulty: 0,
    }
}

fn fights(s: &Store) -> Vec<(String, i64, String)> {
    s.conn
        .prepare("SELECT character, start, title FROM encounters ORDER BY character, start")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The delete and the inserts were two commits: an insert that failed
/// left the old fights deleted, and nothing brought them back.
#[test]
fn a_replacement_that_fails_keeps_the_fights_it_would_have_replaced() {
    let mut s = Store::in_memory().unwrap();
    s.put_encounters(
        "eqlog_Test_test.txt",
        &[a_fight(100, "a rat"), a_fight(200, "a bat")],
    )
    .unwrap();
    let before = fights(&s);
    // Fault injection: every insert into encounters now fails.
    s.conn
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON encounters
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();
    assert!(s
        .replace_encounters(
            "eqlog_Test_test.txt",
            &[a_fight(100, "a goblin"), a_fight(200, "a bat")]
        )
        .is_err());
    assert_eq!(fights(&s), before, "the failed replacement deleted fights");
}

/// A replacement that succeeds changes only its own span, for its own
/// character: another character's fight at the same moment stays.
#[test]
fn a_replacement_touches_only_its_own_span_and_character() {
    let mut s = Store::in_memory().unwrap();
    let me = s.character.clone();
    s.character = "Someone".into();
    s.put_encounters("eqlog_Test_test.txt", &[a_fight(150, "their fight")])
        .unwrap();
    s.character = me.clone();
    s.put_encounters(
        "eqlog_Test_test.txt",
        &[
            a_fight(50, "before"),
            a_fight(150, "stale"),
            a_fight(400, "after"),
        ],
    )
    .unwrap();
    s.replace_encounters(
        "eqlog_Test_test.txt",
        &[a_fight(100, "a goblin"), a_fight(300, "a bat")],
    )
    .unwrap();
    let mut want = vec![
        (me.clone(), 50, "before".to_string()),
        (me.clone(), 100, "a goblin".to_string()),
        (me.clone(), 300, "a bat".to_string()),
        (me.clone(), 400, "after".to_string()),
        ("Someone".to_string(), 150, "their fight".to_string()),
    ];
    want.sort();
    assert_eq!(fights(&s), want);
}

/// Two logs of one character overlapping in time: each whole read
/// replaces only what its own log supplied, so in either order all three
/// fights stay. The 10:00 fight was lost when a read of the other log
/// deleted everything between its first and last fight.
#[test]
fn overlapping_logs_keep_each_others_fights() {
    let a = || vec![a_fight(1000, "a goblin")];
    let b = || vec![a_fight(900, "a rat"), a_fight(1100, "a bat")];
    let all = |s: &Store| -> Vec<i64> { fights(s).into_iter().map(|(_, at, _)| at).collect() };
    for a_first in [true, false] {
        let mut s = Store::in_memory().unwrap();
        for _ in 0..2 {
            if a_first {
                s.replace_encounters("eqlog_Test_a.txt", &a()).unwrap();
                s.replace_encounters("eqlog_Test_b.txt", &b()).unwrap();
            } else {
                s.replace_encounters("eqlog_Test_b.txt", &b()).unwrap();
                s.replace_encounters("eqlog_Test_a.txt", &a()).unwrap();
            }
            assert_eq!(all(&s), [900, 1000, 1100], "a first: {a_first}");
        }
        // A fight one log dropped stays while the other still has it.
        s.put_encounters("eqlog_Test_a.txt", &[a_fight(1100, "a bat")])
            .unwrap();
        // Log b read again, spanning 1100, without it.
        s.replace_encounters(
            "eqlog_Test_b.txt",
            &[a_fight(900, "a rat"), a_fight(1150, "a wasp")],
        )
        .unwrap();
        assert_eq!(all(&s), [900, 1000, 1100, 1150]);
        // Log a read again, spanning 1100, without it.
        s.replace_encounters(
            "eqlog_Test_a.txt",
            &[a_fight(1000, "a goblin"), a_fight(1200, "a bee")],
        )
        .unwrap();
        assert_eq!(
            all(&s),
            [900, 1000, 1150, 1200],
            "1100 is claimed by no log now"
        );
    }
}

/// Fights stored before their logs were recorded are kept by a replay,
/// except a twin of one it read: the same moment under another title.
#[test]
fn fights_of_unknown_source_are_kept_but_for_twins() {
    let mut s = Store::in_memory().unwrap();
    s.put_encounters(
        "",
        &[
            a_fight(100, "an old fight"),
            a_fight(200, "Unknown encounter"),
            a_fight(300, "a bat"),
        ],
    )
    .unwrap();
    s.replace_encounters(
        "eqlog_Test_test.txt",
        &[
            a_fight(50, "a rat"),
            a_fight(200, "a goblin"),
            a_fight(400, "a bee"),
        ],
    )
    .unwrap();
    let got: Vec<(i64, String)> = fights(&s).into_iter().map(|(_, at, t)| (at, t)).collect();
    assert_eq!(
        got,
        [
            (50, "a rat".to_string()),
            (100, "an old fight".to_string()),
            (200, "a goblin".to_string()),
            (300, "a bat".to_string()),
            (400, "a bee".to_string()),
        ]
    );
}

/// A database from before claims: every fight in it is given one of
/// unknown source, so the first replay does not take it for unclaimed.
#[test]
fn fights_stored_before_claims_are_claimed_on_open() {
    let dir = std::env::temp_dir().join(format!("norrlogd-claims-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("history.db");
    {
        let mut s = Store::open_as(&db, "Tharn", "halas").unwrap();
        s.put_encounters("eqlog_Tharn_halas.txt", &[a_fight(150, "their fight")])
            .unwrap();
        s.conn
            .execute_batch("DROP TABLE encounter_sources")
            .unwrap();
    }
    let mut s = Store::open_as(&db, "Tharn", "halas").unwrap();
    s.replace_encounters(
        "eqlog_Tharn_other.txt",
        &[a_fight(100, "a goblin"), a_fight(300, "a bat")],
    )
    .unwrap();
    assert_eq!(fights(&s).len(), 3, "the old fight is kept");
    let _ = std::fs::remove_dir_all(dir);
}

/// The fight as `damage` of it was read: a full log and a shortened copy
/// of it disagree on how much there was.
fn read_with(start: i64, title: &str, damage: u64) -> StoredEncounter {
    StoredEncounter {
        total_damage: damage,
        your_damage: damage,
        ..a_fight(start, title)
    }
}

fn damage_at(s: &Store, start: i64) -> Option<i64> {
    s.conn
        .query_row(
            "SELECT total_damage FROM encounters WHERE start = ?1",
            [start],
            |r| r.get(0),
        )
        .ok()
}

/// Two logs holding one fight: the encounter kept the last one read, so
/// reading a shortened copy after the full log cut the fight's damage to
/// the copy's, and the order of two reads decided what was stored.
#[test]
fn a_fight_two_logs_hold_is_the_fuller_reading_in_either_order() {
    let full = || vec![read_with(100, "a goblin", 80), a_fight(200, "a bat")];
    let short = || vec![read_with(100, "a goblin", 30)];
    for full_first in [true, false] {
        for whole in [true, false] {
            let mut s = Store::in_memory().unwrap();
            let read = |s: &mut Store, src: &str, e: &[StoredEncounter]| {
                if whole {
                    s.replace_encounters(src, e).unwrap();
                } else {
                    s.put_encounters(src, e).unwrap();
                }
            };
            if full_first {
                read(&mut s, "eqlog_Test_full.txt", &full());
                read(&mut s, "eqlog_Test_short.txt", &short());
            } else {
                read(&mut s, "eqlog_Test_short.txt", &short());
                read(&mut s, "eqlog_Test_full.txt", &full());
            }
            assert_eq!(
                damage_at(&s, 100),
                Some(80),
                "full first: {full_first}, whole: {whole}"
            );
        }
    }
}

/// When the log with the fuller reading lets the fight go, the other
/// log's reading is what is left, and once neither has it, it goes.
#[test]
fn a_fight_falls_back_to_the_reading_still_claimed() {
    let mut s = Store::in_memory().unwrap();
    s.replace_encounters(
        "eqlog_Test_full.txt",
        &[read_with(100, "a goblin", 80), a_fight(200, "a bat")],
    )
    .unwrap();
    s.replace_encounters(
        "eqlog_Test_short.txt",
        &[a_fight(50, "a rat"), read_with(100, "a goblin", 30)],
    )
    .unwrap();
    assert_eq!(damage_at(&s, 100), Some(80));
    // The full log read again, spanning 100, without it.
    s.replace_encounters(
        "eqlog_Test_full.txt",
        &[a_fight(90, "a wasp"), a_fight(200, "a bat")],
    )
    .unwrap();
    assert_eq!(damage_at(&s, 100), Some(30), "the short log still has it");
    s.replace_encounters(
        "eqlog_Test_short.txt",
        &[a_fight(50, "a rat"), a_fight(150, "a bee")],
    )
    .unwrap();
    assert_eq!(damage_at(&s, 100), None, "no log has it now");
}

/// Claims made before each kept its own reading take the stored fight
/// as theirs, so a shorter reading after the upgrade does not replace it.
#[test]
fn claims_from_before_readings_take_the_stored_fight() {
    let dir = std::env::temp_dir().join(format!("norrlogd-readings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("history.db");
    {
        let s = Store::open_as(&db, "Tharn", "halas").unwrap();
        s.conn
            .execute_batch(
                "DROP TABLE encounter_sources;
                 CREATE TABLE encounter_sources (
                     character TEXT NOT NULL, server TEXT NOT NULL,
                     start INTEGER NOT NULL, title TEXT NOT NULL,
                     source TEXT NOT NULL,
                     PRIMARY KEY (character, server, start, title, source)
                 );
                 INSERT INTO encounters (character, server, start, end, title, total_damage)
                     VALUES ('Tharn', 'halas', 100, 110, 'a goblin', 80);
                 INSERT INTO encounter_sources
                     VALUES ('Tharn', 'halas', 100, 'a goblin', 'eqlog_Tharn_full.txt');",
            )
            .unwrap();
    }
    let mut s = Store::open_as(&db, "Tharn", "halas").unwrap();
    s.replace_encounters("eqlog_Tharn_short.txt", &[read_with(100, "a goblin", 30)])
        .unwrap();
    assert_eq!(damage_at(&s, 100), Some(80));
    drop(s);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn encounters_can_be_looked_up_by_boss_name() {
    let mut s = Store::in_memory().unwrap();
    s.put_encounters(
        "eqlog_Test_test.txt",
        &[
            StoredEncounter {
                start: 100,
                end: 200,
                title: "Lord Nagafen".into(),
                zone: "Nagafen's Lair".into(),
                duration: 100,
                your_damage: 9000,
                your_dps: 90.0,
                total_damage: 12000,
                kills: 1,
                deaths: 0,
                build: "WAR/DRU/BRD".into(),
                difficulty: 0,
            },
            StoredEncounter {
                start: 300,
                end: 380,
                title: "a fire giant".into(),
                zone: "Nagafen's Lair".into(),
                duration: 80,
                your_damage: 1000,
                your_dps: 12.5,
                total_damage: 1000,
                kills: 1,
                deaths: 0,
                build: "WAR/DRU/BRD".into(),
                difficulty: 0,
            },
        ],
    )
    .unwrap();
    let found = s.encounters_named("Nagafen").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].your_dps, 90.0);
}

/// The guide unit: one row per boss, difficulty and build.
#[test]
fn raid_stats_group_by_boss_difficulty_and_build() {
    let mut s = Store::in_memory().unwrap();
    let mut a = kill(1000, "Lord Nagafen", "WAR/DRU/BRD");
    a.duration = 300;
    a.your_dps = 100.0;
    let mut b = kill(2000, "Lord Nagafen", "WAR/DRU/BRD");
    b.duration = 200;
    b.your_dps = 150.0;
    let mut c = kill(3000, "Lord Nagafen", "WAR/DRU/ROG");
    c.duration = 600;
    c.your_dps = 50.0;
    s.put_kills(&[a, b, c]).unwrap();

    let stats = s.raid_stats().unwrap();
    assert_eq!(stats.len(), 2, "one row per build");
    let brd = stats.iter().find(|r| r.build == "WAR/DRU/BRD").unwrap();
    assert_eq!(brd.kills, 2);
    assert_eq!(brd.avg_seconds, 250.0);
    assert_eq!(brd.best_seconds, 200);
    assert_eq!(brd.avg_dps, 125.0);
    assert_eq!(brd.best_dps, 150.0);
}

/// A kill whose fight could not be bounded must not drag averages to zero.
#[test]
fn kills_without_a_matched_fight_are_excluded_from_averages() {
    let mut s = Store::in_memory().unwrap();
    let mut good = kill(1000, "Lady Vox", "WAR/DRU/BRD");
    good.duration = 200;
    good.your_dps = 100.0;
    let mut orphan = kill(2000, "Lady Vox", "WAR/DRU/BRD");
    orphan.duration = 0;
    orphan.your_dps = 0.0;
    s.put_kills(&[good, orphan]).unwrap();

    let r = &s.raid_stats().unwrap()[0];
    assert_eq!(r.kills, 2, "both kills counted");
    assert_eq!(r.avg_seconds, 200.0, "unbounded fight excluded from timing");
    assert_eq!(r.avg_dps, 100.0);
}

#[test]
fn levels_are_keyed_by_level_and_start() {
    let mut s = Store::in_memory().unwrap();
    let l = StoredLevel {
        level: 42,
        started: 1000,
        ended: 2000,
        seconds: 1000,
        kills: 50,
        percent: 100.0,
        build: "WAR/DRU/BRD".into(),
        zones: "[]".into(),
    };
    s.put_levels(std::slice::from_ref(&l)).unwrap();
    s.put_levels(&[l]).unwrap();
    assert_eq!(s.levels().unwrap().len(), 1);
}

fn turn_in(quest: &str, at: i64, occurrence: u32) -> norrlog_core::skyquest::SkyTurnIn {
    norrlog_core::skyquest::SkyTurnIn {
        quest: quest.into(),
        at,
        occurrence,
    }
}

/// Two turn-ins of one quest in the same second are two, and storing the
/// same records again adds nothing.
#[test]
fn sky_turn_ins_in_one_second_are_stored_apart() {
    let mut s = Store::in_memory().unwrap();
    let rows = [turn_in("Nature", 100, 0), turn_in("Nature", 100, 1)];
    s.put_sky_turnins(&rows).unwrap();
    s.put_sky_turnins(&rows).unwrap();
    assert_eq!(
        s.sky_turnin_counts().unwrap(),
        [("Nature".to_string(), 2, 100)]
    );
}

/// A database from before turn-ins were numbered keeps its rows, as
/// occurrence 0, and takes a second turn-in in an already stored second.
#[test]
fn stored_sky_turn_ins_gain_an_occurrence() {
    let dir = std::env::temp_dir().join("norrlog-sky-occurrence-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("history.db");
    drop(Store::open_as(&path, "Tharn", "freeport").unwrap());
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TABLE sky_turnins;
             CREATE TABLE sky_turnins (
                 character TEXT NOT NULL, server TEXT NOT NULL,
                 quest TEXT NOT NULL, at INTEGER NOT NULL,
                 PRIMARY KEY (character, server, quest, at)
             );
             INSERT INTO sky_turnins VALUES ('Tharn', 'freeport', 'Nature', 100);",
        )
        .unwrap();
    }
    let mut s = Store::open_as(&path, "Tharn", "freeport").unwrap();
    assert_eq!(
        s.sky_turnin_counts().unwrap(),
        [("Nature".to_string(), 1, 100)]
    );
    s.put_sky_turnins(&[turn_in("Nature", 100, 0), turn_in("Nature", 100, 1)])
        .unwrap();
    assert_eq!(
        s.sky_turnin_counts().unwrap(),
        [("Nature".to_string(), 2, 100)]
    );
}

/// A bundle carries what was made, from the fullest report of its game:
/// one report, never a sum, and never another game's.
#[test]
fn a_bundle_takes_the_fullest_tradeskill_report_of_its_game() {
    use norrlog_core::tradeskill::{CraftRecord, TradeskillTracker};
    let report = |item: &str, made: u32| {
        let mut r = TradeskillTracker::new().report();
        r.crafts = vec![CraftRecord {
            item: item.into(),
            skill: Some("Baking".into()),
            successes: made,
            failures: 1,
            last_attempt: 0,
            skill_ups: 0,
        }];
        r.total_successes = made;
        r.total_failures = 1;
        r
    };
    let mut st = Store::in_memory().unwrap();
    // A played server: "test" is left out of bundles.
    st.server = "freeport".into();
    st.put_tradeskills("everquest-legends", "log-a", &report("Bread", 3))
        .unwrap();
    st.put_tradeskills("everquest-legends", "log-b", &report("Pie", 9))
        .unwrap();
    st.put_tradeskills("everquest", "log-c", &report("Cake", 50))
        .unwrap();
    let b = crate::bundle::build(&st, None, "tester", 0).unwrap();
    let made: Vec<_> = b
        .observed_recipes
        .iter()
        .map(|r| (r.product.as_str(), r.basis.as_str(), r.combines))
        .collect();
    assert_eq!(made, [("Pie", "combines", 10)]);

    // A whole read that made nothing takes the log's report away.
    st.put_tradeskills("everquest-legends", "log-b", &report("Pie", 0))
        .unwrap();
    let mut none = TradeskillTracker::new().report();
    none.prices.clear();
    st.put_tradeskills("everquest-legends", "log-b", &none)
        .unwrap();
    let b = crate::bundle::build(&st, None, "tester", 0).unwrap();
    assert_eq!(b.observed_recipes[0].product, "Bread");
}

/// A Legends bundle lists the Legends logs that gave it something, not live
/// EverQuest's beside them, and names each by eqldb's id for it.
#[test]
fn a_bundle_lists_only_its_games_logs() {
    let st = Store::in_memory().unwrap();
    let quiet = "/g/EverQuest Legends/Logs/eqlog_Quiet_freeport.txt";
    for path in [
        "/g/EverQuest Legends/Logs/eqlog_Tharn_freeport.txt",
        "/g/EverQuest/Logs/eqlog_Tharn_drinal.txt",
        "/elsewhere/eqlog_Orrin_freeport.txt",
        quiet,
    ] {
        st.conn
            .execute(
                "INSERT INTO sources (path, last_seen, bytes) VALUES (?1, 1, 1)",
                params![path],
            )
            .unwrap();
        // Every log but the quiet one gave a row.
        if path != quiet {
            st.conn
                .execute(
                    "INSERT INTO npc_kills (game, character, server, source, npc, kills)
                     VALUES ('everquest-legends', 'X', 'freeport', ?1, 'a rat', 1)",
                    params![path],
                )
                .unwrap();
        }
    }
    let b = crate::bundle::build(&st, None, "tester", 0).unwrap();
    let mut ids: Vec<_> = b.logs.iter().map(|l| l.id.clone()).collect();
    ids.sort();
    // Not readable here, so each is named by its path's hash.
    let mut want = vec![
        crate::bundle::log_id("/elsewhere/eqlog_Orrin_freeport.txt"),
        crate::bundle::log_id("/g/EverQuest Legends/Logs/eqlog_Tharn_freeport.txt"),
    ];
    want.sort();
    assert_eq!(ids, want);
    assert!(ids.iter().all(|id| id.len() == 16));
}

/// A log's id is eqldb's: the SHA-256 of its first 64 KiB, unpacked when
/// gzipped, cut to 16 hex digits.
#[test]
fn a_log_is_named_by_its_first_64_kib() {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("norrlogd-log-id-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let text: Vec<u8> = (0..100_000u32).map(|i| b'a' + (i % 26) as u8).collect();
    let plain = dir.join("eqlog_Tharn_freeport.txt");
    std::fs::write(&plain, &text).unwrap();
    let gz = dir.join("eqlog_Tharn_freeport.txt.gz");
    let mut enc = flate2::write::GzEncoder::new(
        std::fs::File::create(&gz).unwrap(),
        flate2::Compression::default(),
    );
    enc.write_all(&text).unwrap();
    enc.finish().unwrap();
    let want: String = Sha256::digest(&text[..65536])
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(crate::bundle::log_id(plain.to_str().unwrap()), want);
    assert_eq!(crate::bundle::log_id(gz.to_str().unwrap()), want);
    let _ = std::fs::remove_dir_all(&dir);
}
