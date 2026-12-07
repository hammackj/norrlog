use super::*;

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

const FORAGING: &str = "\
[Tue Jul 28 15:03:10 2026] You have entered Everfrost Peaks.
[Tue Jul 28 15:03:12 2026] You have scrounged up Pod of Water.
[Tue Jul 28 15:03:20 2026] You have scrounged up Pod of Water.
[Tue Jul 28 15:03:28 2026] You fail to locate any food nearby.
[Tue Jul 28 16:00:00 2026] You have entered Nagafen's Lair.
[Tue Jul 28 16:00:10 2026] You fail to locate any food nearby.
[Tue Jul 28 16:00:20 2026] You fail to locate any food nearby.
";

#[test]
fn coin_is_kept_per_log_and_a_second_flush_does_not_double_it() {
    let coin = "\
[Tue Jul 28 15:03:10 2026] You have entered Everfrost Peaks.
[Tue Jul 28 15:03:12 2026] You receive 3 platinum from the corpse.
[Tue Jul 28 15:04:12 2026] You receive 1 platinum, 5 gold as your split.
[Tue Jul 28 15:05:00 2026] You purchased 20 Water Flask from Lheron Drast for 4 platinum.
";
    let mut st = Store::in_memory().unwrap();
    let rec = record_over(coin);
    st.put_record(Game::EverQuestLegends, "log-a", &rec)
        .unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &rec)
        .unwrap();
    st.put_record(Game::EverQuestLegends, "log-b", &rec)
        .unwrap();
    let rows = st.coin_rows(Game::EverQuestLegends, "log-b").unwrap();
    let corpse: u64 = rows
        .iter()
        .filter(|r| r.kind == "corpse")
        .map(|r| r.copper)
        .sum();
    let spent: u64 = rows
        .iter()
        .filter(|r| r.kind == "spent")
        .map(|r| r.copper)
        .sum();
    assert_eq!(corpse, 4_500, "log-a once, log-b left out");
    assert_eq!(spent, 4_000);
    assert!(rows.iter().all(|r| r.zone == "Everfrost Peaks"));
    assert!(
        st.coin_rows(Game::EverQuest, "").unwrap().is_empty(),
        "the other game's"
    );
}

#[test]
fn the_forage_record_survives_a_round_trip() {
    let mut st = Store::in_memory().unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &record_over(FORAGING))
        .unwrap();
    let r = st.record_reports(Game::EverQuestLegends).unwrap();

    let ef = r
        .forage
        .zones
        .iter()
        .find(|z| z.zone == "Everfrost Peaks")
        .unwrap();
    assert_eq!((ef.hits, ef.empty, ef.attempts), (2, 1, 3));
    assert_eq!(ef.items.len(), 1);
    assert_eq!(ef.items[0].item, "Pod of Water");
    assert_eq!(ef.items[0].times, 2);
}

/// A zone somebody foraged in and got nothing from is a fact about the
/// zone, so it has to come back as a row rather than as an absence.
#[test]
fn a_zone_that_yielded_nothing_still_comes_back() {
    let mut st = Store::in_memory().unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &record_over(FORAGING))
        .unwrap();
    let r = st.record_reports(Game::EverQuestLegends).unwrap();

    let nl = r
        .forage
        .zones
        .iter()
        .find(|z| z.zone == "Nagafen's Lair")
        .unwrap();
    assert_eq!((nl.hits, nl.empty, nl.attempts), (0, 2, 2));
    assert!(nl.items.is_empty());
}

/// Two logs of the same zone add up rather than replacing each other.
#[test]
fn two_logs_pool_into_one_zone() {
    let mut st = Store::in_memory().unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &record_over(FORAGING))
        .unwrap();
    st.put_record(Game::EverQuestLegends, "log-b", &record_over(FORAGING))
        .unwrap();
    let r = st.record_reports(Game::EverQuestLegends).unwrap();

    let ef = r
        .forage
        .zones
        .iter()
        .find(|z| z.zone == "Everfrost Peaks")
        .unwrap();
    assert_eq!((ef.hits, ef.empty, ef.attempts), (4, 2, 6));
    assert_eq!(ef.items.len(), 1, "the same item from two logs is one row");
    assert_eq!(ef.items[0].times, 4);
}

/// Re-reading one log replaces its own rows and nothing else's.
#[test]
fn a_second_pass_over_the_same_log_does_not_double_it() {
    let mut st = Store::in_memory().unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &record_over(FORAGING))
        .unwrap();
    st.put_record(Game::EverQuestLegends, "log-a", &record_over(FORAGING))
        .unwrap();
    let r = st.record_reports(Game::EverQuestLegends).unwrap();

    let ef = r
        .forage
        .zones
        .iter()
        .find(|z| z.zone == "Everfrost Peaks")
        .unwrap();
    assert_eq!((ef.hits, ef.empty, ef.attempts), (2, 1, 3));
}
