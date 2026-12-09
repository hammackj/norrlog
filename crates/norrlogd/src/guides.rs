//! Step-by-step quest guides, fetched from the item site.
//!
//! The class epics and their like are written as guides for eqldb's quest
//! pages, and the engine ticks them off from the log (`norrlog_core::guide`).
//! It reads them from `<config>/guides/<game>/`: `site/`, kept here from the
//! site's `/api/guides`, and the folder itself for guides put there by hand,
//! which win over the site's copy of the same name. A guide the site has not
//! published yet is not served to the app, so a draft is tried by dropping
//! its file in the folder.
//!
//! Like the recipe books, the files are fetched before the first engine
//! reads them: waited for when there is no copy yet, refreshed in the
//! background otherwise, counting from the next start.

use norrlog_core::game::Game;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a start with no copy of the site's guides waits for them.
const FIRST_FETCH: Duration = Duration::from_secs(5);
/// How long a background refresh may take.
const REFRESH: Duration = Duration::from_secs(30);

/// The site's guides for `game`.
pub fn site_dir(game: Game) -> Option<PathBuf> {
    Some(
        crate::paths::config_dir()?
            .join("guides")
            .join(game.slug())
            .join("site"),
    )
}

/// The guide files the engine will read, as it names them.
pub fn files(game: Game) -> Vec<PathBuf> {
    crate::paths::config_dir()
        .map(|d| norrlog_engine::Engine::guide_files(&d, game))
        .unwrap_or_default()
}

/// Bring the site's guides up to date before the engine starts; see the
/// module's notes. `sites` are tried in order.
pub async fn prepare(game: Game, sites: Vec<String>) {
    if game != Game::EverQuestLegends {
        return;
    }
    let Some(dir) = site_dir(game) else {
        return;
    };
    let have = std::fs::read_dir(&dir).is_ok_and(|mut r| r.next().is_some());
    if have {
        tokio::spawn(async move {
            let _ = tokio::time::timeout(REFRESH, fetch(&sites, &dir)).await;
        });
    } else {
        let _ = tokio::time::timeout(FIRST_FETCH, fetch(&sites, &dir)).await;
    }
}

#[derive(Deserialize)]
struct Index {
    guides: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    slug: String,
    #[serde(default)]
    sha256: Option<String>,
}

/// A slug safe to be a file name: letters, digits and dashes.
fn safe(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 80
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Fetch the first site whose `/api/guides` answers: every guide whose file
/// here differs from the index's digest, and the removal of any the index
/// no longer lists.
async fn fetch(sites: &[String], dir: &Path) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(REFRESH)
        .user_agent(concat!("norrlog/", env!("CARGO_PKG_VERSION")))
        .build()
    else {
        return;
    };
    for site in sites {
        let base = format!("{}/api/guides", site.trim_end_matches('/'));
        let index: Index = match client.get(&base).send().await {
            Ok(r) if r.status().is_success() => match r.json().await {
                Ok(i) => i,
                Err(_) => {
                    eprintln!("[norrlogd] guides: {base} is not a guide index");
                    continue;
                }
            },
            _ => continue,
        };
        let mut kept = Vec::new();
        for e in index.guides.iter().filter(|e| safe(&e.slug)) {
            let path = dir.join(format!("{}.json", e.slug));
            kept.push(path.clone());
            if e.sha256.is_some() && crate::checkpoint::digest(&path) == e.sha256 {
                continue;
            }
            let url = format!("{base}/{}", e.slug);
            let body = match client.get(&url).send().await {
                Ok(r) if r.status().is_success() => match r.text().await {
                    Ok(t) => t,
                    Err(_) => continue,
                },
                _ => continue,
            };
            if let Err(err) = norrlog_core::guide::Guide::parse(&e.slug, &body) {
                eprintln!("[norrlogd] guides: {url} is not a guide: {err}");
                continue;
            }
            if let Err(err) = write(&path, &body) {
                eprintln!("[norrlogd] guides: keeping {}: {err}", path.display());
            }
        }
        // A guide taken off the site goes from here too.
        if let Ok(r) = std::fs::read_dir(dir) {
            for p in r.flatten().map(|e| e.path()) {
                if p.extension().is_some_and(|x| x == "json") && !kept.contains(&p) {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        return;
    }
}

/// The player's ticks: step ids by guide slug, kept in
/// `<config>/guide-ticks.json`. They change what the report says, not what
/// the log is read as, so they are read on every request and are no part of
/// a checkpoint.
fn ticks_file() -> Option<PathBuf> {
    Some(crate::paths::config_dir()?.join("guide-ticks.json"))
}

pub fn ticks() -> HashMap<String, HashSet<String>> {
    ticks_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Tick or untick one step, under a lock so two clicks at once both land.
pub fn set_tick(slug: &str, id: &str, on: bool) -> std::io::Result<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = ticks_file().ok_or_else(|| std::io::Error::other("no config directory"))?;
    let mut all = ticks();
    let steps = all.entry(slug.to_string()).or_default();
    if on {
        steps.insert(id.to_string());
    } else {
        steps.remove(id);
    }
    all.retain(|_, s| !s.is_empty());
    let text = serde_json::to_string_pretty(&all).map_err(std::io::Error::other)?;
    write(&path, &text)
}

/// Write `text` to `path` through a temporary file, so a reader never sees
/// half of it.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_slugs_become_files() {
        assert!(safe("epic-shadow-knight"));
        assert!(safe("cabilis-monk"));
        for bad in ["", "../x", "a/b", "Epic", "a.json", "a b"] {
            assert!(!safe(bad), "{bad}");
        }
    }
}
