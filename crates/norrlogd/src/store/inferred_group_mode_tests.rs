use super::*;

fn profile(s: &Store, source: &str, mode: &str, npc: &str, kills: i64, seen: (i64, i64)) {
    s.conn
        .execute(
            "INSERT INTO npc_profiles (game, character, server, source, zone, mode,
                difficulty, npc, kills, deaths_to_it, max_hit, first_seen, last_seen)
             VALUES ('legends', 'Test', 'test', ?1, 'Nagafen''s Lair', ?2, 2, ?3, ?4, 0,
                40, ?5, ?6)",
            params![source, mode, npc, kills, seen.0, seen.1],
        )
        .unwrap();
}

fn sample(s: &Store, source: &str, mode: &str, at: i64) {
    s.conn
        .execute(
            "INSERT INTO npc_health_samples (game, character, server, source, zone, mode,
                difficulty, npc, at, hp)
             VALUES ('legends', 'Test', 'test', ?1, 'Nagafen''s Lair', ?2, 2,
                'a lava drake', ?3, 900)",
            params![source, mode, at],
        )
        .unwrap();
}

fn rows(s: &Store, sql: &str) -> Vec<(String, String, i64)> {
    let mut st = s.conn.prepare(sql).unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

/// An unmarked log's group rows become instance rows, a twin counted
/// once at the larger count; a marked log and a missing one keep theirs.
#[test]
fn inferred_group_rows_are_refiled_as_instance() {
    let dir = std::env::temp_dir().join(format!("norrlog-groupmode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let unmarked = dir.join("eqlog_A_test.txt");
    let marked = dir.join("eqlog_B_test.txt");
    let gone = dir.join("eqlog_C_test.txt");
    std::fs::write(
        &unmarked,
        "[Sat Aug 16 10:00:00 2025] You have entered Nagafen's Lair 2.\n\
         [Sat Aug 16 10:00:05 2025] Grimble tells the group, 'Group up - Group 2 is here'\n",
    )
    .unwrap();
    std::fs::write(
        &marked,
        "[Sat Aug 16 10:00:00 2025] You have entered Nagafen's Lair - Group 2.\n",
    )
    .unwrap();
    let (a, b, c) = (
        unmarked.to_string_lossy().to_string(),
        marked.to_string_lossy().to_string(),
        gone.to_string_lossy().to_string(),
    );
    let db = dir.join("history.db");
    {
        let s = Store::open_as(&db, "Test", "test").unwrap();
        // Read twice: the first read counted one kill more.
        profile(&s, &a, "group", "a wan ghoul knight", 113, (100, 200));
        profile(&s, &a, "instance", "a wan ghoul knight", 112, (100, 200));
        // Read once, under the inference only.
        profile(&s, &a, "group", "a lava drake", 5, (150, 160));
        sample(&s, &a, "group", 150);
        sample(&s, &a, "instance", 150);
        sample(&s, &a, "group", 155);
        profile(&s, &b, "group", "a lava drake", 3, (100, 110));
        profile(&s, &c, "group", "a lava drake", 2, (100, 110));
    }
    let s = Store::open_as(&db, "Test", "test").unwrap();
    let kills = rows(
        &s,
        "SELECT npc, mode, kills FROM npc_profiles WHERE source = ?1 ORDER BY npc"
            .replace("?1", &format!("'{a}'"))
            .as_str(),
    );
    assert_eq!(
        kills,
        vec![
            ("a lava drake".into(), "instance".into(), 5),
            ("a wan ghoul knight".into(), "instance".into(), 113),
        ]
    );
    let samples = rows(
        &s,
        &format!("SELECT npc, mode, at FROM npc_health_samples WHERE source = '{a}' ORDER BY at"),
    );
    assert_eq!(
        samples,
        vec![
            ("a lava drake".into(), "instance".into(), 150),
            ("a lava drake".into(), "instance".into(), 155),
        ]
    );
    for (src, why) in [(&b, "it says - Group"), (&c, "it is not on disk")] {
        let left = rows(
            &s,
            &format!("SELECT npc, mode, kills FROM npc_profiles WHERE source = '{src}'"),
        );
        assert_eq!(left[0].1, "group", "kept because {why}");
    }
    let copies = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".before-repair-"))
        .count();
    assert_eq!(copies, 1, "backed up before the repair");
    drop(s);
    // Once is enough: the next open neither scans nor copies again.
    let _s = Store::open_as(&db, "Test", "test").unwrap();
    let copies = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".before-repair-"))
        .count();
    assert_eq!(copies, 1);
    let _ = std::fs::remove_dir_all(&dir);
}
