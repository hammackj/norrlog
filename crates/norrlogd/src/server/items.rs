//! Items: what the character carries (from inventory dumps), spell lookups
//! and achievements.

use super::*;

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

/// Items in the dumps, one per name as [`norrlog_core::drops::match_key`] folds it,
/// with every grade held.
pub(super) fn bag_items(dumps: &[(String, String)]) -> Vec<norrlog_api::BagItem> {
    let mut out: std::collections::BTreeMap<String, (String, std::collections::BTreeSet<u32>)> =
        Default::default();
    for (_, text) in dumps {
        let Ok(rows) = norrlog_core::itemids::read_inventory(text) else {
            continue;
        };
        for r in rows {
            let k = norrlog_core::drops::match_key(&r.item);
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

/// One spell, for a tooltip: which classes can cast it and at what level,
/// from the local spell file.
pub(super) async fn spell_lookup(
    State(s): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let name = q.get("name").cloned().unwrap_or_default();
    if name.trim().is_empty() {
        return Json(serde_json::json!({ "name": name, "source": "unknown" })).into_response();
    }

    // What this binary knows by itself, from spells_us.txt.
    let local = {
        let engine = s.engine.locked("engine");
        let db = engine.spell_db();
        let base = norrlog_core::spell::base_spell_name(&name);
        let mut ids = db.candidates_for_name(&name).to_vec();
        if ids.is_empty() {
            ids = db.candidates_for_name(base).to_vec();
        }
        ids.first().and_then(|&i| db.get(i)).map(|sp| {
            serde_json::json!({
                "id": sp.id,
                "name": sp.name,
                "is_charm": sp.is_charm,
                "classes": db.class_levels_for_name(&sp.name),
            })
        })
    };

    let source = if local.is_some() { "local" } else { "unknown" };
    Json(serde_json::json!({
        "name": name,
        "source": source,
        "local": local,
    }))
    .into_response()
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
    // When the dump was written, in the log's clock: the client writes local
    // time with no zone on it, so a file's time is out by the zone. The log
    // file's own time is when its newest line was written, which measures
    // the zone to the quarter hour.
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
