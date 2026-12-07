//! Items: what the character carries (from inventory dumps), item and spell
//! lookups, briefs and icons, achievements.

use super::*;

/// The item-id record, whole.
///
/// Served rather than left as a file for other programs to find, because a
/// file is a path every reader has to be told and this daemon is already the
/// thing that knows where the record lives. The capture tree reads it to
/// decide which items still want photographing; `eqldb-export` reads it into
/// the bundle.
///
/// Whole rather than paged: it is a couple of thousand rows and every caller
/// so far wants all of them.
pub(super) async fn item_ids(State(state): State<AppState>) -> impl IntoResponse {
    let Some(ids) = &state.ids else {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "no item-id record: this daemon has no config directory to keep one in"
            })),
        )
            .into_response();
    };
    let guard = ids.locked("item ids");
    Json(serde_json::json!({
        "path": guard.path().to_string_lossy(),
        "registry": guard.registry(),
    }))
    .into_response()
}

// An earlier draft let a carried item answer to the other names its id has been
// written under, on the reasoning that the site might use a different spelling.
// It is wrong here, and the real data said so: `also_known_as` conflates a
// rename, which is the same item, with an item's Exaltation augment, which
// shares its number and is a *different* item. This machine carries
// `Brell's Girdle` at +3 and +5 and a `Brell's Girdle (Exaltation)` at 0;
// pooling those grades claimed an ungraded girdle was in the bag and unblocked
// it, when photographing the augment yields a reading of the augment. It moved
// 9 items out of `blocked` that belong there. Nothing in the registry tells the
// two kinds of alias apart, so names are matched as `match_key` folds them ---
// case, the `+N` grade, and whitespace, which is every difference actually
// observed between what the client writes and what the site stores.
//
// `match_key` does not fold the backtick into the apostrophe and does not need
// to: the site stores an item under the client's own spelling, so both sides
// write the same character. Measured against the live wanted list and four
// dumps -- 14 backtick names on each side -- folding it gains 0 matches of 156.

/// The inventory dumps of the character this daemon follows: who that is,
/// each file's text, and each file's age.
///
/// Whose bags: the client writes one dump per character and this daemon
/// follows one log, so "in your bags" means the character on that log and not
/// every character who has ever typed the command. A player on Tharn was
/// offered things sitting in Mirela's bags 44 hours ago --- not
/// a prompt but a trip to the bank and a character select.
///
/// Read from the files rather than the id record, which remembers every id
/// ever seen. Sorted newest first.
pub(super) fn my_dumps(state: &AppState, ids: &Arc<Mutex<crate::dumps::Ids>>) -> MyDumps {
    let me: Option<(String, String)> = state.store.as_ref().and_then(|st| {
        let st = st.lock().ok()?;
        let (c, sv) = st.identity();
        (!c.is_empty() && !sv.is_empty()).then(|| (c.to_string(), sv.to_string()))
    });
    let guard = ids.locked("item ids");
    let mut read = Vec::new();
    let mut seen = Vec::new();
    for (path, kind) in guard.sources() {
        if kind != norrlog_core::itemids::Source::Inventory {
            continue;
        }
        let file = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !mine(&file, me.as_ref()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let age = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs());
        seen.push(norrlog_api::BagSource {
            file: file.clone(),
            age_seconds: age,
        });
        read.push((file, text));
    }
    seen.sort_by_key(|b| b.age_seconds.unwrap_or(u64::MAX));
    (me, read, seen)
}

/// Items in the dumps, one per name as [`crate::itemdb::match_key`] folds it,
/// with every grade held.
pub(super) fn bag_items(dumps: &[(String, String)]) -> Vec<norrlog_api::BagItem> {
    let mut out: std::collections::BTreeMap<String, (String, std::collections::BTreeSet<u32>)> =
        Default::default();
    for (_, text) in dumps {
        let Ok(rows) = norrlog_core::itemids::read_inventory(text) else {
            continue;
        };
        for r in rows {
            let k = crate::itemdb::match_key(&r.item);
            if k.is_empty() {
                continue;
            }
            let name = norrlog_core::drops::split_grade(&r.item)
                .0
                .trim()
                .to_string();
            out.entry(k)
                .or_insert_with(|| (name, Default::default()))
                .1
                .insert(r.grade);
        }
    }
    out.into_iter()
        .map(|(key, (name, grades))| norrlog_api::BagItem {
            name,
            key,
            grades: grades.into_iter().collect(),
        })
        .collect()
}

/// Is this dump the bags of the character the daemon is following?
///
/// Both halves have to be known before a file is refused. The daemon learns
/// who it is from the log's filename and whose a dump is from the dump's, and
/// either can be missing --- a renamed file parses to nothing, and a daemon
/// started on a log with no identity in its name knows nobody. Refusing on a
/// half-known answer would empty the list for a reason invisible from the
/// outside, so an unknown on either side lets the file through and the answer
/// says which case it is in.
pub(super) fn mine(file: &str, me: Option<&(String, String)>) -> bool {
    let (Some(me), Some(whose)) = (me, norrlog_core::itemids::who(file)) else {
        return true;
    };
    &whose == me
}

/// The item database: recipes, drop sources, prices and combine counts, one
/// record per item, tagged with the game the observations came from.
///
/// This is the export a reference site would consume. Curated fields (recipes,
/// tools) and observed fields (drops, prices, combines) are kept in separate
/// keys so a reader can always tell which is which.
pub(super) async fn items(State(s): State<AppState>) -> Json<crate::engine::ItemDatabase> {
    let mut db = { s.engine.locked("engine").item_database() };

    // Everything on file, not only what this log happens to contain — the
    // point of collecting is that it accumulates. Rows for other games are
    // left out rather than pooled: the same creature need not drop the same
    // things in both.
    if let Some(store) = &s.store {
        if let Ok(st) = store.lock() {
            let kills: std::collections::HashMap<String, u64> = st
                .all_kills()
                .unwrap_or_default()
                .into_iter()
                .filter(|(g, _, _)| *g == db.game.slug())
                .map(|(_, npc, n)| (npc.to_lowercase(), n))
                .collect();
            if let Ok(rows) = st.all_drops() {
                for row in rows {
                    if row.game != db.game.slug() {
                        continue;
                    }
                    let item = row.item;
                    let sighting = norrlog_core::drops::DropSighting {
                        kills: kills.get(&row.npc.to_lowercase()).copied().unwrap_or(0),
                        npc: row.npc,
                        zones: row.zones,
                        looted: row.looted,
                        left: row.left,
                        quantity: row.quantity,
                        // The stored table never recorded which grades were
                        // seen, only the counts, so history cannot supply a
                        // breakdown. Empty says that; a fabricated all-grade-0
                        // row would claim every historical drop was ungraded.
                        grades: Vec::new(),
                        // Same reasoning, and the same shape of answer: the
                        // stored table holds one count and a set of zone
                        // names, so it cannot say how many came from where.
                        // Empty is "not recorded", which is true of every
                        // row written before drops carried a place.
                        places: Vec::new(),
                        first_seen: row.first_seen,
                        last_seen: row.last_seen,
                    };
                    match db
                        .items
                        .iter_mut()
                        .find(|e| e.item.eq_ignore_ascii_case(&item))
                    {
                        Some(e) => {
                            // The stored row already includes this log's own
                            // contribution, flushed earlier, so it replaces
                            // rather than adds to what the engine reported.
                            match e
                                .dropped_by
                                .iter_mut()
                                .find(|d| d.npc.eq_ignore_ascii_case(&sighting.npc))
                            {
                                Some(d) if d.looted + d.left >= sighting.looted + sighting.left => {
                                }
                                Some(d) => *d = sighting,
                                None => e.dropped_by.push(sighting),
                            }
                        }
                        None => db.items.push(crate::engine::ItemEntry {
                            item,
                            game: db.game,
                            dropped_by: vec![sighting],
                            ..Default::default()
                        }),
                    }
                }
            }
            // Merchants on file, same treatment as drops: the stored row
            // already contains this log's contribution, so it replaces rather
            // than adds to what the engine reported.
            if let Ok(rows) = st.all_vendors() {
                for (game, item, merchant, zone, unit_copper, bought, quoted, last_bought) in rows {
                    if game != db.game.slug() {
                        continue;
                    }
                    let vendor = norrlog_core::tradeskill::VendorPrice {
                        merchant,
                        zone: Some(zone).filter(|z| !z.is_empty()),
                        unit_copper,
                        bought,
                        quoted,
                        last_bought,
                    };
                    match db
                        .items
                        .iter_mut()
                        .find(|e| e.item.eq_ignore_ascii_case(&item))
                    {
                        Some(e) => match e
                            .sold_by
                            .iter_mut()
                            .find(|v| v.merchant.eq_ignore_ascii_case(&vendor.merchant))
                        {
                            Some(v) if v.bought >= vendor.bought => {}
                            Some(v) => *v = vendor,
                            None => e.sold_by.push(vendor),
                        },
                        None => db.items.push(crate::engine::ItemEntry {
                            item,
                            game: db.game,
                            merchant_copper: Some(vendor.unit_copper),
                            bought: vendor.bought,
                            sold_by: vec![vendor],
                            ..Default::default()
                        }),
                    }
                }
            }
            db.kills = kills.into_iter().collect();
        }
    }
    for e in &mut db.items {
        e.sold_by.sort_by_key(|v| std::cmp::Reverse(v.unit_copper));
    }
    for e in &mut db.items {
        e.dropped_by.sort_by_key(|d| std::cmp::Reverse(d.looted));
    }
    db.items.sort_by_key(|e| e.item.to_lowercase());
    db.kills.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Json(db)
}

/// How many item lookups may be in flight at once.
///
/// The site is a small program on somebody's server, and a page listing two
/// hundred items would otherwise open two hundred connections to it at once.
/// Eight keeps a cold fetch of the whole Plane of Sky item set to a few
/// seconds without behaving like a load test.
pub(super) const BRIEF_CONCURRENCY: usize = 8;

/// The most names one request may ask about, so a caller cannot turn a single
/// URL into an unbounded fan-out. The renderer chunks past this.
pub(super) const BRIEF_MAX: usize = 150;

#[derive(Debug, Deserialize)]
pub(super) struct BriefQuery {
    /// Item names, `|`-separated. Not commas: item names contain those, and
    /// `|` appears in none of them.
    pub(super) names: Option<String>,
}

/// Icons and site links for a batch of items, in one request.
///
/// # Why a batch
///
/// A list of quest requirements wants an icon per row, and eqdb answers about
/// one item at a time. Asking from the renderer would be one request per row
/// with the window's own connection limit in the way; asking here means the
/// lookups share this process's cache — already warm for anything hovered —
/// and run a few at a time against the site.
///
/// The reply is deliberately thin. Everything needed to draw a row and link it
/// is here, and nothing else: the full record is a hover away.
pub(super) async fn item_brief(State(s): State<AppState>, Query(q): Query<BriefQuery>) -> Response {
    let names: Vec<String> = q
        .names
        .unwrap_or_default()
        .split('|')
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .take(BRIEF_MAX)
        .collect();

    let mut out = serde_json::Map::new();
    for chunk in names.chunks(BRIEF_CONCURRENCY) {
        let mut set = tokio::task::JoinSet::new();
        for name in chunk {
            let db = s.itemdb.clone();
            let name = name.clone();
            set.spawn(async move {
                // Graded drops are the same item; the site only knows the
                // ungraded name.
                let base = norrlog_core::drops::canonical_item(&name).to_string();
                let found = db.item(&base).await;
                (name, base, found)
            });
        }
        while let Some(Ok((name, base, found))) = set.join_next().await {
            let m = found
                .as_ref()
                .and_then(|v| v.get("matches"))
                .and_then(|v| v.as_array())
                .and_then(|a| a.first());
            out.insert(
                name,
                serde_json::json!({
                    "on_site": m.is_some(),
                    // The slug the site files it under, by that site's own
                    // rule: the card links to the page with it. Derived
                    // rather than read back: `/api/item` echoes the name it
                    // was asked for.
                    "slug": s.itemdb.slug_for(&base),
                    "icon": m.and_then(|m| m.get("icon")).filter(|i| !i.is_null()),
                }),
            );
        }
    }

    Json(serde_json::json!({
        "ok": true,
        "base": s.itemdb.base(),
        "count": out.len(),
        "items": out,
    }))
    .into_response()
}

/// Item reference data: name, stats, icon and a link back to the wiki.
///
/// Served as one map rather than folded into the Sky payload, so rewards and
/// quest items share a single lookup and the quest response stays about
/// progress.
/// One item, for a tooltip.
///
/// Answers from eqdb when it can (the bundled data behind it is empty now;
/// see [`WIKI_ITEMS`]), and says which in `source` — a tooltip drawn from a file inside this binary and
/// one drawn from the live site are not the same claim, and the panel should
/// be able to say so.
///
/// Always 200. A name nothing knows about is a normal outcome, not an error:
/// the client writes plenty of item names no reference has ever heard of.
pub(super) async fn item_lookup(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let raw = q.get("name").cloned().unwrap_or_default();
    // Graded drops are the same item; the tracker already folds them and the
    // site only knows the ungraded name.
    let name = norrlog_core::drops::canonical_item(&raw).to_string();

    let live = s.itemdb.item(&name).await;
    // The bundled entry rides along even on a hit. The two sources do not
    // cover the same ground: eqdb knows where an item drops and what it is
    // used in, while the shipped data has an icon for items eqdb has none for
    // yet. Handing both over lets the tooltip prefer the live answer field by
    // field without this endpoint deciding which fields matter.
    let bundled: Option<serde_json::Value> = serde_json::from_str::<serde_json::Value>(WIKI_ITEMS)
        .ok()
        .and_then(|m| m.get(name.to_lowercase()).cloned());
    let source = match (&live, &bundled) {
        (Some(_), _) => "eqdb",
        (None, Some(_)) => "bundled",
        (None, None) => "unknown",
    };
    Json(serde_json::json!({
        "name": name,
        "source": source,
        "base": s.itemdb.base(),
        "eqdb": live,
        "wiki": bundled,
    }))
    .into_response()
}

/// One spell, for a tooltip.
///
/// The name is resolved against the local spell file first so the site can be
/// asked by id: ranks share a display name, and "Puma Maw II" and "Puma Maw
/// III" are one word to a text search but different spells to a player reading
/// a tooltip. Only when the file cannot place the name does this fall back to
/// asking by name.
///
/// The local file answers on its own too — which classes can cast it and at
/// what level — so a tooltip still has something to show when the site is
/// unreachable.
pub(super) async fn spell_lookup(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let name = q.get("name").cloned().unwrap_or_default();
    if name.trim().is_empty() {
        return Json(serde_json::json!({ "name": name, "source": "unknown" })).into_response();
    }

    // What this binary knows by itself, from spells_us.txt.
    let (id, local) = {
        let engine = s.engine.locked("engine");
        let db = engine.spell_db();
        let base = norrlog_core::spell::base_spell_name(&name);
        let mut ids = db.candidates_for_name(&name).to_vec();
        if ids.is_empty() {
            ids = db.candidates_for_name(base).to_vec();
        }
        let first = ids.first().copied();
        let local = first.and_then(|i| db.get(i)).map(|sp| {
            serde_json::json!({
                "id": sp.id,
                "name": sp.name,
                "is_charm": sp.is_charm,
                "classes": db.class_levels_for_name(&sp.name),
            })
        });
        (first, local)
    };

    let live = s.itemdb.spell(id, &name).await;
    let source = match (&live, &local) {
        (Some(_), _) => "eqdb",
        (None, Some(_)) => "local",
        (None, None) => "unknown",
    };
    Json(serde_json::json!({
        "name": name,
        "source": source,
        "base": s.itemdb.base(),
        "eqdb": live,
        "local": local,
    }))
    .into_response()
}

/// An item icon sheet, fetched from the companion site and passed through.
///
/// Exists so the window's content-security policy names this daemon and
/// nothing else. The site is moving from localhost to a public domain, and a
/// policy that lists origins would need editing — and a rebuild — every time
/// that changed.
pub(super) async fn item_icon(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let path = q.get("path").cloned().unwrap_or_default();
    match s.itemdb.icon(&path).await {
        Some((content_type, bytes)) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                // The sheets are static and the daemon caches them anyway;
                // this stops the window re-asking as panels redraw.
                (header::CACHE_CONTROL, "public, max-age=3600".to_string()),
            ],
            bytes,
        )
            .into_response(),
        // A missing icon is not an error worth a red line in the console: the
        // card simply renders without one.
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// This character's `<Name>_<server>-Achievements.txt`, from beside its
/// inventory dump.
pub(super) fn achievements_dump(
    s: &AppState,
    ids: &Arc<Mutex<crate::dumps::Ids>>,
) -> Option<String> {
    achievements_dump_file(s, ids).and_then(|p| std::fs::read_to_string(p).ok())
}

pub(super) fn achievements_dump_file(
    s: &AppState,
    ids: &Arc<Mutex<crate::dumps::Ids>>,
) -> Option<std::path::PathBuf> {
    my_dump_prefixes(s, ids)
        .into_iter()
        .map(|(dir, prefix)| dir.join(format!("{prefix}-Achievements.txt")))
        .find(|p| p.is_file())
}

/// Every achievement in this character's dump, and the named kills since.
pub(super) async fn achievements(
    State(s): State<AppState>,
) -> Json<norrlog_api::AchievementsReply> {
    let Some(file) = s
        .ids
        .as_ref()
        .and_then(|ids| achievements_dump_file(&s, ids))
    else {
        return Json(Default::default());
    };
    let Ok(text) = std::fs::read_to_string(&file) else {
        return Json(Default::default());
    };
    let unix = |t: std::time::SystemTime| {
        t.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs() as i64)
    };
    let written = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(unix);
    let now = unix(std::time::SystemTime::now()).unwrap_or(0);
    let mut categories = norrlog_core::achievements::parse(&text);
    // The dump's time in the log's clock, as for the inventory dump: see
    // `questline_inputs`.
    let killed: std::collections::HashSet<String> = {
        let e = s.engine.locked("engine");
        let newest = e.last_timestamp();
        let zone = std::fs::metadata(&s.log_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(unix)
            .filter(|_| newest > 0)
            .map_or(0, |w| log_zone_offset(newest, w));
        match written {
            Some(w) => e.killed_since(w + zone),
            None => Default::default(),
        }
    };
    let killed_since = norrlog_core::achievements::mark_kills(&mut categories, &killed);
    Json(norrlog_api::AchievementsReply {
        read: true,
        age_seconds: written.map(|w| (now - w).max(0) as u64),
        killed_since,
        categories,
    })
}

/// Where this character's inventory dumps are, and the `<Name>_<server>`
/// their sibling dumps (recipes, achievements) are named with.
pub(super) fn my_dump_prefixes(
    s: &AppState,
    ids: &Arc<Mutex<crate::dumps::Ids>>,
) -> Vec<(std::path::PathBuf, String)> {
    let dumps: Vec<std::path::PathBuf> = ids
        .locked("item ids")
        .sources()
        .into_iter()
        .filter(|(_, kind)| *kind == norrlog_core::itemids::Source::Inventory)
        .map(|(p, _)| p)
        .collect();
    let me: Option<(String, String)> = s.store.as_ref().and_then(|st| {
        let st = st.lock().ok()?;
        let (c, sv) = st.identity();
        (!c.is_empty() && !sv.is_empty()).then(|| (c.to_string(), sv.to_string()))
    });
    dumps
        .into_iter()
        .filter_map(|dump| {
            let name = dump.file_name()?.to_string_lossy().into_owned();
            if !mine(&name, me.as_ref()) {
                return None;
            }
            let prefix = name.strip_suffix("-Inventory.txt")?.to_string();
            Some((dump.parent()?.to_path_buf(), prefix))
        })
        .collect()
}

/// The skill a recipe dump is for, if `file` is one of `prefix`'s.
pub(super) fn recipe_file_skill<'a>(file: &'a str, prefix: &str) -> Option<&'a str> {
    file.strip_prefix(prefix)?
        .strip_prefix('-')?
        .strip_suffix("-Recipes.txt")
        .filter(|s| !s.is_empty())
}

/// How many of each item the dumps hold, bank included, by
/// [`norrlog_core::questline::item_key`].
pub(super) fn bag_counts(dumps: &[(String, String)]) -> std::collections::HashMap<String, u64> {
    let mut out = std::collections::HashMap::new();
    for (_, text) in dumps {
        let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
        let header: Vec<&str> = lines
            .next()
            .map(|h| h.split('\t').map(str::trim).collect())
            .unwrap_or_default();
        let col = |want: &str| header.iter().position(|h| h.eq_ignore_ascii_case(want));
        let (Some(name_at), Some(count_at)) = (col("Name"), col("Count")) else {
            continue;
        };
        for line in lines {
            let cells: Vec<&str> = line.split('\t').collect();
            let Some(name) = cells.get(name_at) else {
                continue;
            };
            // The Equipment section writes Name and ID and no Count: one
            // each. It holds the maxed tradeskill trophies, among others.
            let n: u64 = match cells.get(count_at) {
                Some(c) => c.trim().parse().unwrap_or(0),
                None => 1,
            };
            let name = name.trim();
            if n == 0 || name.is_empty() || name.eq_ignore_ascii_case("empty") {
                continue;
            }
            *out.entry(norrlog_core::questline::item_key(name))
                .or_default() += n;
        }
    }
    out
}

#[derive(Deserialize)]
pub(super) struct PickupsQuery {
    pub(super) since: Option<i64>,
}

/// `GET /api/pickups?since=<log ts>`: what you picked up, one row per item.
///
/// `since` is in the log's clock; without it, the last hour before the
/// engine's `now`. Graded copies are left out, as `recent_pickups` explains.
pub(super) async fn api_pickups(
    State(s): State<AppState>,
    Query(q): Query<PickupsQuery>,
) -> Json<norrlog_api::Pickups> {
    let engine = s.engine.locked("engine");
    let since = q.since.unwrap_or_else(|| engine.now() - 3600);
    let pickups = engine
        .recent_pickups(since)
        .into_iter()
        .map(|p| norrlog_api::Pickup {
            item: p.item,
            at: p.at,
            count: p.count,
            source: p.source,
            held: p.held,
            zone: p.zone,
        })
        .collect();
    Json(norrlog_api::Pickups { since, pickups })
}

/// `GET /api/bags`: what the followed character's inventory dumps hold.
pub(super) async fn api_bags(State(s): State<AppState>) -> Response {
    let Some(ids) = &s.ids else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "no item-id record: this daemon has no config directory to keep one in",
        );
    };
    let (me, read, sources) = my_dumps(&s, ids);
    let (character, server) = me.unwrap_or_default();
    Json(norrlog_api::Bags {
        character,
        server,
        sources,
        items: bag_items(&read),
    })
    .into_response()
}
