use super::*;

const LOG: &str = "/logs/eqlog_Test_test.txt";

fn put_drop(s: &Store, item: &str, looted: i64, span: (i64, i64)) {
    s.conn
        .execute(
            "INSERT INTO item_drops (game, character, server, source, item, npc, zones,
                 looted, quantity, first_seen, last_seen)
             VALUES ('everquest-legends','Test','test',?1,?2,'Bazzt Zzzt',
                     'The Plane of Sky',?3,?3,?4,?5)",
            params![LOG, item, looted, span.0, span.1],
        )
        .unwrap();
}

fn places(s: &Store, item: &str, looted: i64) {
    s.conn
        .execute(
            "INSERT INTO item_drop_places (game, character, server, source, item, npc,
                 zone, mode, difficulty, looted, quantity)
             VALUES ('everquest-legends','Test','test',?1,?2,'Bazzt Zzzt',
                     'The Plane of Sky','open',0,?3,?3)",
            params![LOG, item, looted],
        )
        .unwrap();
}

fn looted(s: &Store) -> u64 {
    s.all_drops()
        .unwrap()
        .iter()
        .filter(|d| d.item.starts_with("White Satin Gloves"))
        .map(|d| d.looted)
        .sum()
}

/// The case on file: one +1 loot from before the fold, and the same log
/// read again since, counting it among four. Four, not five.
#[test]
fn a_graded_row_read_again_is_not_counted_twice() {
    let mut s = Store::in_memory().unwrap();
    put_drop(&s, "White Satin Gloves +1", 1, (150, 150));
    put_drop(&s, "White Satin Gloves", 4, (100, 300));
    places(&s, "White Satin Gloves", 4);
    assert_eq!(looted(&s), 5, "the double count this repairs");
    s.drop_graded_duplicates().unwrap();
    assert_eq!(looted(&s), 4);
}

/// From before the fold, an ungraded row is the loots with no roll and
/// the graded row is the rest. No places, so both stay.
#[test]
fn rows_from_before_the_fold_are_both_kept() {
    let mut s = Store::in_memory().unwrap();
    put_drop(&s, "White Satin Gloves +1", 1, (150, 150));
    put_drop(&s, "White Satin Gloves", 4, (100, 300));
    s.drop_graded_duplicates().unwrap();
    assert_eq!(looted(&s), 5);
}

/// A later read that began after the graded loot did not count it.
#[test]
fn a_read_that_did_not_cover_it_keeps_it() {
    let mut s = Store::in_memory().unwrap();
    put_drop(&s, "White Satin Gloves +1", 1, (50, 50));
    put_drop(&s, "White Satin Gloves", 4, (100, 300));
    places(&s, "White Satin Gloves", 4);
    s.drop_graded_duplicates().unwrap();
    assert_eq!(looted(&s), 5);
}

/// The open that repairs leaves a copy from before; an open with nothing
/// to repair leaves none.
#[test]
fn a_repair_is_backed_up_once() {
    let dir = std::env::temp_dir().join(format!("norrlog-repair-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("history.db");
    let copies = || {
        std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".before-repair-"))
            .count()
    };
    {
        let s = Store::open_as(&db, "Test", "test").unwrap();
        assert_eq!(copies(), 0, "a new history has nothing to repair");
        put_drop(&s, "White Satin Gloves +1", 1, (150, 150));
        put_drop(&s, "White Satin Gloves", 4, (100, 300));
        places(&s, "White Satin Gloves", 4);
    }
    let s = Store::open_as(&db, "Test", "test").unwrap();
    assert_eq!(copies(), 1);
    assert_eq!(looted(&s), 4);
    drop(s);
    let s = Store::open_as(&db, "Test", "test").unwrap();
    assert_eq!(copies(), 1, "nothing left to repair, so no second copy");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}
