//! EverQuest Legends aliases: one character playing under several names.
//!
//! Each name writes its own log, `eqlog_<Name>_<server>.txt`, and nothing in
//! a log says two names are one character, so the player says so, in
//! `aliases.json` in the config folder:
//!
//! ```json
//! [{ "server": "freeport", "name": "Tharn", "aliases": ["Brisa", "Oskel"] }]
//! ```
//!
//! Every log of an alias is then filed under the character's name: its
//! fights, class levels, Sky turn-ins, loot and coin. Read when the daemon
//! starts; a change applies from the next start.

use serde::{Deserialize, Serialize};

/// One character and the other names it plays under, on one server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alias {
    pub server: String,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

const FILE: &str = "aliases.json";

/// What `aliases.json` says, or nothing where there is none or it does not
/// read (said why).
pub fn load() -> Vec<Alias> {
    let Some(path) = crate::paths::config_file(FILE) else {
        return Vec::new();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!(
                "[norrlogd] {} does not read ({e}); no aliases",
                path.display()
            );
            Vec::new()
        }),
        Err(_) => Vec::new(),
    }
}

/// Write `aliases.json`, empty entries left out.
pub fn save(list: &[Alias]) -> anyhow::Result<()> {
    let path = crate::paths::config_file(FILE)
        .ok_or_else(|| anyhow::anyhow!("no config folder to save {FILE} in"))?;
    let kept: Vec<Alias> = list
        .iter()
        .map(|a| Alias {
            server: a.server.trim().to_string(),
            name: a.name.trim().to_string(),
            aliases: a
                .aliases
                .iter()
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(a.name.trim()))
                .collect(),
        })
        .filter(|a| !a.name.is_empty() && !a.server.is_empty() && !a.aliases.is_empty())
        .collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&kept)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// The character `player` on `server` is: its main name where it is an
/// alias, else itself. Names match whatever their case.
pub fn main_name(list: &[Alias], player: &str, server: &str) -> String {
    list.iter()
        .find(|a| {
            a.server.eq_ignore_ascii_case(server)
                && a.aliases.iter().any(|n| n.eq_ignore_ascii_case(player))
        })
        .map(|a| a.name.clone())
        .unwrap_or_else(|| player.to_string())
}

/// Every name the character `player` on `server` plays under, its main name
/// first.
pub fn names_of(list: &[Alias], player: &str, server: &str) -> Vec<String> {
    let main = main_name(list, player, server);
    let mut out = vec![main.clone()];
    for a in list
        .iter()
        .filter(|a| a.server.eq_ignore_ascii_case(server) && a.name.eq_ignore_ascii_case(&main))
    {
        for n in &a.aliases {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(n)) {
                out.push(n.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Vec<Alias> {
        vec![Alias {
            server: "freeport".into(),
            name: "Tharn".into(),
            aliases: vec!["Brisa".into(), "Oskel".into()],
        }]
    }

    #[test]
    fn an_alias_is_filed_under_its_character_on_its_server_only() {
        let l = list();
        assert_eq!(main_name(&l, "brisa", "Freeport"), "Tharn");
        assert_eq!(main_name(&l, "Tharn", "freeport"), "Tharn");
        assert_eq!(main_name(&l, "Brisa", "halas"), "Brisa", "another server");
        assert_eq!(main_name(&l, "Mirela", "freeport"), "Mirela");
        assert_eq!(
            names_of(&l, "Oskel", "freeport"),
            ["Tharn", "Brisa", "Oskel"]
        );
        assert_eq!(names_of(&l, "Mirela", "freeport"), ["Mirela"]);
    }
}
