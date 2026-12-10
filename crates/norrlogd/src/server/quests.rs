//! The Plane of Sky and questlines.

use super::*;

/// Plane of Sky quest progress.
/// The zone eqdb files the Plane of Sky under.
pub(super) const SKY_ZONE_SLUG: &str = "the_plane_of_sky";

#[derive(Debug, Deserialize)]
pub(super) struct SkyQuery {
    /// `refresh=1` re-asks the site for the zone record.
    #[serde(default)]
    pub(super) refresh: Option<String>,
}

/// Progress on the step-by-step quest guides: the class epics and their
/// like, with the player's own ticks. See `crate::guides` for where they
/// come from.
pub(super) async fn guides(State(s): State<AppState>) -> Response {
    let ticks = crate::guides::ticks();
    Json(s.engine.locked("engine").guides_ticked(&ticks)).into_response()
}

#[derive(Deserialize)]
pub(super) struct GuideTick {
    slug: String,
    id: String,
    on: bool,
}

/// Tick a guide's step by hand, or take the tick off. A route's step is
/// kept under the step it copies, as its own id changes with the route.
pub(super) async fn guide_tick(State(s): State<AppState>, Json(t): Json<GuideTick>) -> Response {
    let to = s.engine.locked("engine").guide_tick_target(&t.slug, &t.id);
    match crate::guides::set_tick(&to.guide, &to.step, t.on) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => api_error(StatusCode::SERVICE_UNAVAILABLE, e.to_string()),
    }
}

pub(super) async fn sky(State(s): State<AppState>, Query(q): Query<SkyQuery>) -> Response {
    let mut report = { s.engine.locked("engine").sky_report() };
    // History spans every log ever parsed; the tracker only knows this one.
    if let Some(store) = &s.store {
        if let Ok(stored) = store.locked("history").sky_turnin_counts() {
            Engine::apply_stored_turn_ins(&mut report, &stored);
        }
    }
    let force = matches!(q.refresh.as_deref(), Some("1") | Some("true"));
    let site = sky_site_overlay(&s, &report, force).await;

    // Merged rather than nested under a new type: the report is what the page
    // has always read, and the site's account of the same quests rides
    // alongside it as a second opinion rather than replacing anything.
    let mut body = serde_json::to_value(&report).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(o) = body.as_object_mut() {
        o.insert("site".into(), site);
    }
    Json(body).into_response()
}

/// What eqdb says about the Plane of Sky, keyed to line up with our own table.
///
/// # Why an overlay and not a replacement
///
/// The quest table in `skyquest.rs` is hand-transcribed, and the site is
/// assembled from parsed logs. Neither is authoritative over the other, and
/// right now they agree exactly on every quest both know — so the interesting
/// output is not a merged record but the *difference*: which quests the site
/// has yet to hear about, which it marks as still a draft, and any field where
/// the two have drifted apart. The first of those is a list of things worth
/// contributing; the last is the alarm that would fire if either side went
/// wrong.
///
/// Replacing the table outright was considered and rejected: the site has 84
/// of our 95 quests, so taking its list wholesale would silently drop eleven.
pub(super) async fn sky_site_overlay(
    s: &AppState,
    report: &norrlog_core::skyquest::SkyReport,
    force: bool,
) -> serde_json::Value {
    if s.itemdb.off() {
        return serde_json::json!({
            "ok": false,
            "off": true,
            "base": "",
            "error": "eqldb lookups are switched off",
        });
    }
    let Some((zone, age)) = s.itemdb.zone(SKY_ZONE_SLUG, force).await else {
        return serde_json::json!({
            "ok": false,
            "base": s.itemdb.base(),
            "error": "the item site could not be reached, and its Sky record has never been fetched",
        });
    };

    let empty = Vec::new();
    let site_quests = zone
        .get("quests")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    let by_name: HashMap<String, &serde_json::Value> = site_quests
        .iter()
        .filter_map(|q| {
            let n = q.get("name").and_then(|v| v.as_str())?;
            Some((n.trim().to_lowercase(), q))
        })
        .collect();

    let mut quests = serde_json::Map::new();
    let mut missing: Vec<&str> = Vec::new();
    for q in &report.quests {
        let Some(sq) = by_name.get(&q.name.trim().to_lowercase()) else {
            missing.push(&q.name);
            continue;
        };
        let start = sq.get("start").and_then(|v| v.as_str()).unwrap_or("");
        let site_items: Vec<(String, Option<String>)> = sq
            .get("items")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|i| i.as_str())
                    .map(split_site_item)
                    .collect()
            })
            .unwrap_or_default();

        quests.insert(
            q.name.clone(),
            serde_json::json!({
                "verified": sq.get("verified").and_then(|v| v.as_bool()).unwrap_or(false),
                "draft": sq.get("draft").and_then(|v| v.as_bool()).unwrap_or(false),
                "start": start,
                "notes": sq.get("notes").and_then(|v| v.as_str()).unwrap_or(""),
                "updated": sq.get("updated"),
                "contributors": sq.get("contributors"),
                "dialogue": sq.get("dialogue"),
                "items": site_items.iter().map(|(n, src)| serde_json::json!({
                    "name": n, "source": src
                })).collect::<Vec<_>>(),
                "reward": sq.get("reward"),
                "giver": sq.get("giver"),
                "disagrees": sky_disagreements(q, sq, start, &site_items),
            }),
        );
    }

    // What drops here, as the site has actually observed it — but only for the
    // items some quest asks for. The zone record lists everything that has
    // ever dropped in Sky, and a panel about quest requirements has no use for
    // the other hundred-odd.
    let wanted_items: std::collections::HashSet<String> = report
        .quests
        .iter()
        .flat_map(|q| q.items.iter())
        .map(|i| crate::itemdb::match_key(&i.name))
        .collect();
    let mut drops = serde_json::Map::new();
    for d in zone
        .get("drops")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty)
    {
        let Some(item) = d.get("item").and_then(|v| v.as_str()) else {
            continue;
        };
        if !wanted_items.contains(&crate::itemdb::match_key(item)) {
            continue;
        }
        let sources: Vec<serde_json::Value> = d
            .get("sources")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|src| {
                        let npc = src.get("npc").and_then(|v| v.as_str())?;
                        Some(serde_json::json!({
                            "npc": npc,
                            "looted": src.get("looted"),
                            // Named bosses map to an island; trash does not,
                            // and is left unplaced rather than guessed at.
                            "island": island_of_npc(npc),
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        drops.insert(
            item.to_string(),
            serde_json::json!({ "looted": d.get("looted"), "sources": sources }),
        );
    }

    serde_json::json!({
        "ok": true,
        "base": s.itemdb.base(),
        "age_seconds": age,
        "zone": zone.get("name"),
        "count": site_quests.len(),
        "matched": quests.len(),
        // Ours that the site has never heard of — the contribution list.
        "missing": missing,
        "quests": quests,
        "drops": drops,
    })
}

/// Split the site's `"Azure Ring (3-Gorga)"` into name and source note.
///
/// The site writes a requirement as one string with the note in brackets;
/// our table keeps the two apart. Only a trailing bracket counts, so an item
/// whose name contains brackets survives intact.
pub(super) fn split_site_item(s: &str) -> (String, Option<String>) {
    let t = s.trim();
    let Some(body) = t.strip_suffix(')') else {
        return (t.to_string(), None);
    };
    // The matching `(` for that final `)`, not merely the last one in the
    // string: `rfind` picks the wrong bracket the moment a name contains one.
    let Some(open) = body.rfind('(') else {
        return (t.to_string(), None);
    };
    let note = &body[open + 1..];
    let name = body[..open].trim_end();
    // A note is a short aside — an island code, or the word "rune". Anything
    // with a bracket of its own is part of the name, not a note about it.
    if name.is_empty() || note.contains('(') || note.contains(')') {
        return (t.to_string(), None);
    }
    (name.to_string(), Some(note.to_string()))
}

/// The word said to a giver, out of the site's `start` sentence.
///
/// The site writes it as prose — `Hail Torgon Blademaster, then say "skill".`
/// — and the quoted word is the part our table stores as `phrase`.
pub(super) fn site_phrase(start: &str) -> Option<&str> {
    let rest = start.split_once("say \"")?.1;
    rest.split_once('"').map(|(w, _)| w)
}

/// Where our table and the site's record differ, in words.
///
/// Empty today — the two agree on every quest both know — which is exactly why
/// it is worth computing. A transcription that drifts, or a site entry written
/// from a different server's requirements, shows up here rather than silently
/// contradicting whichever source a given panel happened to read.
pub(super) fn sky_disagreements(
    ours: &norrlog_core::skyquest::SkyQuestProgress,
    theirs: &serde_json::Value,
    start: &str,
    site_items: &[(String, Option<String>)],
) -> Vec<String> {
    let mut out = Vec::new();
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());

    if let Some(g) = theirs.get("giver").and_then(|v| v.as_str()) {
        if !same(g, &ours.giver) {
            out.push(format!("giver: ours \"{}\", site \"{g}\"", ours.giver));
        }
    }
    if let Some(r) = theirs.get("reward").and_then(|v| v.as_str()) {
        if !same(r, &ours.reward) {
            out.push(format!("reward: ours \"{}\", site \"{r}\"", ours.reward));
        }
    }
    if let Some(p) = site_phrase(start) {
        if !same(p, &ours.phrase) {
            out.push(format!("phrase: ours \"{}\", site \"{p}\"", ours.phrase));
        }
    }
    // Compared as sets: the site lists the rune among the items and so do we,
    // but neither promises an order.
    let norm = |v: &str| crate::itemdb::match_key(v);
    let ours_items: std::collections::BTreeSet<String> =
        ours.items.iter().map(|i| norm(&i.name)).collect();
    let their_items: std::collections::BTreeSet<String> =
        site_items.iter().map(|(n, _)| norm(n)).collect();
    if !their_items.is_empty() && ours_items != their_items {
        let only_ours: Vec<&str> = ours_items
            .difference(&their_items)
            .map(String::as_str)
            .collect();
        let only_theirs: Vec<&str> = their_items
            .difference(&ours_items)
            .map(String::as_str)
            .collect();
        out.push(format!(
            "items: only ours [{}], only site [{}]",
            only_ours.join(", "),
            only_theirs.join(", ")
        ));
    }
    out
}

/// The island a named belongs to, or `None` for trash and anything unplaced.
pub(super) fn island_of_npc(npc: &str) -> Option<&'static str> {
    norrlog_core::skyquest::SKY_ISLANDS
        .iter()
        .find(|(_, _, bosses)| bosses.iter().any(|b| b.eq_ignore_ascii_case(npc.trim())))
        .map(|(code, _, _)| *code)
}

#[derive(Deserialize)]
pub(super) struct QuestlineQuery {
    #[serde(default)]
    pub(super) id: Option<String>,
}

/// `GET /api/questlines?id=`: a quest line, by default the first, ticked off
/// from the log, the hand ticks and the followed character's inventory dumps.
pub(super) async fn questlines(
    State(s): State<AppState>,
    Query(q): Query<QuestlineQuery>,
) -> Response {
    use norrlog_core::questline;
    let all = questline::shipped();
    let game = s.engine.locked("engine").game();
    let mine = questline::shipped_for(game);
    let Some(line) = q.id.as_deref().map_or(mine.first().copied(), |id| {
        mine.iter().copied().find(|l| l.id == id)
    }) else {
        return api_error(StatusCode::NOT_FOUND, "no such quest line in this game");
    };
    let (evidence, extra) = questline_inputs(&s);
    let report = questline::evaluate(line, all, &evidence, &extra);
    Json(norrlog_api::QuestlineReply {
        questlines: mine
            .iter()
            .map(|l| (l.id.clone(), l.name.clone()))
            .collect(),
        report,
    })
    .into_response()
}

#[derive(Deserialize)]
pub(super) struct HereQuery {
    #[serde(default)]
    pub(super) zone: Option<String>,
}

pub(super) async fn questlines_here(
    State(s): State<AppState>,
    Query(q): Query<HereQuery>,
) -> Response {
    use norrlog_core::questline;
    let (here, game) = {
        let e = s.engine.locked("engine");
        (e.zone_place(), e.game())
    };
    let zone = q.zone.filter(|z| !z.trim().is_empty()).or(here);
    let (evidence, extra) = questline_inputs(&s);
    let items = zone
        .as_deref()
        .map(|z| questline::needs_in(questline::shipped(), game, &evidence, &extra, z))
        .unwrap_or_default();
    Json(norrlog_api::QuestlineHere { zone, items }).into_response()
}

/// The log's evidence, the hand ticks, and what the newest dumps hold.
pub(super) fn questline_inputs(
    s: &AppState,
) -> (
    norrlog_core::questline::Evidence,
    norrlog_core::questline::Extra,
) {
    let (evidence, ticked, newest) = {
        let e = s.engine.locked("engine");
        (
            e.questline_evidence(),
            e.questline_ticks(),
            e.last_timestamp(),
        )
    };
    let mut extra = norrlog_core::questline::Extra {
        ticked,
        ..Default::default()
    };
    let mut evidence = evidence;
    if let Some(ids) = &s.ids {
        extra.recipes = recipe_counts(s, ids);
        if let Some(text) = achievements_dump(s, ids) {
            for a in norrlog_core::questline::completed_in_dump(&text) {
                evidence.on_achievement(a);
            }
            extra.achievements_read = true;
        }
        let (_, read, seen) = my_dumps(s, ids);
        if !read.is_empty() {
            extra.held = Some(bag_counts(&read));
            extra.bags_age_seconds = seen.first().and_then(|b| b.age_seconds);
            // When the dump was written, in the log's clock: the client
            // writes local time with no zone on it, so a file's time is out
            // by the zone. The log file's own time is when its newest line
            // was written, which measures the zone to the quarter hour.
            let unix = |t: std::time::SystemTime| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs() as i64)
            };
            let zone = std::fs::metadata(&s.log_path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(unix)
                .filter(|_| newest > 0)
                .map_or(0, |written| log_zone_offset(newest, written));
            extra.held_at = extra.bags_age_seconds.and_then(|age| {
                let now = unix(std::time::SystemTime::now())?;
                Some(now - age as i64 + zone)
            });
        }
    }
    (evidence, extra)
}

/// Recipes known per tradeskill, from the `<Name>_<server>-<Skill>-Recipes.txt`
/// files `/outputfile recipes` writes beside the inventory dump: an ID and a
/// name a line.
pub(super) fn recipe_counts(
    s: &AppState,
    ids: &Arc<Mutex<crate::dumps::Ids>>,
) -> std::collections::BTreeMap<String, u32> {
    let mut out = std::collections::BTreeMap::new();
    for (dir, prefix) in my_dump_prefixes(s, ids) {
        let Ok(dir) = std::fs::read_dir(dir) else {
            continue;
        };
        for f in dir.flatten() {
            let file = f.file_name().to_string_lossy().into_owned();
            if let Some(skill) = recipe_file_skill(&file, &prefix) {
                let known = std::fs::read_to_string(f.path())
                    .map(|t| t.lines().filter(|l| l.contains('\t')).count() as u32)
                    .unwrap_or(0);
                out.insert(skill.to_string(), known);
            }
        }
    }
    out
}

pub(super) async fn questline_tick(
    State(s): State<AppState>,
    Json(t): Json<norrlog_api::QuestlineTick>,
) -> Response {
    match s.engine.locked("engine").set_questline_tick(&t.line, t.on) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => api_error(StatusCode::SERVICE_UNAVAILABLE, e.to_string()),
    }
}

/// Add or replace one Sky quest, for classes not in the built-in table.
pub(super) async fn define_sky_quest(
    State(s): State<AppState>,
    Json(def): Json<norrlog_core::skyquest::SkyQuestDef>,
) -> Response {
    let saved = s.engine.locked("engine").define_sky_quest(def);
    saved_or_not(saved)
}
