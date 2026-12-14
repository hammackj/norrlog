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
