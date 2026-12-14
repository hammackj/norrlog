use super::*;

const BIND: &str = "an area where Bind Affinity is allowed";

fn zones(s: &Store, table: &str) -> Vec<(String, i64)> {
    let mut st = s
        .conn
        .prepare(&format!(
            "SELECT zone, COUNT(*) FROM {table} GROUP BY zone ORDER BY zone"
        ))
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn repair(s: &mut Store) {
    s.repair_rule_notice_zones().unwrap();
}

/// The SQL and the Rust say the same thing about every shape.
#[test]
fn the_sql_test_agrees_with_is_rule_notice() {
    let s = Store::in_memory().unwrap();
    for z in [
        BIND,
        "an area where levitation effects do not function",
        "a zone where x",
        "an zone y",
        "a area z",
        "West Commonlands",
        "Arena",
        "an",
        "an area",
        "An area where capitals differ",
        "a safe area",
        "the Drunken Monkey stance adequately",
        "the Drunken Monkey stance",
        "the Drunken Monkey stance quite badly",
        "the Hall of Truth",
        "the stance x",
        "",
    ] {
        let sql: bool = s
            .conn
            .query_row(&format!("SELECT {}", notice_sql("?1")), params![z], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(sql, norrlog_core::zone::is_rule_notice(z), "{z:?}");
    }
}

/// A fight overlapped by one in a real zone is that fight twice; one
/// nothing overlaps keeps its numbers and loses the place.
#[test]
fn fights_under_a_notice_are_dropped_or_unplaced() {
    let mut s = Store::in_memory().unwrap();
    let fight = |start: i64, end: i64, title: &str, zone: &str| {
        s.conn
            .execute(
                "INSERT INTO encounters (character, server, start, end, title, zone)
                 VALUES ('Test','test',?1,?2,?3,?4)",
                params![start, end, title, zone],
            )
            .unwrap();
    };
    fight(100, 200, "Bzzzt (+2 more)", BIND);
    fight(100, 150, "Bzzzt", "The Plane of Sky");
    fight(500, 508, "Unknown encounter", BIND);
    repair(&mut s);
    let mut st = s
        .conn
        .prepare("SELECT title, zone FROM encounters ORDER BY start")
        .unwrap();
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            ("Bzzzt".into(), "The Plane of Sky".into()),
            ("Unknown encounter".into(), String::new()),
        ]
    );
}

/// Opening a repaired history again changes nothing.
#[test]
fn the_repair_is_idempotent() {
    let mut s = Store::in_memory().unwrap();
    for (start, end, title, zone) in [
        (100, 200, "Bzzzt (+2 more)", BIND),
        (100, 150, "Bzzzt", "The Plane of Sky"),
        (500, 508, "Unknown encounter", BIND),
    ] {
        s.conn
            .execute(
                "INSERT INTO encounters (character, server, start, end, title, zone)
                 VALUES ('Test','test',?1,?2,?3,?4)",
                params![start, end, title, zone],
            )
            .unwrap();
    }
    repair(&mut s);
    let once = zones(&s, "encounters");
    repair(&mut s);
    assert_eq!(zones(&s, "encounters"), once);
}

fn fight_in(start: i64, end: i64, title: &str, zone: &str) -> StoredEncounter {
    StoredEncounter {
        start,
        end,
        title: title.into(),
        zone: zone.into(),
        duration: end - start,
        your_damage: 10,
        your_dps: 1.0,
        total_damage: 10,
        kills: 0,
        deaths: 0,
        build: String::new(),
        difficulty: 0,
    }
}

fn titles_and_zones(s: &Store) -> Vec<(String, String)> {
    let mut st = s
        .conn
        .prepare("SELECT title, zone FROM encounters ORDER BY start, title")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

/// The repair changed the fights and left each log's claim on them as it
/// was, under the notice. Settling a later read over the same span from
/// another log then put the deleted duplicate back, and the notice back
/// on the fight that had lost it, until the next open repaired them again.
#[test]
fn a_later_read_does_not_undo_the_repair() {
    let dir = std::env::temp_dir().join(format!("norrlogd-notice-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("history.db");
    {
        let mut s = Store::open_as(&db, "Test", "test").unwrap();
        s.put_encounters(
            "eqlog_Test_old.txt",
            &[
                fight_in(100, 200, "Bzzzt (+2 more)", BIND),
                fight_in(100, 150, "Bzzzt", "The Plane of Sky"),
                fight_in(500, 508, "Unknown encounter", BIND),
            ],
        )
        .unwrap();
    }
    let repaired = vec![
        ("Bzzzt".to_string(), "The Plane of Sky".to_string()),
        ("Unknown encounter".to_string(), String::new()),
    ];
    let mut s = Store::open_as(&db, "Test", "test").unwrap();
    assert_eq!(titles_and_zones(&s), repaired);
    s.put_encounters(
        "eqlog_Test_new.txt",
        &[
            fight_in(50, 60, "a wasp", "The Plane of Sky"),
            fight_in(600, 610, "a bat", "The Plane of Sky"),
        ],
    )
    .unwrap();
    let with_new = vec![
        ("a wasp".to_string(), "The Plane of Sky".to_string()),
        repaired[0].clone(),
        repaired[1].clone(),
        ("a bat".to_string(), "The Plane of Sky".to_string()),
    ];
    assert_eq!(titles_and_zones(&s), with_new, "after the later read");
    assert!(!s.repairs_pending().unwrap(), "nothing left to repair");
    drop(s);
    let s = Store::open_as(&db, "Test", "test").unwrap();
    assert_eq!(titles_and_zones(&s), with_new, "after reopening");
    drop(s);
    let copies = std::fs::read_dir(&dir)
        .unwrap()
        .filter(|f| {
            f.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("before-repair")
        })
        .count();
    assert_eq!(copies, 1, "one copy, from the one repair");
    let _ = std::fs::remove_dir_all(dir);
}
