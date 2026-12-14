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
                    .map(|z| norrlog_core::zone::Zone::parse(z).difficulty)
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
            .map(|z| norrlog_core::zone::Zone::parse(z).difficulty)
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
                    .map(|z| norrlog_core::zone::Zone::parse(z).difficulty)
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
