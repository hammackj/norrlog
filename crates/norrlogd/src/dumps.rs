//! Where the client's `/outputfile inventory` dumps are.
//!
//! `norrlog_core::inventory` knows the file format. This knows where the
//! files land: the game folder itself, one `<Character>_<server>-Inventory.txt`
//! per character. The bags and achievements pages read them as they are on
//! disk; nothing is accumulated or kept.

use std::path::{Path, PathBuf};

/// The game folder the dumps are found in.
#[derive(Debug, Clone)]
pub struct Dumps {
    game_dir: PathBuf,
}

impl Dumps {
    /// `None` without a game folder: there is nowhere to look.
    pub fn new(game_dir: Option<&Path>) -> Option<Dumps> {
        game_dir.map(|d| Dumps {
            game_dir: d.to_path_buf(),
        })
    }

    /// Every inventory dump in the game folder, sorted by path.
    ///
    /// Found by walking the folder rather than by being told: a list of paths
    /// maintained by hand misses the dumps of a character added later.
    pub fn inventories(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.game_dir) else {
            return Vec::new();
        };
        let mut out: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name().is_some_and(|n| {
                        norrlog_core::inventory::is_inventory(&n.to_string_lossy())
                    })
            })
            .collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_inventory_dumps_in_the_game_folder_are_found() {
        let dir = std::env::temp_dir().join(format!("norrlogd-dumps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("userdata")).unwrap();
        std::fs::write(
            dir.join("Tharn_halas-Inventory.txt"),
            "Location\tName\tID\n",
        )
        .unwrap();
        std::fs::write(dir.join("eqlog_Tharn_halas.txt"), "[Sun] Hello\n").unwrap();
        std::fs::write(dir.join("userdata").join("LF_Tharn_halas.ini"), "1^1^1^X\n").unwrap();
        let found = Dumps::new(Some(&dir)).unwrap().inventories();
        assert_eq!(found, vec![dir.join("Tharn_halas-Inventory.txt")]);
        assert!(Dumps::new(None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
