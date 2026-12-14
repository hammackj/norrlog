//! The recipe book for the game being played.
//!
//! The engine attributes a combine the log does not explain from a recipe
//! book. The books are files in `<config>/recipe-books/<game>/`, all read.
//! They are named to the engine before the first one is made, and read
//! then, so a book added later counts from the next start. EQTraders'
//! listings, which an older `recipes.json` in the config directory was
//! built from, are not read.

use norrlog_core::game::Game;
use norrlog_core::recipe::RecipeBook;
use std::path::PathBuf;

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
