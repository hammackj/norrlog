//! Fights: the live list, search, details, sessions, history and exports.

use super::*;

pub(super) async fn snapshot(State(s): State<AppState>) -> Json<Snapshot> {
    Json(s.snapshot.reading("snapshot").clone())
}

#[derive(Debug, Deserialize)]
pub(super) struct ListQuery {
    pub(super) limit: Option<usize>,
    pub(super) offset: Option<usize>,
    /// Case-insensitive substring match on the encounter title.
    pub(super) search: Option<String>,
    pub(super) zone: Option<String>,
    /// Only encounters at or after this unix timestamp.
    pub(super) since: Option<i64>,
    /// Only encounters at or before this unix timestamp.
    pub(super) until: Option<i64>,
    /// Drop fights shorter than this many seconds; filters out trash pulls.
    pub(super) min_duration: Option<i64>,
    /// Class trio that fought it, e.g. "WAR/DRU/BRD". Order-insensitive: the
    /// label is canonical, but nobody types it that way.
    pub(super) build: Option<String>,
    /// Instance tier, 0-4. "all d4 fights" is the question this answers.
    pub(super) difficulty: Option<u8>,
}

/// Does this fight involve a creature the searcher named?
///
/// Matched against every opponent, not only the title. `title` names the
/// creature that took the most damage and folds the rest into "+N more", so
/// on a log where two thirds of fights have more than one opponent, a name
/// search over titles alone found 32% of the fights that actually contained
/// the creature. The one you are looking for is more often inside the "+N".
pub(super) fn search_matches(enc: &norrlog_core::encounter::Encounter, needle: &str) -> bool {
    enc.title().to_lowercase().contains(needle)
        || enc
            .opponents()
            .iter()
            .any(|o| o.to_lowercase().contains(needle))
}

/// Compare a requested build against a canonical label, ignoring order and
/// separators, so "brd/dru/war", "WAR DRU BRD" and "WAR/DRU/BRD" all match.
pub(super) fn build_matches(want: &str, label: &str) -> bool {
    let norm = |s: &str| {
        let mut parts: Vec<String> = s
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|p| !p.is_empty())
            .map(|p| p.to_uppercase())
            .collect();
        parts.sort();
        parts
    };
    let (w, l) = (norm(want), norm(label));
    // A partial request is a filter, not an equality test: "WAR" finds every
    // build containing a warrior, which is what someone comparing builds wants.
    !w.is_empty() && w.iter().all(|p| l.contains(p))
}

/// The historical browser: filter and page through every parsed encounter.
pub(super) async fn encounters(
    State(s): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let search = q.search.map(|v| v.to_lowercase());
    let zone = q.zone.map(|v| v.to_lowercase());

    // Newest first: the most recent fight is nearly always the one wanted.
    let filtered: Vec<_> = engine
        .encounters()
        .iter()
        .rev()
        .filter(|e| {
            if let Some(sc) = &search {
                if !search_matches(e, sc) {
                    return false;
                }
            }
            if let Some(z) = &zone {
                if !e
                    .zone
                    .as_ref()
                    .is_some_and(|ez| ez.to_lowercase().contains(z))
                {
                    return false;
                }
            }
            if q.since.is_some_and(|t| e.end < t) {
                return false;
            }
            if q.until.is_some_and(|t| e.start > t) {
                return false;
            }
            if q.min_duration.is_some_and(|d| e.duration() < d) {
                return false;
            }
            if let Some(d) = q.difficulty {
                let tier = e
                    .zone
                    .as_deref()
                    .map(norrlog_core::lockout::difficulty_of)
                    .unwrap_or(0);
                if tier != d {
                    return false;
                }
            }
            true
        })
        // Build last and separately: resolving it means scanning class evidence
        // around the fight, which is far dearer than any other test here, so it
        // only runs on what survived them.
        .filter(|e| {
            q.build.as_deref().is_none_or(|want| {
                build_matches(want, &engine.build_label(e.start + (e.end - e.start) / 2))
            })
        })
        .collect();

    let total = filtered.len();
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(100).min(1000);
    let page: Vec<_> = filtered
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|e| engine.summarise(e, false))
        .collect();

    Json(serde_json::json!({ "total": total, "offset": offset, "encounters": page }))
}

/// The historical browser, one row per creature instead of per fight.
///
/// Same filters as `/api/encounters`, so the two are interchangeable views of
/// the same question; `search` matches the creature's own name here, which is
/// the whole point of the view.
pub(super) async fn mobs(
    State(s): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let search = q.search.map(|v| v.to_lowercase());
    let zone = q.zone.map(|v| v.to_lowercase());

    let mut rows: Vec<norrlog_api::MobRow> = Vec::new();
    for e in engine.encounters().iter().rev() {
        if let Some(z) = &zone {
            if !e
                .zone
                .as_ref()
                .is_some_and(|ez| ez.to_lowercase().contains(z))
            {
                continue;
            }
        }
        if q.since.is_some_and(|t| e.end < t) || q.until.is_some_and(|t| e.start > t) {
            continue;
        }
        if q.min_duration.is_some_and(|d| e.duration() < d) {
            continue;
        }
        let difficulty = e
            .zone
            .as_deref()
            .map(norrlog_core::lockout::difficulty_of)
            .unwrap_or(0);
        if q.difficulty.is_some_and(|d| difficulty != d) {
            continue;
        }
        let per_mob = e.per_mob();
        // Matching creatures only. The rest of the pull is not what was asked
        // for, and listing it would put the old problem back one level down.
        let wanted: Vec<_> = per_mob
            .iter()
            .filter(|m| {
                search
                    .as_deref()
                    .is_none_or(|sc| m.name.to_lowercase().contains(sc))
            })
            .collect();
        if wanted.is_empty() {
            continue;
        }
        // Last and separately, as in `encounters`: resolving a build is dearer
        // than any other test here, so it only runs on what survived them.
        let build = engine.build_label(e.start + (e.end - e.start) / 2);
        if q.build
            .as_deref()
            .is_some_and(|want| !build_matches(want, &build))
        {
            continue;
        }
        let shared_with = per_mob.len().saturating_sub(1);
        for m in wanted {
            rows.push(norrlog_api::MobRow {
                encounter_id: e.id,
                name: m.name.clone(),
                zone: e.zone.clone(),
                start: e.start,
                duration: e.duration(),
                build: build.clone(),
                difficulty,
                damage_done_to_it: m.damage_done_to_it,
                damage_it_did: m.damage_it_did,
                kills: m.kills,
                loot: m.loot,
                resists: m.resists,
                shared_with,
            });
        }
    }

    let total = rows.len();
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(100).min(1000);
    let page: Vec<_> = rows.into_iter().skip(offset).take(limit).collect();
    Json(
        serde_json::to_value(norrlog_api::MobPage {
            total,
            offset,
            mobs: page,
        })
        .unwrap_or_default(),
    )
}

/// Export chosen fights as a write-up.
///
/// Takes the same filters as the browser plus an explicit `ids` list, so what
/// you exported is what you were looking at. Markdown by default because the
/// output is meant to be pasted into a guide; CSV when it is meant to be
/// totalled up somewhere else.
pub(super) async fn export_encounters(
    State(s): State<AppState>,
    Query(q): Query<ExportEncountersQuery>,
) -> Response {
    let engine = s.engine.locked("engine");
    let ids: Option<Vec<u64>> = q.ids.as_deref().map(|raw| {
        raw.split(',')
            .filter_map(|p| p.trim().parse::<u64>().ok())
            .collect()
    });

    let mut chosen: Vec<_> = engine
        .encounters()
        .iter()
        .filter(|e| match &ids {
            Some(list) => list.contains(&e.id),
            None => true,
        })
        .filter(|e| {
            q.search
                .as_deref()
                .is_none_or(|sc| search_matches(e, &sc.to_lowercase()))
        })
        .filter(|e| {
            q.difficulty.is_none_or(|d| {
                e.zone
                    .as_deref()
                    .map(norrlog_core::lockout::difficulty_of)
                    .unwrap_or(0)
                    == d
            })
        })
        .filter(|e| {
            q.build.as_deref().is_none_or(|want| {
                build_matches(want, &engine.build_label(e.start + (e.end - e.start) / 2))
            })
        })
        .collect();
    chosen.sort_by_key(|e| e.start);

    // With the meter: an export exists to be read by someone who was not
    // there, so the per-ability and per-creature detail is the point.
    let full: Vec<_> = chosen.iter().map(|e| engine.summarise(e, true)).collect();

    let csv = q.format.as_deref() == Some("csv");
    let body = if csv {
        render_encounters_csv(&full)
    } else {
        render_encounters_markdown(&full)
    };
    let (ctype, name) = if csv {
        ("text/csv", "encounters.csv")
    } else {
        ("text/markdown", "encounters.md")
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, format!("{ctype}; charset=utf-8")),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        body,
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct ExportEncountersQuery {
    /// Comma-separated encounter ids. Absent means everything the other
    /// filters allow.
    pub(super) ids: Option<String>,
    pub(super) search: Option<String>,
    pub(super) build: Option<String>,
    pub(super) difficulty: Option<u8>,
    pub(super) format: Option<String>,
}

pub(super) fn fmt_hms(seconds: i64) -> String {
    let (m, s) = (seconds / 60, seconds % 60);
    if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

pub(super) fn render_encounters_markdown(encs: &[crate::engine::EncounterSummary]) -> String {
    let mut out = String::from("# Encounters\n");
    for e in encs {
        let when = time::OffsetDateTime::from_unix_timestamp(e.start)
            .map(|t| {
                format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}",
                    t.year(),
                    t.month() as u8,
                    t.day(),
                    t.hour(),
                    t.minute()
                )
            })
            .unwrap_or_default();
        out.push_str(&format!("\n## {}\n\n", e.title));
        out.push_str(&format!(
            "- **When** {when} · **{}**\n- **Zone** {}{}\n- **Build** {}\n",
            fmt_hms(e.duration),
            e.zone.as_deref().unwrap_or("unknown"),
            if e.difficulty > 0 {
                format!(" (d{})", e.difficulty)
            } else {
                String::new()
            },
            if e.build.is_empty() {
                "unknown"
            } else {
                &e.build
            },
        ));
        out.push_str(&format!(
            "- **You** {} damage, {:.0} dps · {} taken · {} deaths\n",
            e.your_damage, e.your_dps, e.your_damage_taken, e.your_deaths
        ));
        if e.kills > 0 || e.loot_count > 0 {
            out.push_str(&format!(
                "- **Result** {} kills, {} items\n",
                e.kills, e.loot_count
            ));
        }

        if !e.mobs.is_empty() {
            out.push_str("\n### What was fought\n\n| Creature | Killed | Damage into it | Its output | Loot |\n|---|--:|--:|--:|--:|\n");
            for m in &e.mobs {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} |\n",
                    m.name, m.kills, m.damage_done_to_it, m.damage_it_did, m.loot
                ));
            }
        }

        for g in &e.outgoing_groups {
            out.push_str(&format!(
                "\n### {} — {} ({:.0} dps, {:.0}% of your damage)\n\n| Ability | Damage | DPS | Hits | Crits | Max | Avg |\n|---|--:|--:|--:|--:|--:|--:|\n",
                g.group,
                g.damage,
                g.dps,
                g.share * 100.0
            ));
            for a in &g.abilities {
                out.push_str(&format!(
                    "| {} | {} | {:.1} | {} | {} | {} | {:.0} |\n",
                    a.name, a.damage, a.dps, a.hits, a.crits, a.max, a.average
                ));
            }
        }

        if !e.resists.is_empty() {
            out.push_str(
                "\n### Resisted\n\n| Spell | Resisted | Landed | Rate |\n|---|--:|--:|--:|\n",
            );
            for r in &e.resists {
                out.push_str(&format!(
                    "| {} | {} | {} | {} |\n",
                    r.spell,
                    r.resisted,
                    r.landed,
                    if r.resisted + r.landed == 0 {
                        "—".to_string()
                    } else {
                        format!("{:.0}%", r.rate() * 100.0)
                    }
                ));
            }
        }
    }
    out
}

pub(super) fn render_encounters_csv(encs: &[crate::engine::EncounterSummary]) -> String {
    let mut out = String::from(
        "start,title,zone,difficulty,build,duration,your_damage,your_dps,damage_taken,deaths,kills,loot\n",
    );
    for e in encs {
        out.push_str(&format!(
            "{},\"{}\",\"{}\",{},{},{},{},{:.1},{},{},{},{}\n",
            e.start,
            e.title.replace('"', "'"),
            e.zone.as_deref().unwrap_or("").replace('"', "'"),
            e.difficulty,
            e.build,
            e.duration,
            e.your_damage,
            e.your_dps,
            e.your_damage_taken,
            e.your_deaths,
            e.kills,
            e.loot_count
        ));
    }
    out
}

/// Full detail for one fight, including per-actor and per-ability breakdowns.
pub(super) async fn encounter_detail(
    State(s): State<AppState>,
    AxPath(id): AxPath<u64>,
) -> Response {
    let engine = s.engine.locked("engine");
    match engine.encounter(id) {
        Some(e) => Json(serde_json::json!({
            "summary": engine.summarise(e, true),
            "encounter": e,
            "charmed_pets": e.charmed_pets(),
            // Everything that fought for you, summoned pets included. Kept
            // beside `charmed_pets` rather than replacing it: the charm
            // figures — uptime, breaks — are only meaningful for charms.
            "your_pets": e.your_pets(),
            "your_damage_with_pets": e.your_damage_with_pets(),
        }))
        .into_response(),
        None => (StatusCode::NOT_FOUND, "no such encounter").into_response(),
    }
}

/// Every fight of this session merged into one, in the shape of
/// [`encounter_detail`], so the Encounters tab can open it like a fight. Rates
/// are per second of combat; `fights` and `combat_seconds` say what went in.
pub(super) async fn session_detail(State(s): State<AppState>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let (e, summary, fights, combat) = engine.session_merged(false);
    Json(serde_json::json!({
        "summary": summary,
        "charmed_pets": e.charmed_pets(),
        "your_pets": e.your_pets(),
        "your_damage_with_pets": e.your_damage_with_pets(),
        "encounter": e,
        "fights": fights,
        "combat_seconds": combat,
        "session_start": engine.session_start(),
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct IncomingQuery {
    /// Restrict to one fight; omit for every fight.
    pub(super) encounter: Option<u64>,
}

/// What has been hitting you: by mechanism, ability and attacker.
pub(super) async fn incoming(
    State(s): State<AppState>,
    Query(q): Query<IncomingQuery>,
) -> Json<crate::engine::IncomingReport> {
    let engine = s.engine.locked("engine");
    Json(engine.incoming_report(q.encounter))
}

#[derive(Debug, Deserialize)]
pub(super) struct SinceQuery {
    #[serde(default)]
    pub(super) since: Option<u64>,
}

/// The last lines to arrive, for building a rule from something just seen.
///
/// `since` is the highest sequence the client already has, so polling costs
/// nothing when the log is quiet. Live lines only — see the engine.
pub(super) async fn lines(
    State(s): State<AppState>,
    Query(q): Query<SinceQuery>,
) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let lines = engine.lines_since(q.since.unwrap_or(0));
    Json(serde_json::json!({
        "lines": lines,
        "live": engine.is_live(),
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct SearchQuery {
    pub(super) q: String,
    /// `1`: `q` is a regular expression rather than text.
    #[serde(default)]
    pub(super) regex: Option<String>,
    /// `1`: match case exactly.
    #[serde(default)]
    pub(super) case: Option<String>,
    #[serde(default)]
    pub(super) limit: Option<usize>,
    /// Only lines before this one (1-based): the next page back.
    #[serde(default)]
    pub(super) before: Option<u64>,
    /// A log in the same folder, by file name; the followed one when absent.
    #[serde(default)]
    pub(super) log: Option<String>,
}

/// Lines in a log that match, newest first. See [`crate::search`].
pub(super) async fn search(State(s): State<AppState>, Query(q): Query<SearchQuery>) -> Response {
    let on = |v: &Option<String>| v.as_deref() == Some("1");
    if q.q.is_empty() {
        return (StatusCode::BAD_REQUEST, "nothing to search for").into_response();
    }
    let path = match q.log.as_deref().filter(|n| !n.is_empty()) {
        None => s.log_path.clone(),
        Some(name) => {
            let dir = s
                .logs_dir
                .clone()
                .or_else(|| s.log_path.parent().map(|p| p.to_path_buf()));
            match dir.and_then(|d| crate::search::resolve(&d, name)) {
                Some(p) => p,
                None => return (StatusCode::BAD_REQUEST, "not a log name").into_response(),
            }
        }
    };
    let re = match crate::search::pattern(&q.q, on(&q.regex), on(&q.case)) {
        Ok(re) => re,
        Err(e) => {
            return Json(norrlog_api::SearchReply {
                error: Some(e),
                ..Default::default()
            })
            .into_response();
        }
    };
    let limit = q.limit.unwrap_or(200);
    // A file read of up to a few hundred megabytes: off the async runtime.
    match tokio::task::spawn_blocking(move || crate::search::search(&path, &re, limit, q.before))
        .await
    {
        Ok(r) => Json(r).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct ScopeQuery {
    /// "session" (default) or "zone".
    #[serde(default)]
    pub(super) scope: Option<String>,
}

/// Every fight of this session as one meter.
///
/// Served on request rather than carried on the snapshot: it merges every
/// encounter held in memory, and paying that on each publish would put it on
/// the path the overlay and the WebSocket share. The dashboard asks for it
/// only while the scope switch is on it.
pub(super) async fn session(
    State(s): State<AppState>,
    Query(q): Query<ScopeQuery>,
) -> Json<serde_json::Value> {
    let zone_only = q.scope.as_deref() == Some("zone");
    let engine = s.engine.locked("engine");
    let (summary, fights, combat) = engine.session_summary(zone_only);
    Json(serde_json::json!({
        "summary": summary,
        "fights": fights,
        // The denominator behind every rate above, so the UI can state it
        // rather than let it be read as wall-clock time.
        "combat_seconds": combat,
        "session_start": engine.session_start(),
        "zone_only": zone_only,
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct ExportQuery {
    /// "md" (default) or "csv".
    #[serde(default)]
    pub(super) format: Option<String>,
    /// Restrict to one build, e.g. "WAR/DRU/BRD".
    #[serde(default)]
    pub(super) build: Option<String>,
}

/// Raid statistics for writing a build guide.
///
/// Served from the durable store rather than the live engine, so it covers
/// every log file ever parsed rather than just the one being followed — which
/// is the whole point of writing a guide from it.
pub(super) async fn export(State(s): State<AppState>, Query(q): Query<ExportQuery>) -> Response {
    let Some(store) = &s.store else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "history database unavailable",
        )
            .into_response();
    };
    let stats = {
        let st = store.locked("history");
        match st.raid_stats() {
            Ok(v) => v,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        }
    };
    let stats: Vec<_> = match &q.build {
        Some(b) if !b.is_empty() => stats.into_iter().filter(|r| &r.build == b).collect(),
        _ => stats,
    };

    let csv = q.format.as_deref() == Some("csv");
    let body = if csv {
        render_export_csv(&stats)
    } else {
        render_export_markdown(&stats)
    };
    let ctype = if csv { "text/csv" } else { "text/markdown" };
    let name = if csv { "raids.csv" } else { "raids.md" };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, format!("{ctype}; charset=utf-8")),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        body,
    )
        .into_response()
}

/// `1h02m03s`, or `—` when there is no timing to report.
pub(super) fn hms(seconds: f64) -> String {
    if seconds <= 0.0 {
        return "—".to_string();
    }
    let s = seconds.round() as i64;
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}h{m:02}m{sec:02}s")
    } else {
        format!("{m}m{sec:02}s")
    }
}

pub(super) fn render_export_markdown(stats: &[crate::store::RaidStat]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    out.push_str("# Raid history\n\n");
    if stats.is_empty() {
        out.push_str("No boss kills recorded yet.\n");
        return out;
    }

    // Grouped by build, because a guide is written about one loadout.
    let mut builds: Vec<&str> = stats.iter().map(|r| r.build.as_str()).collect();
    builds.sort_unstable();
    builds.dedup();

    for build in builds {
        let rows: Vec<_> = stats.iter().filter(|r| r.build == build).collect();
        let total: u32 = rows.iter().map(|r| r.kills).sum();
        let label = if build.is_empty() {
            "unknown build"
        } else {
            build
        };
        let _ = writeln!(out, "## {label}\n");
        let _ = writeln!(out, "{total} boss kills across {} entries.\n", rows.len());
        out.push_str("| Boss | Diff | Kills | Avg time | Best time | Avg DPS | Best DPS |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
        for r in rows {
            let _ = writeln!(
                out,
                "| {} | d{} | {} | {} | {} | {:.0} | {:.0} |",
                r.boss,
                r.difficulty,
                r.kills,
                hms(r.avg_seconds),
                hms(r.best_seconds as f64),
                r.avg_dps,
                r.best_dps,
            );
        }
        out.push('\n');
    }
    out.push_str(
        "_DPS is your own damage; charmed-pet damage is tracked separately. \
         Timing and DPS averages exclude kills whose fight could not be bounded._\n",
    );
    out
}

pub(super) fn render_export_csv(stats: &[crate::store::RaidStat]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    out.push_str("build,boss,difficulty,kills,avg_seconds,best_seconds,avg_dps,best_dps,first_kill,last_kill\n");
    for r in stats {
        // Boss names contain no commas today, but quoting costs nothing and
        // stops a future one silently shifting every column.
        let _ = writeln!(
            out,
            "\"{}\",\"{}\",{},{},{:.0},{},{:.1},{:.1},{},{}",
            r.build,
            r.boss,
            r.difficulty,
            r.kills,
            r.avg_seconds,
            r.best_seconds,
            r.avg_dps,
            r.best_dps,
            r.first_kill,
            r.last_kill
        );
    }
    out
}

/// Durable history: everything kept across log files.
///
/// Distinct from `/api/lockouts`, which only ever sees the
/// log currently being followed. This is the one that survives a rotation.
pub(super) async fn history(State(s): State<AppState>) -> Json<serde_json::Value> {
    let Some(store) = &s.store else {
        return Json(serde_json::json!({
            "available": false,
            "reason": "history database could not be opened",
        }));
    };
    let st = store.locked("history");
    let kills = st.kills().unwrap_or_default();
    let levels = st.levels().unwrap_or_default();
    let sources = st.sources().unwrap_or_default();
    let (nk, ne, nl) = st.counts().unwrap_or((0, 0, 0));
    Json(serde_json::json!({
        "available": true,
        "kills": kills,
        "levels": levels,
        "sources": sources.iter().map(|(p, seen, bytes)| serde_json::json!({
            "path": p, "last_seen": seen, "bytes": bytes,
        })).collect::<Vec<_>>(),
        "counts": { "kills": nk, "encounters": ne, "levels": nl },
    }))
}

/// Every raid boss kill on file, for the site's leaderboard.
///
/// # Why this is served and not exported to a file
///
/// Because the daemon owns `history.db` and is holding it open in WAL mode.
/// Reading it from another process while this one is appending is the kind of
/// thing that works until it does not, and the failure is a short read rather
/// than an error. Asking the owner is free.
///
/// # Why it is unscoped
///
/// Every other reader here wants the character being followed. This one wants
/// all of them: the leaderboard compares builds, and on this machine four of
/// the nine builds on file belong to a character nobody is playing. Scoping it
/// to the current one would silently publish a leaderboard missing half its
/// history, which is worse than one that is plainly incomplete.
///
/// The boss names are the parser's own. Reconciling them with the bestiary's
/// spelling — `Innoruuk` against `Innoruuk, the Prince of Hate` — happens at
/// the other end, in `eqldb-ingest`, where the bestiary is. A daemon that knew
/// the site's spellings would be a daemon that has to be redeployed when the
/// site renames a creature.
///
///     curl -s localhost:PORT/api/raid-kills > kills.json
///     eqldb-ingest --raid-kills kills.json
pub(super) async fn raid_kills(State(s): State<AppState>) -> Response {
    let Some(store) = &s.store else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "history database unavailable, so there is nothing durable to export",
        )
            .into_response();
    };
    let st = store.locked("history");
    // The same rule a bundle obeys: nothing from the test server or a scratch
    // log reaches the site. See `Store::played_only`.
    let _played = match st.played_only() {
        Ok(g) => g,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let kills = match st.exported_kills() {
        Ok(v) => v,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let scopes = match st.kill_scopes() {
        Ok(v) => v,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    // How many kills could not be placed in a fight. Reported rather than left
    // to be counted at the far end, because this is the side that knows why:
    // the encounter was pruned, or the kill predates the encounter table.
    let orphans = kills.iter().filter(|k| k.enc_start == 0).count();
    Json(serde_json::json!({
        "covers": scopes.iter().map(|(c, sv)| serde_json::json!({
            "character": c, "server": sv,
        })).collect::<Vec<_>>(),
        "kills": kills,
        "orphans": orphans,
    }))
    .into_response()
}
