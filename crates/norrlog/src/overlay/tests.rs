use super::*;

/// Opening the overlay mid-fight replays nothing; after that, each
/// number shows once; a restarted daemon starts again from its own.
#[test]
fn combat_text_shows_each_number_once_and_nothing_old() {
    let snap = |top: u64, seqs: &[u64]| {
        serde_json::json!({
            "combat_seq": top,
            "combat_text": seqs.iter().map(|q| serde_json::json!({"seq": q, "kind": "hit", "amount": 5})).collect::<Vec<_>>(),
        })
    };
    let seqs = |v: Vec<Value>| {
        v.iter()
            .map(|c| c["seq"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    let (new, seen) = fresh_floats(None, &snap(7, &[5, 6, 7]));
    assert!(new.is_empty(), "already on screen when the overlay opened");
    let (new, seen) = fresh_floats(seen, &snap(9, &[6, 7, 8, 9]));
    assert_eq!(seqs(new), [8, 9]);
    let (new, seen) = fresh_floats(seen, &snap(9, &[6, 7, 8, 9]));
    assert!(new.is_empty(), "a snapshot with nothing new");
    let (new, seen) = fresh_floats(seen, &snap(2, &[1, 2]));
    assert!(new.is_empty(), "a new daemon: start from its number");
    let (new, _) = fresh_floats(seen, &snap(3, &[1, 2, 3]));
    assert_eq!(seqs(new), [3]);
}
// The glob import of `gpui` brings its own `test` attribute.
use core::prelude::v1::test;

#[test]
fn options_read_as_the_page_reads_them() {
    let o = Options::parse("panels=meter,heals,taken,wanted&rows=5&buffs=5");
    assert_eq!(o.panels, ["meter", "heals", "taken", "apps"]);
    assert_eq!((o.rows, o.buffs), (5, 5));
    assert!(o.show_enemies && o.show_crit && !o.self_only && !o.keep_idle);
    assert_eq!(o.scope, None);

    let d = Options::parse("");
    assert_eq!(d.panels, ["meter", "buffs"], "absent is the default");
    assert_eq!((d.rows, d.buffs, d.scale), (6, 8, 1.));

    assert!(
        Options::parse("panels=").panels.is_empty(),
        "empty is no panels, not the default"
    );
    let e = Options::parse("enemies=0&crit=0&self=1&idle=1&scope=zone&panels=meter%2Cbuffs");
    assert!(!e.show_enemies && !e.show_crit && e.self_only && e.keep_idle);
    assert!(
        d.alerts && !Options::parse("alerts=0").alerts,
        "on unless turned off"
    );
    assert_eq!(e.scope.as_deref(), Some("zone"));
    assert_eq!(e.panels, ["meter", "buffs"]);
    assert_eq!(Options::parse("scope=week").scope, None);
    // As `URLSearchParams` and `parseInt`/`parseFloat` read them.
    assert_eq!(Options::parse("rows=2&rows=9").rows, 2, "first wins");
    assert_eq!(Options::parse("rows=2.5").rows, 2);
    assert_eq!(Options::parse("rows=7px").rows, 7);
    assert_eq!(Options::parse("%72ows=3").rows, 3, "keys decoded");
    assert_eq!(Options::parse("rows=").rows, 6);
    assert_eq!(Options::parse("rows=-2").rows, 6, "no negative count");
    assert_eq!(
        Options::parse("rows=99999999999999999999").rows as i64,
        i64::MAX
    );
    assert_eq!(Options::parse("buffs=%zz").buffs, 8, "bad escape");
    assert_eq!(Options::parse("scale=1.5e0x").scale, 1.5);
    assert_eq!(Options::parse("scale=.5").scale, 0.5);
    for bad in ["Infinity", "-Infinity", "NaN", "1e999", "0", "-1", "x"] {
        assert_eq!(Options::parse(&format!("scale={bad}")).scale, 1., "{bad}");
    }
    assert_eq!(
        decode("a%2Cb+c%é%"),
        "a,b c%é%",
        "a stray % is kept, and never panics"
    );
}

#[test]
fn a_creatures_summoned_pet_folds_into_it_and_yours_stays() {
    let rows = vec![
        serde_json::json!({"name": "King", "damage": 100.0, "dps": 10.0, "share": 0.5, "is_enemy": true}),
        serde_json::json!({"name": "King`s pet", "damage": 40.0, "dps": 4.0, "share": 0.2, "is_enemy": true, "pet_owner": "King", "pet_kind": "summoned"}),
        serde_json::json!({"name": "Tharn", "damage": 50.0, "dps": 5.0, "share": 0.25, "is_you": true}),
        serde_json::json!({"name": "Xabarn", "damage": 10.0, "dps": 1.0, "share": 0.05, "is_pet": true, "pet_owner": "Tharn", "pet_kind": "summoned"}),
    ];
    let out = fold_pets(rows);
    assert_eq!(out.len(), 3);
    assert_eq!(f(&out[0], "damage"), 140.);
    assert_eq!(out[0]["folded_pets"], 1);
    assert!(
        out.iter().any(|r| s(r, "name") == "Xabarn"),
        "your own pet is left alone"
    );
}

#[test]
fn dps_goes_in_the_second_the_log_reported_it_and_a_new_fight_starts_over() {
    let mut d = Dps::default();
    let enc = |id: u64, dmg: f64| serde_json::json!({"id": id, "your_damage": dmg});
    d.on_snapshot(Some(100), Some(&enc(1, 50.)));
    d.on_snapshot(Some(100), Some(&enc(1, 80.)));
    d.on_snapshot(Some(100), Some(&enc(1, 100.)));
    d.on_snapshot(Some(102), Some(&enc(1, 160.)));
    let b = d.buckets(102);
    assert_eq!(b.len(), 60);
    // The first snapshot only sets the baseline; two more in one second
    // add into one bucket; the idle second between is a zero.
    assert_eq!(&b[57..], &[50., 0., 60.]);
    d.on_snapshot(Some(200), Some(&enc(2, 10.)));
    assert!(
        d.buckets(200).iter().all(|v| *v == 0.),
        "the last fight's burst is not carried over"
    );
}

#[test]
fn an_overlay_in_a_gap_between_monitors_is_brought_back() {
    let screen = |x: f32, w: f32| Bounds::new(point(px(x), px(0.)), size(px(w), px(1080.)));
    // Two monitors with a gap between them, at 1920..2560.
    let ds = [
        (DisplayId::new(1), screen(0., 1920.)),
        (DisplayId::new(2), screen(2560., 1920.)),
    ];
    let g = |x: f32, y: f32| Geometry {
        x,
        y,
        width: 380.,
        height: 460.,
    };
    assert_eq!(
        place(g(100., 100.), &ds, Some(ds[0].0)),
        (Some(ds[0].0), g(100., 100.))
    );
    assert_eq!(
        place(g(3000., 100.), &ds, Some(ds[0].0)),
        (Some(ds[1].0), g(3000., 100.)),
        "on the second, kept"
    );
    assert_eq!(
        place(g(2000., 100.), &ds, Some(ds[0].0)),
        (Some(ds[0].0), g(40., 40.)),
        "in the gap"
    );
    assert_eq!(
        place(g(1900., 100.), &ds, None).1,
        g(40., 40.),
        "20 px showing is not enough to find it by"
    );
    assert_eq!(place(g(2000., 100.), &[], None), (None, g(2000., 100.)));
}

#[test]
fn long_spans_coarsen() {
    assert_eq!(long_dur(90., true), "2m");
    assert_eq!(long_dur(3600. * 2. + 60. * 5., false), "2h 5m");
    assert_eq!(long_dur(3600. * 50., false), "2d 2h");
}

#[test]
fn electrons_saved_layout_is_read() {
    let o = Options::parse("panels=charm&rows=5");
    assert_eq!(o.panels, ["charm"]);
    assert_eq!(Kind::Charm.default_bounds().width, 300.);
}
