//! The Dashboard's instance box (EverQuest Legends): the tiered instance
//! you are in, a dungeon crawl or one made to farm (the log tells them
//! apart only when a crawl completes), its time so far, and how far along it is, measured against
//! your past runs of the same dungeon and tier.
//!
//! The log has no line for a crawl's progress, so progress is kills: this
//! run's against the average of past runs of the place at that tier.

use crate::loot::{plat, run_tier_line, run_time, stat, xp_text};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use norrlog_api::{CrawlRun, LiveCrawl};

/// What past runs of this dungeon at this tier say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    pub runs: u32,
    /// Average kills of the past runs that counted any (runs stored before
    /// kills were kept have none).
    pub avg_kills: f64,
    pub avg_secs: f64,
    pub best_secs: i64,
}

/// Past runs of `live`'s dungeon at its tier, the run itself left out
/// (once complete it is among the runs too).
pub fn pace(past: &[CrawlRun], live: &CrawlRun) -> Option<Pace> {
    let like: Vec<&CrawlRun> = past
        .iter()
        .filter(|r| {
            r.zone.eq_ignore_ascii_case(&live.zone)
                && r.difficulty == live.difficulty
                && r.started != live.started
                && r.completed > r.started
        })
        .collect();
    if like.is_empty() {
        return None;
    }
    let secs: Vec<i64> = like.iter().map(|r| r.completed - r.started).collect();
    let killed: Vec<u32> = like.iter().map(|r| r.kills).filter(|&k| k > 0).collect();
    Some(Pace {
        runs: like.len() as u32,
        avg_kills: if killed.is_empty() {
            0.0
        } else {
            killed.iter().sum::<u32>() as f64 / killed.len() as f64
        },
        avg_secs: secs.iter().sum::<i64>() as f64 / secs.len() as f64,
        best_secs: secs.iter().copied().min().unwrap_or(0),
    })
}

/// How far along the run is, 0 to 1: kills against the past average, held
/// under 1 until the completion line comes. None with nothing to measure by.
pub fn progress(live: &LiveCrawl, pace: Option<&Pace>) -> Option<f64> {
    if live.done {
        return Some(1.0);
    }
    let p = pace.filter(|p| p.avg_kills > 0.0)?;
    Some((live.run.kills as f64 / p.avg_kills).min(0.99))
}

/// Seconds the run has taken: to completion once complete, else to `now`
/// (log time: the player's clock read as UTC).
pub fn elapsed(live: &LiveCrawl, now: i64) -> i64 {
    let end = if live.done { live.run.completed } else { now };
    (end - live.run.started).max(0)
}

/// Against the usual time at this point: seconds ahead (negative) or
/// behind (positive). Only once a tenth of the run is done, as the first
/// pulls say little.
pub fn behind(elapsed: i64, progress: f64, pace: &Pace) -> Option<i64> {
    (progress >= 0.1).then(|| elapsed - (progress * pace.avg_secs).round() as i64)
}

/// A clock for a run in progress: "7:05", "1:02:05".
pub fn clock(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Motes an hour over the time so far: "12.3 an hour". Under a minute in
/// says nothing yet.
pub fn per_hour(motes: u64, secs: i64) -> String {
    if secs < 60 {
        return "— an hour".into();
    }
    let a = format!("{:.1}", motes as f64 * 3600.0 / secs as f64);
    format!("{} an hour", a.strip_suffix(".0").unwrap_or(&a))
}

fn minutes(secs: f64) -> String {
    run_time(secs / 60.0)
}

/// The crawl so far as a card to share, as the box shows it.
pub fn card(live: &LiveCrawl, past: Option<&[CrawlRun]>, now: i64) -> crate::bestiary_export::Card {
    let r = &live.run;
    let pace = past.and_then(|p| pace(p, r));
    let done_by = progress(live, pace.as_ref());
    let secs = elapsed(live, now);
    let s = |n: u32| if n == 1 { "" } else { "s" };
    let status = match done_by {
        _ if live.done => "Complete".to_string(),
        _ if live.away => "Outside the instance".to_string(),
        Some(f) => format!("In progress · {}% by kills", (f * 100.0).floor()),
        None => "In progress".to_string(),
    };
    let mut stats = vec![(
        if live.done { "Run time" } else { "Time so far" }.to_string(),
        clock(secs),
        pace.as_ref().map_or(String::new(), |p| {
            format!(
                "usually {} · best {}",
                minutes(p.avg_secs),
                minutes(p.best_secs as f64)
            )
        }),
    )];
    if let (Some(f), Some(p)) = (done_by, &pace)
        && let Some(d) = behind(secs, f, p).filter(|_| !live.done)
    {
        stats.push((
            "Pace".into(),
            format!(
                "{} {}",
                minutes(d.unsigned_abs() as f64),
                if d > 0 { "behind" } else { "ahead" }
            ),
            format!(
                "about {} to go",
                minutes((secs as f64 / f - secs as f64).max(0.0))
            ),
        ));
    }
    let xp = if r.xp_milli > 0 {
        format!("{:.3}%", r.xp_milli as f64 / 1000.0)
    } else {
        "—".into()
    };
    stats.extend([
        (
            "Kills".to_string(),
            match &pace {
                Some(p) if p.avg_kills > 0.0 => format!("{} / ~{:.0}", r.kills, p.avg_kills),
                _ => r.kills.to_string(),
            },
            if r.deaths == 0 {
                "no deaths".into()
            } else {
                format!("{} death{}", r.deaths, s(r.deaths))
            },
        ),
        (
            "Experience".into(),
            xp,
            if r.chest_xp {
                "and the chest's".into()
            } else {
                String::new()
            },
        ),
        (
            "Motes".into(),
            r.total_motes().to_string(),
            per_hour(r.total_motes(), secs),
        ),
        (
            "Ability points".into(),
            r.ability_points.to_string(),
            String::new(),
        ),
        (
            "Coin".into(),
            plat(r.coin),
            crate::loot::sold_note(r).unwrap_or_default(),
        ),
        ("Items".into(), r.items.to_string(), "besides motes".into()),
    ]);
    let max = r.motes.values().copied().max().unwrap_or(1).max(1) as f32;
    let mut motes: Vec<(&String, &u64)> = r.motes.iter().collect();
    motes.sort_by(|a, b| crate::loot::mote_rank(a.0, b.0));
    crate::bestiary_export::Card {
        name: format!("{} · D{}", r.zone, r.difficulty),
        place: status,
        stats,
        drops: motes
            .iter()
            .map(|(name, n)| crate::bestiary_export::CardDrop {
                item: (*name).clone(),
                seen: String::new(),
                rate: n.to_string(),
                ratio: **n as f32 / max,
            })
            .collect(),
        drops_title: "MOTES SO FAR".into(),
        drops_empty: "No motes yet".into(),
        footer: if live.done {
            "Your own run · dungeon crawl"
        } else {
            "Your own run · this instance so far"
        }
        .into(),
        ..Default::default()
    }
}

/// `measure` is off for an instance you said is not a crawl: no progress
/// bar, pace or usual time, as there is no crawl to measure it against.
pub fn render(
    live: &LiveCrawl,
    past: Option<&[CrawlRun]>,
    now: i64,
    measure: bool,
    buttons: Vec<AnyElement>,
) -> Div {
    let r = &live.run;
    let past = past.filter(|_| measure);
    let pace = past.and_then(|p| pace(p, r));
    let done_by = progress(live, pace.as_ref());
    let secs = elapsed(live, now);
    let s = |n: u32| if n == 1 { "" } else { "s" };

    let status = if live.done {
        div().text_color(hex(OK)).child("Complete")
    } else if live.away {
        div()
            .text_color(hex(WARN))
            .child("Outside the instance: going back in carries on this run")
    } else {
        div().text_color(hex(ACCENT)).child("In progress")
    };
    let head = h_flex()
        .gap_3()
        .items_center()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{} · D{}", r.zone, r.difficulty)),
        )
        .child(status.text_xs())
        .child(div().flex_1())
        .children(buttons);

    let bar_note = match (done_by, &pace) {
        _ if live.done => format!("Done: {} kill{}", r.kills, s(r.kills)),
        (Some(f), Some(p)) => format!(
            "{}% · {} of about {:.0} kills, from {} past crawl{}",
            (f * 100.0).floor(),
            r.kills,
            p.avg_kills,
            p.runs,
            s(p.runs)
        ),
        _ if past.is_none() => "Reading your past crawls…".into(),
        _ => format!(
            "No past crawls of this at D{} with kills to measure by",
            r.difficulty
        ),
    };
    let fill = done_by.unwrap_or(0.0) as f32;
    let bar = v_flex()
        .gap_1()
        .child(
            div()
                .h(px(8.))
                .w_full()
                .rounded(px(4.))
                .bg(hex(PANEL_2))
                .child(
                    div()
                        .h_full()
                        .rounded(px(4.))
                        .bg(hex(if live.done { OK } else { ACCENT }))
                        .w(relative(fill)),
                ),
        )
        .child(div().text_xs().text_color(hex(MUTED)).child(bar_note));

    let time_note = pace.as_ref().map(|p| {
        format!(
            "usually {} · best {}",
            minutes(p.avg_secs),
            minutes(p.best_secs as f64)
        )
    });
    let pace_tile = match (done_by, &pace) {
        (Some(f), Some(p)) if !live.done => behind(secs, f, p).map(|d| {
            let word = if d > 0 { "behind" } else { "ahead" };
            let left = (secs as f64 / f - secs as f64).max(0.0);
            stat(
                "Pace",
                format!("{} {word}", minutes(d.unsigned_abs() as f64)),
                Some(format!("about {} to go", minutes(left))),
            )
        }),
        (_, Some(p)) if live.done => {
            let d = secs as f64 - p.avg_secs;
            Some(stat(
                "Pace",
                format!(
                    "{} {}",
                    minutes(d.abs()),
                    if d > 0.0 { "slower" } else { "faster" }
                ),
                Some("than your usual run".into()),
            ))
        }
        _ => None,
    };
    let tiers = run_tier_line(r);

    v_flex()
        .gap_3()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .child(head)
        .when(measure, |d| d.child(bar))
        // Four even columns: wrapped flex rows stretch the last row's tiles.
        .child(
            div()
                .grid()
                .grid_cols(4)
                .gap_3()
                .child(stat(
                    if live.done { "Run time" } else { "Time so far" },
                    clock(secs),
                    time_note,
                ))
                .children(pace_tile)
                .child(stat(
                    "Kills",
                    r.kills.to_string(),
                    Some(if r.deaths == 0 {
                        "no deaths".into()
                    } else {
                        format!("{} death{}", r.deaths, s(r.deaths))
                    }),
                ))
                .child(stat(
                    "Experience",
                    xp_text(r.xp_milli, r.xp_unstated),
                    r.chest_xp.then(|| "and the chest's".into()),
                ))
                .child(stat(
                    "Motes",
                    r.total_motes().to_string(),
                    Some(if tiers.is_empty() {
                        per_hour(r.total_motes(), secs)
                    } else {
                        format!("{} · {tiers}", per_hour(r.total_motes(), secs))
                    }),
                ))
                .child(stat("Ability points", r.ability_points.to_string(), None))
                .child(stat("Coin", plat(r.coin), crate::loot::sold_note(r)))
                .child(stat(
                    "Items looted",
                    r.items.to_string(),
                    Some("besides motes".into()),
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::{CrawlRun, LiveCrawl, behind, card, clock, elapsed, pace, per_hour, progress};

    fn run(zone: &str, d: u8, started: i64, secs: i64, kills: u32) -> CrawlRun {
        CrawlRun {
            zone: zone.into(),
            label: zone.into(),
            difficulty: d,
            started,
            completed: started + secs,
            kills,
            ..Default::default()
        }
    }

    /// Progress is kills against past runs of the same place and tier;
    /// the pace compares the time so far with the usual time at that
    /// point.
    #[test]
    fn a_crawl_in_progress_is_measured_by_past_kills() {
        let past = [
            run("Mistmoore", 4, 0, 1800, 100),
            run("Mistmoore", 4, 5000, 1200, 80),
            run("Mistmoore", 3, 9000, 600, 10),
            run("Befallen", 4, 9000, 600, 10),
            // Stored before kills were kept: the time counts, the kills not.
            run("Mistmoore", 4, 20000, 1500, 0),
        ];
        let mut live = LiveCrawl {
            run: run("Mistmoore", 4, 50000, 0, 45),
            done: false,
            away: false,
        };
        live.run.completed = 0;
        let p = pace(&past, &live.run).unwrap();
        assert_eq!(
            (p.runs, p.avg_kills, p.avg_secs, p.best_secs),
            (3, 90.0, 1500.0, 1200)
        );
        let f = progress(&live, Some(&p)).unwrap();
        assert_eq!(f, 0.5);
        let secs = elapsed(&live, 50000 + 900);
        assert_eq!(behind(secs, f, &p), Some(150), "750s is usual at half");
        assert_eq!(clock(secs), "15:00");
        assert_eq!(clock(3725), "1:02:05");
        assert_eq!(per_hour(10, 1800), "20 an hour");
        assert_eq!(per_hour(10, 3069), "11.7 an hour");
        assert_eq!(per_hour(3, 30), "— an hour");

        live.run.kills = 400;
        assert_eq!(progress(&live, Some(&p)), Some(0.99), "full only when done");
        live.done = true;
        live.run.completed = 51000;
        assert_eq!(progress(&live, Some(&p)), Some(1.0));
        assert_eq!(elapsed(&live, 99999), 1000, "the clock stops at completion");

        let mut done = past.to_vec();
        done.push(live.run.clone());
        assert_eq!(pace(&done, &live.run).unwrap().runs, 3, "not itself");
        assert_eq!(pace(&past[2..4], &live.run), None);
    }

    /// The box copies as a picture, mid-run and with nothing to compare.
    #[test]
    fn the_crawl_so_far_draws_as_a_picture() {
        let mut r = run("Mistmoore", 4, 50000, 0, 45);
        r.completed = 0;
        r.motes.insert("Mote of Major Potential".into(), 3);
        (r.coin, r.sold_coin) = (5000, 3000);
        let live = LiveCrawl {
            run: r,
            done: false,
            away: false,
        };
        let past = [run("Mistmoore", 4, 0, 1800, 90)];
        let c = card(&live, Some(&past), 50600);
        assert_eq!(c.place, "In progress · 50% by kills");
        assert!(c.stats.iter().any(|s| s.0 == "Pace"));
        let coin = c.stats.iter().find(|s| s.0 == "Coin").unwrap();
        assert_eq!(
            (coin.1.as_str(), coin.2.as_str()),
            ("5.00p", "3.00p auto-sold")
        );
        assert!(crate::bestiary_export::png(&c).is_ok());
        assert!(crate::bestiary_export::png(&card(&live, None, 50600)).is_ok());
    }
}
