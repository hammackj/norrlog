//! The recipe book for the game being played.
//!
//! The engine attributes a combine the log does not explain from a recipe
//! book. The books are files in `<config>/recipe-books/<game>/`, one per
//! source, all read: an item site's recipes, written here, and whatever
//! else a build adds beside them. They are named to the engine before the
//! first one is made, and read then, so a book written later counts from
//! the next start.
//!
//! The sources are recipes seen in the game. For Legends that is eqldb's
//! `/api/recipes`. EverQuest's site, eqdb, does not list its recipes yet.
//! EQTraders' listings, which an older `recipes.json` in the config
//! directory was built from, are not read.

use norrlog_core::game::Game;
use norrlog_core::recipe::RecipeBook;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a start with no copy of the site's book waits for one.
const FIRST_FETCH: Duration = Duration::from_secs(5);
/// How long a background refresh may take.
const REFRESH: Duration = Duration::from_secs(30);
/// The site's book, in the game's folder.
const SITE_BOOK: &str = "site.json";

/// The folder of `game`'s books.
pub fn dir(game: Game) -> Option<PathBuf> {
    Some(
        crate::paths::config_dir()?
            .join("recipe-books")
            .join(game.slug()),
    )
}

/// Name every book in `game`'s folder to the engine, in name order.
/// Returns them.
pub fn load(game: Game) -> Vec<PathBuf> {
    let Some(dir) = dir(game) else {
        return Vec::new();
    };
    let mut books: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect()
        })
        .unwrap_or_default();
    books.sort();
    for b in &books {
        RecipeBook::use_file(b.clone());
    }
    books
}

/// Bring the site's book up to date before the engine starts: waiting for
/// it when there is no copy yet, otherwise refreshing it in the background
/// for the next start. `sites` are tried in order.
pub async fn prepare(game: Game, sites: Vec<String>) {
    if game != Game::EverQuestLegends {
        return;
    }
    let Some(path) = dir(game).map(|d| d.join(SITE_BOOK)) else {
        return;
    };
    if path.is_file() {
        tokio::spawn(async move {
            let _ = tokio::time::timeout(REFRESH, fetch(&sites, game, &path)).await;
        });
    } else {
        let _ = tokio::time::timeout(FIRST_FETCH, fetch(&sites, game, &path)).await;
    }
}

/// Fetch the first site's `/api/recipes` that answers, and keep it as
/// `game`'s book at `path`.
async fn fetch(sites: &[String], game: Game, path: &Path) {
    let client = match reqwest::Client::builder()
        .timeout(REFRESH)
        .user_agent(concat!("norrlog/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(c) => c,
        Err(_) => return,
    };
    for site in sites {
        let url = format!("{}/api/recipes", site.trim_end_matches('/'));
        let body = match client.get(&url).send().await {
            Ok(r) if r.status().is_success() => match r.text().await {
                Ok(t) => t,
                Err(_) => continue,
            },
            _ => continue,
        };
        match book_from(&body, game) {
            Some(book) => {
                if let Err(e) = write(path, &book) {
                    eprintln!("[norrlogd] recipes: keeping {}: {e}", path.display());
                }
                return;
            }
            None => eprintln!("[norrlogd] recipes: {url} is not a recipe list"),
        }
    }
}

/// A site's recipe list as a book for `game`: each recipe tagged with the
/// game, since the site's list is of its own game and does not say.
/// `None` for anything the engine could not read.
fn book_from(body: &str, game: Game) -> Option<String> {
    let mut v: serde_json::Value = serde_json::from_str(body).ok()?;
    let recipes = v.get_mut("recipes")?.as_array_mut()?;
    for r in recipes.iter_mut() {
        r.as_object_mut()?
            .insert("game".into(), serde_json::Value::from(game.slug()));
    }
    let book = serde_json::json!({
        "note": "Recipes the item site lists for this game, kept by norrlogd.",
        "recipes": recipes,
    });
    let text = serde_json::to_string_pretty(&book).ok()?;
    RecipeBook::parse(&text).ok()?;
    Some(text)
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
    fn a_site_list_becomes_a_book_of_its_game() {
        let body = r#"{"recipes": [{"product": "Potion of Lesser Cohesion",
            "skill": "Alchemy", "trivial": 17, "yields": null,
            "containers": ["Medicine Bag"], "components_known": true,
            "source": "stated",
            "components": [{"item": "Fenugreek", "qty": 1, "vendor": false}]}]}"#;
        let book = book_from(body, Game::EverQuestLegends).unwrap();
        let b = RecipeBook::parse(&book).unwrap();
        assert_eq!(b.recipes[0].game, Game::EverQuestLegends);
        assert_eq!(b.skill_for("Potion of Lesser Cohesion"), Some("Alchemy"));
    }

    #[test]
    fn anything_else_is_not_kept() {
        for body in [
            "<html>",
            r#"{"error": "not on file"}"#,
            r#"{"recipes": [1]}"#,
        ] {
            assert!(book_from(body, Game::EverQuestLegends).is_none(), "{body}");
        }
    }
}
