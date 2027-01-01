//! The slayer achievements, from the client's achievements dumps.

use super::*;

/// `GET /api/slayer`: the followed character's slayer achievements, closest
/// to done first.
///
/// The client writes `/outputfile achievements` per name, as
/// `<Name>_<server>-Achievements.txt` in the game folder. In Legends one
/// character plays under several names, each dumping at its own time, so
/// every alias's dump is read and the larger count of each objective kept.
/// In EverQuest a name is its own character: only its dump is read.
pub(super) async fn slayer(State(s): State<AppState>) -> Json<norrlog_api::SlayerReply> {
    let Some((player, server)) = s
        .log_path
        .to_str()
        .and_then(norrlog_core::Parser::identity_from_filename)
    else {
        return Json(norrlog_api::SlayerReply::default());
    };
    let names = if norrlog_core::game::Game::from_path(&s.log_path)
        == norrlog_core::game::Game::EverQuestLegends
    {
        crate::aliases::names_of(&crate::aliases::load(), &player, &server)
    } else {
        vec![player]
    };
    Json(read_dumps(&s.log_path, &names, &server))
}

/// Every achievements dump of `names` on `server` beside the log's folder
/// (or in it), merged, and the slayer achievements from them.
fn read_dumps(log: &std::path::Path, names: &[String], server: &str) -> norrlog_api::SlayerReply {
    use norrlog_core::achievements;
    let Some(logs) = log.parent() else {
        return norrlog_api::SlayerReply::default();
    };
    let mut found: Vec<(std::time::SystemTime, std::path::PathBuf)> = [logs.parent(), Some(logs)]
        .into_iter()
        .flatten()
        .flat_map(|d| {
            names
                .iter()
                .map(move |n| d.join(achievements::dump_name(n, server)))
        })
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.dedup_by(|a, b| a.1 == b.1);
    let mut all = Vec::new();
    let mut files = Vec::new();
    for (at, path) in found {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        achievements::merge(&mut all, achievements::read(&text));
        files.push(norrlog_api::DumpFile {
            file: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            age_seconds: at.elapsed().ok().map(|d| d.as_secs()),
        });
    }
    norrlog_api::SlayerReply {
        files,
        entries: achievements::slayer(&all),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two names' dumps: the larger count of each wins, and both are named.
    #[test]
    fn every_name_s_dump_is_read_and_merged() {
        let dir = std::env::temp_dir().join(format!("norrlogd-slayer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Logs")).unwrap();
        let log = dir.join("Logs").join("eqlog_Tharn_halas.txt");
        std::fs::write(&log, "").unwrap();
        let dump =
            |n: u32| format!("Slayer: Conquest\r\nI\tOrc Stomp!\r\nI\t\tOrcs.\t{n}/5000\r\n");
        std::fs::write(dir.join("Tharn_halas-Achievements.txt"), dump(700)).unwrap();
        std::fs::write(dir.join("Ossk_halas-Achievements.txt"), dump(900)).unwrap();
        let r = read_dumps(
            &log,
            &["Tharn".into(), "Ossk".into(), "Nobody".into()],
            "halas",
        );
        assert_eq!(r.files.len(), 2);
        assert_eq!(r.entries.len(), 1);
        assert_eq!(r.entries[0].kills_left, 4100);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
