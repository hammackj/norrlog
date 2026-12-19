//! The Plane of Sky quests (EverQuest Legends).

use super::*;

/// `GET /api/sky`: every Sky quest with its progress.
///
/// Three sources, each covering what the others cannot:
/// - the engine: what this log looted, handed in and killed;
/// - the history: turn-ins from every log read, so a count outlives a
///   rotated log;
/// - the character's other logs (an alias's, an older one), whose held
///   counts add to this log's;
/// - the newest `/outputfile inventory` dump of any of the character's
///   names, for what is held but was looted before any log began. A held
///   count is the larger of the logs' and the dump's, as the dump knows
///   nothing of a hand-in after it was written and the logs nothing of what
///   came before.
pub(super) async fn sky(State(s): State<AppState>) -> Json<norrlog_api::SkyReply> {
    let (mut report, mine) = {
        let e = s.engine.locked("engine");
        (e.sky_report(), e.sky_balances())
    };
    if let Some(store) = &s.store {
        if let Ok(stored) = store.locked("history").sky_turnin_counts() {
            Engine::apply_stored_turn_ins(&mut report, &stored);
        }
    }
    // The character's other logs: what reached the bags less what was
    // handed in, over every log, nets one alias's loot against another's
    // hand-in. A count only rises from this log's own.
    let others = super::loot::others(&s);
    if !others.is_empty() {
        let mut net: HashMap<String, (u64, u64)> = HashMap::new();
        for (item, gained, given) in mine.iter().chain(others.iter().flat_map(|x| x.sky.iter())) {
            let e = net.entry(item.clone()).or_default();
            e.0 += u64::from(*gained);
            e.1 += u64::from(*given);
        }
        let held: HashMap<String, u32> = net
            .into_iter()
            .map(|(k, (gained, given))| {
                (
                    k,
                    u32::try_from(gained.saturating_sub(given)).unwrap_or(u32::MAX),
                )
            })
            .collect();
        report.top_up_held(&held);
    }
    let names = s
        .log_path
        .to_str()
        .and_then(norrlog_core::Parser::identity_from_filename)
        .map(|(player, server)| {
            let names = crate::aliases::names_of(&crate::aliases::load(), &player, &server);
            (names, server)
        });
    let inventory = names
        .and_then(|(names, server)| inventory_dump(&s.log_path, &names, &server))
        .map(|(path, held)| {
            let added = report.top_up_held(&held);
            norrlog_api::SkyInventory {
                file: path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                age_seconds: std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|d| d.as_secs()),
                added,
            }
        });
    Json(norrlog_api::SkyReply { report, inventory })
}

/// What the newest inventory dump of any of the followed character's names
/// holds, by [`norrlog_core::items::match_key`]; nothing where there is no
/// dump.
pub(super) fn held_by_character(s: &AppState) -> Option<HashMap<String, u32>> {
    let (player, server) = s
        .log_path
        .to_str()
        .and_then(norrlog_core::Parser::identity_from_filename)?;
    let names = crate::aliases::names_of(&crate::aliases::load(), &player, &server);
    inventory_dump(&s.log_path, &names, &server).map(|(_, held)| held)
}

/// The newest inventory dump of any of `names` on `server`, and what it
/// holds, by [`norrlog_core::items::match_key`]. The client writes one per
/// name into the game folder, the one above `Logs`, as
/// `<Name>_<server>-Inventory.txt`; an alias's bags are its character's, so
/// the newest says the most.
fn inventory_dump(
    log: &std::path::Path,
    names: &[String],
    server: &str,
) -> Option<(std::path::PathBuf, HashMap<String, u32>)> {
    let logs = log.parent()?;
    // The game folder, and the log's own folder for a log kept elsewhere.
    let path = [logs.parent(), Some(logs)]
        .into_iter()
        .flatten()
        .flat_map(|d| {
            names
                .iter()
                .map(move |n| d.join(format!("{n}_{server}-Inventory.txt")))
        })
        .filter_map(|p| {
            let at = std::fs::metadata(&p).ok()?.modified().ok()?;
            p.is_file().then_some((at, p))
        })
        .max_by_key(|(at, _)| *at)?
        .1;
    let text = std::fs::read_to_string(&path).ok()?;
    let rows = norrlog_core::inventory::read_inventory(&text).ok()?;
    let mut held: HashMap<String, u32> = HashMap::new();
    for r in rows {
        let n = held
            .entry(norrlog_core::items::match_key(&r.item))
            .or_default();
        *n = n.saturating_add(r.count);
    }
    Some((path, held))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dump_beside_the_logs_folder_tops_up_what_is_held() {
        let dir = std::env::temp_dir().join(format!("norrlogd-sky-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Logs")).unwrap();
        let log = dir.join("Logs").join("eqlog_Tharn_halas.txt");
        std::fs::write(&log, "").unwrap();
        let e = Engine::new("Tharn".into(), norrlog_core::spell::SpellDb::empty());
        let mut report = e.sky_report();
        let q = report.quests[0].clone();
        let mut dump = String::from("Location\tName\tID\tCount\tSlots\n");
        for i in &q.items {
            dump.push_str(&format!("General1\t{}\t1234\t1\t0\n", i.name));
        }
        std::fs::write(dir.join("Tharn_halas-Inventory.txt"), dump).unwrap();
        let (_, held) =
            inventory_dump(&log, &["Tharn".into()], "halas").expect("the dump is found");
        let added = report.top_up_held(&held);
        let p = report.quests.iter().find(|p| p.name == q.name).unwrap();
        assert!(p.complete, "{:?}", p.items);
        assert!(added >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
