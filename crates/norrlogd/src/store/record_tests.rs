//! The record's round trip through the history: written per log, read back
//! merged across logs. Made-up characters, creatures and factions.

use super::*;

fn record_over(game: Game, text: &str) -> crate::record::Settled {
    let mut e = crate::engine::Engine::with_game(
        "Tharn".to_string(),
        norrlog_core::spell::SpellDb::empty(),
        game,
    );
    for line in text.lines() {
        e.push_line(line);
    }
    e.record()
}

const EQL: Game = Game::EverQuestLegends;

/// Faction from two kills (two amounts for one faction) and a hand-in.
const FACTION: &str = "\
[Thu Jul 30 11:00:00 2026] You have entered West Commonlands.
[Thu Jul 30 11:00:01 2026] Your faction standing with Imaginary Order has been adjusted by 5.
[Thu Jul 30 11:00:01 2026] Your faction standing with Pretend Guard has been adjusted by -2.
[Thu Jul 30 11:00:01 2026] You have slain an orc pawn!
[Thu Jul 30 11:05:01 2026] Your faction standing with Imaginary Order has been adjusted by 3.
[Thu Jul 30 11:05:01 2026] You have slain an orc pawn!
[Thu Jul 30 11:10:00 2026] You offered 2 Metal Bits to Crusader Vellin.
[Thu Jul 30 11:10:01 2026] Crusader Vellin says, 'Thank you, Ogre.'
[Thu Jul 30 11:10:02 2026] Your faction standing with Pretend Guard has been adjusted by 10.
[Thu Jul 30 11:10:03 2026] You gain experience! (0.100%)
";

#[test]
fn faction_from_kills_reads_back_per_creature_zone_and_faction() {
    let mut st = Store::in_memory().unwrap();
    let n = st
        .put_record(EQL, "log-a", &record_over(EQL, FACTION))
        .unwrap();
    assert!(n > 0);
    let r = st.record_reports(EQL).unwrap();
    let f = &r.faction;
    assert_eq!(f.source, "history");
    assert_eq!(f.bursts_seen, 3);
    assert_eq!(f.bursts_attributed, 2, "the two kills");
    assert_eq!(f.bursts_to_turnins, 1);

    let order = f
        .hits
        .iter()
        .find(|h| h.faction == "Imaginary Order")
        .expect("the order's hits");
    assert_eq!(order.creature, "orc pawn");
    assert_eq!(order.zone, "West Commonlands", "the printed spelling");
    let mut amounts: Vec<(i64, u64)> = order
        .adjustments
        .iter()
        .map(|a| (a.amount, a.times))
        .collect();
    amounts.sort();
    assert_eq!(amounts, [(3, 1), (5, 1)], "two amounts, one row");
    assert_eq!(order.kills, 2);
    let guard = f
        .hits
        .iter()
        .find(|h| h.faction == "Pretend Guard")
        .unwrap();
    assert_eq!(guard.adjustments.len(), 1);
    assert_eq!(guard.adjustments[0].amount, -2);
    assert_eq!(f.hits.len(), 2, "{:?}", f.hits);

    // The same log again replaces its rows; another log adds to them.
    st.put_record(EQL, "log-a", &record_over(EQL, FACTION))
        .unwrap();
    let again = st.record_reports(EQL).unwrap().faction;
    assert_eq!(again.bursts_seen, 3, "not doubled");
    assert_eq!(
        again
            .hits
            .iter()
            .find(|h| h.faction == "Imaginary Order")
            .unwrap()
            .kills,
        2
    );
    st.put_record(EQL, "log-b", &record_over(EQL, FACTION))
        .unwrap();
    let both = st.record_reports(EQL).unwrap().faction;
    assert_eq!(both.bursts_seen, 6);
    let order = both
        .hits
        .iter()
        .find(|h| h.faction == "Imaginary Order")
        .unwrap();
    assert_eq!(order.kills, 4);
    assert!(order.adjustments.iter().all(|a| a.times == 2));

    // Another game's record is another game's.
    let other = st.record_reports(Game::EverQuest).unwrap().faction;
    assert!(other.hits.is_empty() && other.turnins.is_empty());
    assert_eq!(other.bursts_seen, 0);
}

/// A hand-in's faction, with how often it was offered and handed in.
/// `faction_offers` is keyed on the collector's folded (lowercased) npc and
/// item, `faction_turnins` on the client's spelling; once these were joined
/// exactly, and every turn-in read back as offered 0, handed in 0.
#[test]
fn faction_from_a_hand_in_reads_back_with_its_counts() {
    let mut st = Store::in_memory().unwrap();
    let rec = record_over(EQL, FACTION);
    assert!(
        !rec.faction.offered.is_empty(),
        "the collector counted the offer"
    );
    st.put_record(EQL, "log-a", &rec).unwrap();
    let r = st.record_reports(EQL).unwrap();
    let t = r
        .faction
        .turnins
        .iter()
        .find(|t| t.faction == "Pretend Guard")
        .expect("the hand-in's faction");
    assert!(t.npc.eq_ignore_ascii_case("Crusader Vellin"), "{t:?}");
    assert!(t.item.eq_ignore_ascii_case("Metal Bits"), "{t:?}");
    assert_eq!(t.adjustments.len(), 1);
    assert_eq!(t.adjustments[0].amount, 10);
    assert_eq!(
        (t.offered, t.handins),
        (
            rec.faction.offered.values().sum::<u64>(),
            rec.faction.handins.values().sum::<u64>()
        ),
        "the offer counts belong to the hand-in: {t:?}, collector offered {:?} handins {:?}",
        rec.faction.offered,
        rec.faction.handins
    );
}

const SPOTS: &str = "\
[Wed Aug 19 10:00:00 2026] You have entered Befallen.
[Wed Aug 19 10:00:01 2026] Players in EverQuest Legends:
[Wed Aug 19 10:00:01 2026] [50 WAR] Tharn (Ogre) ZONE: Befallen (befallen)
[Wed Aug 19 10:00:10 2026] You have slain a decaying skeleton!
[Wed Aug 19 10:00:12 2026] Your Location is 179.17, -144.70, -20.17
[Wed Aug 19 10:05:10 2026] You have slain a decaying skeleton!
[Wed Aug 19 10:05:11 2026] Your Location is 900.00, 900.00, 0.00
";

#[test]
fn spots_read_back_one_row_per_sighting() {
    let mut st = Store::in_memory().unwrap();
    st.put_record(EQL, "log-a", &record_over(EQL, SPOTS))
        .unwrap();
    let spots = st.record_reports(EQL).unwrap().spots;
    assert_eq!(spots.source, "history");
    assert_eq!(spots.spots.len(), 2, "{:?}", spots.spots);
    let first = &spots.spots[0];
    assert_eq!(first.name, "decaying skeleton");
    assert_eq!(
        (first.zone.as_str(), first.zone_short.as_str()),
        ("Befallen", "befallen")
    );
    assert_eq!((first.x, first.y, first.z), (144.70, -179.17, -20.17));
    assert_eq!(first.gap, 2);
    assert!(spots.spots[0].at < spots.spots[1].at, "in the order seen");

    // Rewritten, not added to; and the other game has none.
    st.put_record(EQL, "log-a", &record_over(EQL, SPOTS))
        .unwrap();
    assert_eq!(st.record_reports(EQL).unwrap().spots.spots.len(), 2);
    assert!(st
        .record_reports(Game::EverQuest)
        .unwrap()
        .spots
        .spots
        .is_empty());
    // Written again with nothing in it, the log's rows go.
    st.put_record(EQL, "log-a", &record_over(EQL, "")).unwrap();
    assert!(st.record_reports(EQL).unwrap().spots.spots.is_empty());
}

/// The highest reading of a player wins, whichever log it came from, and
/// an anonymous one never lowers it.
#[test]
fn players_read_back_at_their_highest_level() {
    let who = |lvl: &str, class: &str| {
        format!(
            "[Wed Aug 19 10:00:00 2026] Players in EverQuest Legends:\n\
             [Wed Aug 19 10:00:01 2026] [{lvl} {class}] Brynn (Gnome) ZONE: Befallen (befallen)\n"
        )
    };
    let mut st = Store::in_memory().unwrap();
    st.put_record(EQL, "log-a", &record_over(EQL, &who("50", "WAR")))
        .unwrap();
    st.put_record(EQL, "log-b", &record_over(EQL, &who("52", "WAR/DRU/BRD")))
        .unwrap();
    st.put_record(
        EQL,
        "log-c",
        &record_over(
            EQL,
            "[Wed Aug 19 10:00:00 2026] Players in EverQuest Legends:\n\
             [Wed Aug 19 10:00:01 2026] [ANONYMOUS] Brynn (Gnome) ZONE: Befallen (befallen)\n",
        ),
    )
    .unwrap();
    let players = st.record_reports(EQL).unwrap().players.players;
    let brynn: Vec<_> = players.iter().filter(|p| p.name == "Brynn").collect();
    assert_eq!(brynn.len(), 1, "{players:?}");
    assert_eq!(brynn[0].level, 52);
    assert_eq!(brynn[0].classes, ["WAR", "DRU", "BRD"]);
}

/// A skill only goes up: a lower reading from another log does not lower
/// it, and the carto zones and considers come back too.
#[test]
fn skills_markers_and_considers_read_back() {
    let mut st = Store::in_memory().unwrap();
    let log = "\
[Tue Jul 28 15:03:10 2026] You have entered Rivervale.
[Tue Jul 28 15:03:11 2026] You say, '--EQLCartographer--Ranger Guildmaster'
[Tue Jul 28 15:03:12 2026] You say, 'Hail, Megosh Thistlethorn'
[Tue Jul 28 15:03:13 2026] Your Location is -27.08, -440.14, -11.75
[Tue Jul 28 15:03:14 2026] Megosh Thistlethorn glowers at you dubiously -- what would you like your tombstone to say? (Lvl: 70)
[Tue Jul 28 15:03:15 2026] [50 WAR/DRU/BRD] Tharn (Ogre) ZONE: Rivervale (rivervale)
[Tue Jul 28 15:03:16 2026] You have become better at Baking! (42)
";
    st.put_record(EQL, "log-a", &record_over(EQL, log)).unwrap();
    st.put_record(
        EQL,
        "log-b",
        &record_over(
            EQL,
            "[Tue Jul 28 16:00:00 2026] You have become better at Baking! (30)\n\
             [Tue Jul 28 16:00:01 2026] You have become better at Fishing! (12)\n",
        ),
    )
    .unwrap();
    let r = st.record_reports(EQL).unwrap();
    let skill = |name: &str| {
        r.skills
            .skills
            .iter()
            .find(|s| s.skill == name)
            .map(|s| s.at_least)
    };
    assert_eq!(
        skill("Baking"),
        Some(42),
        "the lower reading does not lower it"
    );
    assert_eq!(skill("Fishing"), Some(12));
    assert_eq!(r.carto.zones.len(), 1);
    assert_eq!(r.carto.zones[0].zone_short, "rivervale");
    assert_eq!(r.carto.markers.len(), 1);
    assert_eq!(r.carto.markers[0].name, "Megosh Thistlethorn");
    let megosh = r
        .consider
        .considers
        .iter()
        .find(|c| c.creature.contains("Megosh"))
        .expect("the consider");
    assert_eq!(megosh.considers, 1);
    assert_eq!(megosh.levels[0].level, 70);
}

/// The coin of one log alone, which a windowed start compares against.
#[test]
fn coin_rows_of_one_log_are_that_logs_alone() {
    let coin = "\
[Tue Jul 28 15:03:10 2026] You have entered Everfrost Peaks.
[Tue Jul 28 15:03:12 2026] You receive 3 platinum from the corpse.
";
    let mut st = Store::in_memory().unwrap();
    st.put_record(EQL, "log-a", &record_over(EQL, coin))
        .unwrap();
    assert_eq!(
        st.coin_rows_of(EQL, "log-a")
            .unwrap()
            .iter()
            .map(|r| r.copper)
            .sum::<u64>(),
        3_000
    );
    assert!(st.coin_rows_of(EQL, "log-b").unwrap().is_empty());
    assert!(st
        .coin_rows_of(Game::EverQuest, "log-a")
        .unwrap()
        .is_empty());
}
