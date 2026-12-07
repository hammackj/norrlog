use super::*;

const BIND: &str = "an area where Bind Affinity is allowed";
const LOG: &str = "/logs/eqlog_Test_test.txt";

fn profile(s: &Store, source: &str, zone: &str, npc: &str, kills: i64, span: (i64, i64)) {
    s.conn
        .execute(
            "INSERT INTO npc_profiles (game, character, server, source, zone, mode,
                 difficulty, npc, kills, deaths_to_it, max_hit, first_seen, last_seen, kind)
             VALUES ('everquest-legends','Test','test',?1,?2,'open',0,?3,?4,0,0,?5,?6,'')",
            params![source, zone, npc, kills, span.0, span.1],
        )
        .unwrap();
}

fn sample(s: &Store, source: &str, zone: &str, npc: &str, at: i64) {
    s.conn
        .execute(
            "INSERT INTO npc_health_samples (game, character, server, source, zone, mode,
                 difficulty, npc, at, hp)
             VALUES ('everquest-legends','Test','test',?1,?2,'open',0,?3,?4,100)",
            params![source, zone, npc, at],
        )
        .unwrap();
}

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

/// A stretch read again since the fix is on file twice; the copy under
/// the notice goes, and the real one is left exactly as it was.
#[test]
fn a_stretch_read_again_loses_its_duplicate() {
    let mut s = Store::in_memory().unwrap();
    profile(&s, LOG, BIND, "black bear", 7, (100, 200));
    sample(&s, LOG, BIND, "black bear", 150);
    profile(&s, LOG, "West Commonlands", "black bear", 9, (50, 300));
    sample(&s, LOG, "West Commonlands", "black bear", 150);
    repair(&mut s);
    assert_eq!(
        zones(&s, "npc_profiles"),
        vec![("West Commonlands".into(), 1)]
    );
    assert_eq!(
        zones(&s, "npc_health_samples"),
        vec![("West Commonlands".into(), 1)]
    );
    let kills: i64 = s
        .conn
        .query_row("SELECT kills FROM npc_profiles", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kills, 9);
}

/// A stretch never read again is the only record of those kills. They
/// stay, under no zone, rather than under a place that does not exist.
#[test]
fn a_stretch_not_read_again_is_kept_under_no_zone() {
    let mut s = Store::in_memory().unwrap();
    profile(&s, LOG, BIND, "black bear", 7, (100, 200));
    sample(&s, LOG, BIND, "black bear", 150);
    // The same creature elsewhere in the log, at other times: not a
    // re-read, and not a reason to throw the seven kills away.
    profile(&s, LOG, "East Commonlands", "black bear", 2, (400, 500));
    repair(&mut s);
    assert_eq!(
        zones(&s, "npc_profiles"),
        vec![(String::new(), 1), ("East Commonlands".into(), 1)]
    );
    assert_eq!(zones(&s, "npc_health_samples"), vec![(String::new(), 1)]);
    let kills: i64 = s
        .conn
        .query_row("SELECT kills FROM npc_profiles WHERE zone = ''", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(kills, 7);
}

/// One log's re-read says nothing about another's.
#[test]
fn each_log_is_judged_on_its_own() {
    let mut s = Store::in_memory().unwrap();
    let other = "/logs/eqlog_Alt_test.txt";
    profile(&s, LOG, BIND, "black bear", 7, (100, 200));
    profile(&s, LOG, "West Commonlands", "black bear", 9, (50, 300));
    profile(&s, other, BIND, "black bear", 3, (100, 200));
    repair(&mut s);
    let mut st = s
        .conn
        .prepare("SELECT source, zone FROM npc_profiles ORDER BY source, zone")
        .unwrap();
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            (other.into(), String::new()),
            (LOG.into(), "West Commonlands".into()),
        ]
    );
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

/// A set of places loses the notice and keeps the rest.
#[test]
fn a_drop_forgets_the_notice_among_its_zones() {
    let mut s = Store::in_memory().unwrap();
    s.conn
        .execute(
            "INSERT INTO item_drops (game, character, server, source, item, npc, zones,
                 looted, quantity, first_seen, last_seen)
             VALUES ('everquest-legends','Test','test',?1,'Giant Snake Fang',
                     'darkweed snake',?2,1,1,1,1)",
            params![LOG, format!("East Commonlands|{BIND}")],
        )
        .unwrap();
    repair(&mut s);
    let z: String = s
        .conn
        .query_row("SELECT zones FROM item_drops", [], |r| r.get(0))
        .unwrap();
    assert_eq!(z, "East Commonlands");
}

/// Opening a repaired history again changes nothing.
#[test]
fn the_repair_is_idempotent() {
    let mut s = Store::in_memory().unwrap();
    profile(&s, LOG, BIND, "black bear", 7, (100, 200));
    profile(&s, LOG, "West Commonlands", "black bear", 9, (50, 300));
    profile(&s, "/logs/b.txt", BIND, "orc pawn", 1, (1, 2));
    repair(&mut s);
    let once = (zones(&s, "npc_profiles"), zones(&s, "encounters"));
    repair(&mut s);
    assert_eq!((zones(&s, "npc_profiles"), zones(&s, "encounters")), once);
}
