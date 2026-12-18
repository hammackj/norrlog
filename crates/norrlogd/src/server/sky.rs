//! The Plane of Sky quests (EverQuest Legends).

use super::*;

/// `GET /api/sky`: every Sky quest with its progress.
///
/// Three sources, each covering what the others cannot:
/// - the engine: what this log looted, handed in and killed;
/// - the history: turn-ins from every log read, so a count outlives a
///   rotated log;
/// - the followed character's `/outputfile inventory` dump, for what is held
///   but was looted before the log began. A held count is the larger of the
///   log's and the dump's, as the dump knows nothing of a hand-in after it
///   was written and the log nothing of what came before it.
pub(super) async fn sky(State(s): State<AppState>) -> Json<norrlog_api::SkyReply> {
    let mut report = { s.engine.locked("engine").sky_report() };
    if let Some(store) = &s.store {
        if let Ok(stored) = store.locked("history").sky_turnin_counts() {
            Engine::apply_stored_turn_ins(&mut report, &stored);
        }
    }
    let inventory = inventory_dump(&s.log_path).map(|(path, held)| {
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

/// The followed character's inventory dump and what it holds, by
/// [`norrlog_core::items::match_key`]. The client writes it into the game
/// folder, the one above `Logs`, as `<Character>_<server>-Inventory.txt`.
fn inventory_dump(log: &std::path::Path) -> Option<(std::path::PathBuf, HashMap<String, u32>)> {
    let stem = log.file_stem()?.to_str()?;
    let who = stem.strip_prefix("eqlog_")?;
    let logs = log.parent()?;
    let name = format!("{who}-Inventory.txt");
    // The game folder, and the log's own folder for a log kept elsewhere.
    let path = [logs.parent(), Some(logs)]
        .into_iter()
        .flatten()
        .map(|d| d.join(&name))
        .find(|p| p.is_file())?;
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
        let (_, held) = inventory_dump(&log).expect("the dump is found");
        let added = report.top_up_held(&held);
        let p = report.quests.iter().find(|p| p.name == q.name).unwrap();
        assert!(p.complete, "{:?}", p.items);
        assert!(added >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
