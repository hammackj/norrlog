use super::*;

#[test]
fn history_survives_reopening_the_database() {
    let dir = std::env::temp_dir().join(format!("norrlog-store-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("history.db");
    {
        let mut s = Store::open_as(&path, "Tharn", "freeport").unwrap();
        s.put_encounters("eqlog_Tharn_freeport.txt", &[a_fight(1000, "Cazic-Thule")])
            .unwrap();
    }
    let s = Store::open_as(&path, "Tharn", "freeport").unwrap();
    assert_eq!(s.encounters_named("Cazic").unwrap()[0].title, "Cazic-Thule");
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

#[test]
fn characters_do_not_see_each_others_history() {
    let dir = std::env::temp_dir().join(format!("norrlog-identity-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("history.db");

    let mut a = Store::open_as(&path, "Tharn", "freeport").unwrap();
    a.put_encounters("eqlog_Tharn_freeport.txt", &[a_fight(100, "Innoruuk")])
        .unwrap();
    drop(a);

    let mut b = Store::open_as(&path, "Alt", "freeport").unwrap();
    assert_eq!(b.count().unwrap(), 0, "an alt starts empty");
    b.put_encounters("eqlog_Alt_freeport.txt", &[a_fight(200, "Cazic Thule")])
        .unwrap();
    // Same character name on a different server is a different character.
    let c = Store::open_as(&path, "Tharn", "other").unwrap();
    assert_eq!(c.count().unwrap(), 0);
    drop(b);
    drop(c);

    let a = Store::open_as(&path, "Tharn", "freeport").unwrap();
    let found = a.encounters_named("Innoruuk").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(a.count().unwrap(), 1);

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

/// An upgrade cut off partway through adding the identity columns left
/// some of them on `sources`. Opening again used to add all three over,
/// fail on the first already there, and run without history every time.
#[test]
fn an_interrupted_identity_upgrade_finishes_on_the_next_open() {
    for added in ["ident_dev INTEGER", "ident_dev INTEGER, ident_ino INTEGER"] {
        let dir = std::env::temp_dir().join(format!(
            "norrlogd-ident-{}-{}",
            std::process::id(),
            added.len()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("history.db");
        {
            let s = Store::open_as(&db, "Test", "test").unwrap();
            s.conn
                .execute_batch(&format!(
                    "DROP TABLE sources;
                     CREATE TABLE sources (
                         path TEXT PRIMARY KEY, last_seen INTEGER NOT NULL,
                         bytes INTEGER NOT NULL DEFAULT 0, {added}
                     );"
                ))
                .unwrap();
        }
        let mark = crate::tail::Mark {
            bytes: 10,
            ident: Some((1, 2)),
            print: Some(3),
        };
        for _ in 0..2 {
            let mut s =
                Store::open_as(&db, "Test", "test").unwrap_or_else(|e| panic!("{added}: {e}"));
            s.note_mark("eqlog_Test_test.txt", &mark, 1).unwrap();
            let marks = s.source_marks().unwrap();
            assert_eq!(marks["eqlog_Test_test.txt"].print, Some(3), "{added}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Stored fights list newest first, one row per fight however many logs
/// hold it, with those logs named and nobody else's fights included.
#[test]
fn stored_fights_list_once_each_with_their_logs() {
    let mut s = Store::in_memory().unwrap();
    let me = s.character.clone();
    s.character = "Someone".into();
    s.put_encounters("eqlog_Someone_test.txt", &[a_fight(150, "their fight")])
        .unwrap();
    s.character = me;
    s.put_encounters(
        "old.txt",
        &[a_fight(100, "a goblin"), a_fight(200, "a bat")],
    )
    .unwrap();
    s.put_encounters("new.txt", &[a_fight(200, "a bat"), a_fight(300, "a rat")])
        .unwrap();

    let got: Vec<_> = s
        .stored_encounters()
        .unwrap()
        .into_iter()
        .map(|(e, src)| (e.start, e.title, src))
        .collect();
    assert_eq!(
        got,
        [
            (300, "a rat".to_string(), vec!["new.txt".to_string()]),
            (
                200,
                "a bat".to_string(),
                vec!["new.txt".to_string(), "old.txt".to_string()]
            ),
            (100, "a goblin".to_string(), vec!["old.txt".to_string()]),
        ]
    );
}

/// What an alias's log stored before the name was made an alias moves to
/// the character: its turn-ins, fights, levels and extras. A row the
/// character already has stays once, and a later class level wins.
#[test]
fn an_alias_history_is_filed_under_its_character() {
    use norrlog_core::skyquest::SkyTurnIn;
    let dir = std::env::temp_dir().join(format!("norrlog-store-fold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("history.db");
    let turn_in = |at| SkyTurnIn {
        quest: "Cleric Test of Courage".into(),
        at,
        occurrence: 0,
    };
    {
        let mut s = Store::open_as(&path, "Brisa", "freeport").unwrap();
        s.put_encounters("eqlog_Brisa_freeport.txt", &[a_fight(1000, "Cazic-Thule")])
            .unwrap();
        s.put_sky_turnins(&[turn_in(500), turn_in(600)]).unwrap();
        s.put_class_level("CLR", 52, 900).unwrap();
        s.put_log_extras("eqlog_Brisa_freeport.txt", "1", "{}")
            .unwrap();
    }
    {
        let mut s = Store::open_as(&path, "Tharn", "freeport").unwrap();
        s.put_sky_turnins(&[turn_in(600)]).unwrap();
        s.put_class_level("CLR", 50, 100).unwrap();
    }
    let mut s = Store::open_as(&path, "Tharn", "freeport").unwrap();
    assert!(
        s.fold_aliases(&["Tharn".into(), "brisa".into()], Some(&path))
            .unwrap()
            > 0
    );
    assert_eq!(s.sky_turnin_counts().unwrap()[0].1, 2);
    assert_eq!(s.count().unwrap(), 1);
    assert_eq!(
        s.class_levels().unwrap(),
        vec![("CLR".to_string(), 52, 900)]
    );
    assert_eq!(s.log_extras_except("").unwrap().len(), 1);
    assert_eq!(
        s.fold_aliases(&["Tharn".into(), "Brisa".into()], Some(&path))
            .unwrap(),
        0
    );
    let brisa = Store::open_as(&path, "Brisa", "freeport").unwrap();
    assert_eq!(brisa.count().unwrap(), 0);
    let backups = std::fs::read_dir(&dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("before-alias-fold")
        })
        .count();
    assert_eq!(backups, 1);
    let _ = std::fs::remove_dir_all(&dir);
}
