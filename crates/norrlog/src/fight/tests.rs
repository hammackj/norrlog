use super::{
    Folded, MarkNote, MeterRow, also_cast, bold_runs, charm_pct, coin_pp, compact,
    death_window_line, dps_text, drill_counts, fold_pets, parse_line, pet_sentence, pet_tag,
    ranked, resist_rate, seconds_before,
};
use norrlog_api::AbilityStats;

fn row(name: &str, damage: u64) -> MeterRow {
    serde_json::from_value(serde_json::json!({
        "name": name, "key": name.to_lowercase(), "damage": damage, "dps": damage as f64 / 10.0,
        "share": 0.1, "healing": 0, "hps": 0.0, "heal_share": 0.0, "damage_taken": 0, "taken_share": 0.0,
        "healing_received": 0, "crit_rate": 0.0, "crit_by_kind": [], "crit_by_flag": [], "heals": 0,
        "heal_crits": 0, "heal_crit_rate": 0.0, "over_healing": 0, "healing_attempted": 0,
        "over_heal_measured": 0, "accuracy": 0.0, "is_you": false, "is_enemy": true, "is_pet": false,
        "pet_kind": null, "pet_owner": null, "pet_damage": 0
    }))
    .unwrap()
}

#[test]
fn a_creatures_summoned_pet_folds_into_it_and_nothing_else_does() {
    let king = row("King Tranix", 100);
    let mut pet = row("Kabanab", 40);
    pet.pet_kind = Some("summoned".into());
    pet.pet_owner = Some("King Tranix".into());
    let mut charm = row("a gnoll", 30);
    charm.pet_kind = Some("charmed".into());
    charm.pet_owner = Some("King Tranix".into());
    let mut orphan = row("a familiar", 5);
    orphan.pet_kind = Some("summoned".into());
    orphan.pet_owner = Some("Nobody Here".into());

    let out = fold_pets(vec![king, pet, charm, orphan]);
    let names: Vec<_> = out.iter().map(|(r, _)| r.name.as_str()).collect();
    assert_eq!(names, ["King Tranix", "a gnoll", "a familiar"]);
    assert_eq!(out[0].0.damage, 140);
    assert_eq!(out[0].1, Folded { pets: 1 });
    assert_eq!(pet_tag(&out[0].0, out[0].1).unwrap().0, "+1 pet");
    assert_eq!(
        pet_tag(&out[1].0, Folded::default()).unwrap().0,
        "charmed King Tranix"
    );
}

/// A mercenary never folds into its owner: it keeps its own row, tagged
/// with its job and whose it is, unranked, and out of the chat line.
#[test]
fn a_mercenary_keeps_its_own_row() {
    let ally = |name: &str, damage| {
        let mut r = row(name, damage);
        r.is_enemy = false;
        r
    };
    let mut merc = ally("Jabekn", 60);
    merc.pet_kind = Some("mercenary".into());
    merc.pet_owner = Some("Garrow".into());
    merc.merc_type = Some("healer".into());
    let mut stray = ally("Vobartik", 10);
    stray.pet_kind = Some("mercenary".into());

    let out = ranked(&[ally("Garrow", 100), merc.clone(), stray]);
    let rows: Vec<_> = out
        .iter()
        .map(|(r, _, rank)| (r.name.as_str(), r.damage, *rank))
        .collect();
    assert_eq!(
        rows,
        [
            ("Garrow", 100, Some(1)),
            ("Jabekn", 60, None),
            ("Vobartik", 10, None)
        ]
    );
    assert_eq!(
        pet_tag(&out[1].0, out[1].1).unwrap().0,
        "healer merc · Garrow"
    );
    assert_eq!(pet_tag(&out[2].0, out[2].1).unwrap().0, "merc");
    let line = parse_line("a bat", 10, &[ally("Garrow", 100), merc]);
    assert!(
        line.contains("Garrow 100") && !line.contains("Jabekn"),
        "{line}"
    );
}

#[test]
fn the_pet_line_names_the_pets_and_how_the_charm_held() {
    // Lord Nagafen in the Tharn log, as the renderer wrote it.
    assert_eq!(
        pet_sentence(1, 1, 56_735, 73_964, 244, 0.877, 1),
        "Your charmed pet contributed **17.2k** damage — your total including pets is **74.0k** (303 dps). \
         Charm held **88%** of the fight, breaking 1 time."
    );
    assert!(pet_sentence(2, 2, 0, 10, 10, 1.0, 0).starts_with("Charmed pets contributed"));
    assert!(
        pet_sentence(2, 2, 0, 10, 10, 1.0, 0)
            .ends_with("Charm held **100%** of the fight without breaking.")
    );
    assert!(pet_sentence(2, 2, 0, 10, 10, 0.5, 5).ends_with("breaking 5 times."));
    let summoned = pet_sentence(1, 0, 0, 10, 10, 0.0, 0);
    assert!(summoned.starts_with("Your pet contributed") && !summoned.contains("Charm"));
    assert!(pet_sentence(2, 1, 0, 10, 10, 0.5, 0).starts_with("Your pets contributed"));
}

#[test]
// A list of one range is the answer here, not a range of numbers.
#[allow(clippy::single_range_in_vec_init)]
fn bold_runs_drop_their_markers_and_keep_their_place() {
    assert_eq!(
        bold_runs("From **Critical** 39× · **Slay** 2×"),
        ("From Critical 39× · Slay 2×".into(), vec![5..13, 22..26])
    );
    assert_eq!(bold_runs("no marks"), ("no marks".into(), vec![]));
    assert_eq!(bold_runs("odd ** one"), ("odd ** one".into(), vec![]));
    assert_eq!(bold_runs("**×**"), ("×".into(), vec![0..2]));
}

#[test]
fn a_broken_charm_never_reads_as_held_all_fight() {
    assert_eq!(charm_pct(0.996, 1), ">99%");
    assert_eq!(charm_pct(0.996, 0), "100%");
    assert_eq!(charm_pct(1.4, 0), "100%");
    assert_eq!(charm_pct(0.5, 2), "50%");
}

#[test]
fn numbers_read_as_the_renderer_writes_them() {
    assert_eq!(dps_text(Some(8.44)), "8.4");
    assert_eq!(dps_text(Some(412.4)), "412");
    assert_eq!(dps_text(None), "—");
    assert_eq!(resist_rate(3, 1), "75%");
    assert_eq!(resist_rate(0, 0), "—");
    assert_eq!(coin_pp(5353), "5.35 pp");
    let a = AbilityStats {
        total: 300,
        hits: 3,
        crits: 1,
        casts: 1,
        ..Default::default()
    };
    assert_eq!(drill_counts(&a), "1 cast · 3 hits · 33% crit");
    let swing = AbilityStats {
        total: 10,
        hits: 1,
        ..Default::default()
    };
    assert_eq!(drill_counts(&swing), "1 hit · 0% crit");
}

#[test]
fn a_parse_is_your_side_most_first_with_shares_of_that_side() {
    let mut you = row("Tharn", 1317);
    you.is_enemy = false;
    you.is_you = true;
    let mut friend = row("Orrin", 400);
    friend.is_enemy = false;
    let mut pet = row("Kabanab", 100);
    pet.is_enemy = false;
    pet.pet_kind = Some("summoned".into());
    pet.pet_owner = Some("Orrin".into());
    let boss = row("Asaka L`Rei", 382);
    let mut mine = row("Kenekab", 183);
    mine.is_enemy = false;
    mine.is_pet = true;
    mine.pet_kind = Some("pet".into());
    mine.pet_owner = Some("Tharn".into());
    let line = parse_line("Asaka L`Rei", 32, &[boss, mine, friend, you, pet]);
    assert_eq!(
        line,
        "Asaka L`Rei in 32s, 2000 damage @62 dps --- 1. Tharn +Pet 1500@46 [75%] | 2. Orrin 500@15 [25%]"
    );
}

#[test]
fn a_parse_too_long_for_chat_drops_whole_entries_and_says_so() {
    let rows: Vec<MeterRow> = (0..60)
        .map(|i| {
            let mut r = row(&format!("Player{i:02}"), 100_000 - i as u64);
            r.is_enemy = false;
            r
        })
        .collect();
    let line = parse_line("a dragon", 100, &rows);
    assert!(line.len() <= 500, "{} chars", line.len());
    assert!(line.contains("1. Player00 100.0K@1000 [2%]"), "{line}");
    assert!(line.ends_with(" more"), "{line}");
    assert_eq!(compact(12_345), "12.3K");
    assert_eq!(compact(2_500_000), "2.50M");
}

#[test]
fn a_hit_before_a_death_is_counted_back_from_it() {
    assert_eq!(seconds_before(100, 97), "-3s");
    assert_eq!(seconds_before(100, 100), "0s");
    // A hit stamped a second after the death line is the same moment.
    assert_eq!(seconds_before(100, 101), "0s");
}

#[test]
fn a_death_with_more_hits_than_kept_says_how_much_is_shown() {
    let hit = |amount| norrlog_api::IncomingHit {
        at: 99,
        source: "a fire giant".into(),
        ability: "punches".into(),
        amount,
    };
    let mut d = norrlog_api::DeathRecord {
        timestamp: 100,
        victim: "Tharn".into(),
        killer: Some("a fire giant".into()),
        final_blows: vec![hit(300), hit(450)],
        damage_in_window: 750,
    };
    assert_eq!(
        death_window_line(&d),
        "750 damage taken in the last 15s, 2 hits"
    );
    d.damage_in_window = 1_000;
    assert_eq!(
        death_window_line(&d),
        "1,000 damage taken in the last 15s; the last 2 hits, 750 of it, are below"
    );
}

#[test]
fn casts_that_did_no_damage_are_listed_most_first() {
    let mut st = norrlog_api::ActorStats::default();
    assert_eq!(also_cast(&st), None);
    let cast = |casts, total| AbilityStats {
        casts,
        total,
        ..Default::default()
    };
    st.by_ability.insert("Complete Heal".into(), cast(2, 0));
    st.by_ability.insert("Aegolism".into(), cast(1, 0));
    st.by_ability.insert("Smite".into(), cast(3, 900));
    st.by_ability.insert(String::new(), cast(1, 0));
    assert_eq!(
        also_cast(&st).as_deref(),
        Some("Also cast: Complete Heal ×2, unnamed spell ×1, Aegolism ×1")
    );
}

/// A mark that applied but did not save: the warning names the mark, stays
/// through the reloads that show the mark as if saved, and goes once a
/// retry saves.
#[test]
fn a_failed_mark_save_is_said_until_a_retry_saves() {
    let mut note = MarkNote::default();
    assert_eq!(note.text(), None);

    let failed = Err("Changed for now, but not saved: permission denied".to_string());
    note.after("Orrin", &failed);
    assert_eq!(
        note.text().as_deref(),
        Some("Orrin: Changed for now, but not saved: permission denied")
    );
    assert_eq!(
        note.for_name("Orrin"),
        Some("Changed for now, but not saved: permission denied")
    );
    assert_eq!(note.for_name("Garrow"), None, "beside its own row only");

    // A refresh is a reload of the marks, not a mark: nothing touches the
    // note, so a clone of it stands for the view after one.
    let refreshed = note.clone();
    assert_eq!(refreshed, note);

    // The retry fails again, then saves.
    note.after("Orrin", &failed);
    assert!(note.text().is_some());
    note.after("Orrin", &Ok(()));
    assert_eq!(note.text(), None, "a save that works clears it");

    // Another name failing replaces it, so the latest failure is said.
    note.after("Orrin", &failed);
    note.after("Garrow", &Err("not saved".into()));
    assert_eq!(note.text().as_deref(), Some("Garrow: not saved"));
}
