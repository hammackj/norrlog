//! The command line and the one-shot helpers around it. Nothing here reads
//! the real config: paths are made up or under the system temp dir.

use super::*;

fn args_with_env(a: &[&str], env: Option<&str>) -> Result<Config, String> {
    parse_args_from(a.iter().map(|s| s.to_string()), env.map(str::to_string))
}

fn args(a: &[&str]) -> Result<Config, String> {
    args_with_env(a, None)
}

fn defaults() -> Vec<String> {
    DEFAULT_EQDB.iter().map(|s| s.to_string()).collect()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let d = std::env::temp_dir().join(format!(
            "norrlogd-cli-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        TempDir(d)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_site_comes_from_the_environment_unless_a_flag_says_otherwise() {
    assert_eq!(args(&[]).unwrap().eqdb, defaults());
    for off in ["off", "OFF", " none "] {
        assert!(
            args_with_env(&[], Some(off)).unwrap().eqdb.is_empty(),
            "{off:?}"
        );
    }
    assert_eq!(
        args_with_env(&[], Some("http://a.example/, ,http://b.example//"))
            .unwrap()
            .eqdb,
        ["http://a.example", "http://b.example"]
    );
    // Blank is not a list of no sites: the default stands.
    assert_eq!(args_with_env(&[], Some(" , ")).unwrap().eqdb, defaults());
    assert_eq!(args_with_env(&[], Some("")).unwrap().eqdb, defaults());

    // The first flag replaces whatever came before; repeats add.
    let cfg = args_with_env(
        &[
            "--eqdb",
            "http://one.example",
            "--eqdb",
            "http://two.example,http://three.example/",
        ],
        Some("http://env.example"),
    )
    .unwrap();
    assert_eq!(
        cfg.eqdb,
        [
            "http://one.example",
            "http://two.example",
            "http://three.example"
        ]
    );
    assert!(args(&["--eqdb", "off"]).unwrap().eqdb.is_empty());
    assert_eq!(
        args(&["--eqdb", "off", "--eqdb", "http://x.example"])
            .unwrap()
            .eqdb,
        ["http://x.example"]
    );
    assert!(args(&["--eqdb"]).is_err());
}

#[test]
fn every_flag_lands_in_its_field() {
    let cfg = args(&[
        "--log",
        "a.txt",
        "--log",
        "b.txt",
        "--logs-dir",
        "logs",
        "--game-dir",
        "game",
        "--game",
        "eql",
        "--since",
        "8h",
        "--shots",
        "shots",
        "--no-tray",
        "--adopt-item-ids",
        "old.json",
        "--bundle-out",
        "bundle.json",
        "--contributor",
        "Someone",
    ])
    .unwrap();
    assert_eq!(cfg.log.as_deref(), Some(Path::new("b.txt")), "the last one");
    assert_eq!(cfg.logs, [PathBuf::from("a.txt"), PathBuf::from("b.txt")]);
    assert_eq!(cfg.logs_dir.as_deref(), Some(Path::new("logs")));
    assert_eq!(cfg.game_dir.as_deref(), Some(Path::new("game")));
    assert_eq!(cfg.game, Some(Game::EverQuestLegends));
    assert_eq!(cfg.since, Some(8 * 3600));
    assert_eq!(cfg.shots.as_deref(), Some(Path::new("shots")));
    assert!(cfg.no_tray);
    assert_eq!(cfg.adopt_item_ids.as_deref(), Some(Path::new("old.json")));
    assert_eq!(cfg.bundle_out.as_deref(), Some(Path::new("bundle.json")));
    assert_eq!(cfg.contributor.as_deref(), Some("Someone"));
    assert_eq!(cfg.port, DEFAULT_PORT);

    assert_eq!(
        args(&["--game", "EverQuest"]).unwrap().game,
        Some(Game::EverQuest)
    );
    assert_eq!(args(&["--since", "all"]).unwrap().since, None);
    assert!(args(&["--since", "90m"]).is_err());
    assert_eq!(args(&["--port", "1"]).unwrap().port, 1);
    assert_eq!(args(&["--port", "65535"]).unwrap().port, 65535);
    assert!(args(&["--port", "-1"]).is_err());
    assert_eq!(args(&["--idle-exit", "0"]).unwrap().idle_exit, Some(0));
    assert!(args(&["--idle-exit", "-5"]).is_err());
    assert!(args(&["--contributor"]).is_err());
    assert!(
        args(&["--shots", "--no-tray"]).is_err(),
        "a flag is not a value"
    );
}

/// Flags from older builds are accepted and do nothing, so a saved
/// command line keeps working.
#[test]
fn retired_flags_are_accepted_and_ignored() {
    let cfg = args(&[
        "--ocr",
        "tesseract",
        "--no-shots",
        "--no-archive",
        "--archive-dry-run",
        "--backlog",
        "--log",
        "x.txt",
    ])
    .unwrap();
    assert_eq!(cfg.log.as_deref(), Some(Path::new("x.txt")));
    // `--ocr` at the end, with nothing after it.
    assert!(args(&["--ocr"]).is_ok());
}

#[test]
fn the_newest_log_in_the_folder_is_followed() {
    let dir = TempDir::new("resolve");
    let cfg = |logs_dir: Option<PathBuf>| Config {
        logs_dir,
        ..args(&[]).unwrap()
    };
    // An empty folder names itself in the error.
    let err = resolve_log(&cfg(Some(dir.0.clone())))
        .unwrap_err()
        .to_string();
    assert!(err.contains("no eqlog_*.txt"), "{err}");
    assert!(err.contains(&dir.0.display().to_string()));

    let old = dir.0.join("eqlog_Tharn_halas.txt");
    let new = dir.0.join("eqlog_Mirela_halas.txt");
    std::fs::write(&old, "x\n").unwrap();
    std::fs::write(&new, "x\n").unwrap();
    std::fs::write(dir.0.join("notes.txt"), "x\n").unwrap();
    let set = |p: &Path, secs: u64| {
        std::fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    };
    set(&old, 1_000_000);
    set(&new, 2_000_000);
    set(&dir.0.join("notes.txt"), 3_000_000);
    assert_eq!(resolve_log(&cfg(Some(dir.0.clone()))).unwrap(), new);
    set(&old, 4_000_000);
    assert_eq!(resolve_log(&cfg(Some(dir.0.clone()))).unwrap(), old);

    let err = resolve_log(&cfg(None)).unwrap_err().to_string();
    assert!(err.contains("--log"), "{err}");
}

#[test]
fn the_game_is_declared_or_read_from_the_install_path() {
    let base = args(&[]).unwrap();
    let log = Path::new("/games/EverQuest Legends/Logs/eqlog_Tharn_halas.txt");
    assert_eq!(decide_game(&base, log), Game::EverQuestLegends);
    assert_eq!(
        decide_game(
            &base,
            Path::new("/games/EverQuest/Logs/eqlog_Tharn_halas.txt")
        ),
        Game::EverQuest
    );
    assert_eq!(
        decide_game(&base, Path::new("/elsewhere/eqlog_Tharn_halas.txt")),
        Game::Unknown
    );
    // The install directory is better evidence than where a log sits.
    let installed = Config {
        game_dir: Some(PathBuf::from("/games/EverQuest")),
        ..args(&[]).unwrap()
    };
    assert_eq!(decide_game(&installed, log), Game::EverQuest);
    // And a declaration beats both.
    let declared = Config {
        game: Some(Game::EverQuestLegends),
        ..installed
    };
    assert_eq!(
        decide_game(&declared, Path::new("/games/EverQuest/eqlog_x_y.txt")),
        Game::EverQuestLegends
    );
}

#[test]
fn a_database_is_four_files() {
    let files = store_files(Path::new("/data/history.db"));
    assert_eq!(
        files,
        [
            PathBuf::from("/data/history.db"),
            PathBuf::from("/data/history.db-wal"),
            PathBuf::from("/data/history.db-shm"),
            PathBuf::from("/data/history.db-journal"),
        ]
    );
}

#[test]
fn an_output_that_is_an_input_is_refused_by_any_name() {
    let dir = TempDir::new("refuse");
    let input = dir.0.join("history.db");
    std::fs::write(&input, "db").unwrap();
    let inputs = vec![input.clone()];

    assert!(refuse_an_input(&input, &inputs).is_err(), "the same path");
    assert!(
        refuse_an_input(&dir.0.join(".").join("history.db"), &inputs).is_err(),
        "another spelling of it"
    );
    let link = dir.0.join("linked.db");
    std::fs::hard_link(&input, &link).unwrap();
    let err = refuse_an_input(&link, &inputs).unwrap_err().to_string();
    assert!(err.contains("choose another file"), "{err}");

    // Not there yet, but in the same folder under the same name.
    let later = dir.0.join("later.json");
    assert!(refuse_an_input(&dir.0.join(".").join("later.json"), &[later]).is_err());

    assert!(refuse_an_input(&dir.0.join("bundle.json"), &inputs).is_ok());
    assert!(refuse_an_input(&dir.0.join("bundle.json"), &[]).is_ok());
}

#[test]
fn a_skills_aggregate_is_refused_rather_than_merged_around() {
    let dir = TempDir::new("skills");
    let path = dir.0.join("skills.json");
    let eql = Game::EverQuestLegends;

    // Absent is empty.
    assert!(read_skills(&path, eql).unwrap().is_empty());

    for (bad, why) in [
        ("not json", "move it aside"),
        (r#"{"skills": []}"#, "does not say which game"),
        (
            r#"{"game": "eq", "skills": [{"skill": "Baking", "at_least": 5}]}"#,
            "write each game's record",
        ),
        (
            r#"{"game": "eql", "skills": [{"skill": "Baking", "at_least": 5, "game": "eq"}]}"#,
            "write each game's record",
        ),
        (
            r#"{"game": "eql", "skills": [{"skill": "  ", "at_least": 5}]}"#,
            "no skill name",
        ),
        (
            r#"{"game": "eql", "skills": [{"skill": "Baking", "at_least": -1}]}"#,
            "move it aside",
        ),
    ] {
        std::fs::write(&path, bad).unwrap();
        let err = format!("{:#}", read_skills(&path, eql).unwrap_err());
        assert!(err.contains(why), "{bad}: {err}");
        // And folding into it leaves it exactly as it was.
        assert!(fold_skills(&path, eql, &[]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }

    // A directory where the file should be cannot be read.
    let as_dir = dir.0.join("skills-dir.json");
    std::fs::create_dir_all(&as_dir).unwrap();
    assert!(read_skills(&as_dir, eql).is_err());

    // A good one: duplicates take the higher, and a fold takes the max.
    std::fs::write(
        &path,
        r#"{"game": "eql", "skills": [
            {"skill": "Baking", "at_least": 40},
            {"skill": "Baking", "at_least": 45, "game": "eql"},
            {"skill": "Fishing", "at_least": 10}
        ]}"#,
    )
    .unwrap();
    let got = read_skills(&path, eql).unwrap();
    assert_eq!(got.get("Baking"), Some(&45));
    let seen = |skill: &str, at_least: u32| record::SkillRow {
        skill: skill.into(),
        at_least,
        game: record::tag(eql),
    };
    let n = fold_skills(
        &path,
        eql,
        &[
            seen("Baking", 30),
            seen("Fishing", 20),
            seen("Tinkering", 1),
        ],
    )
    .unwrap();
    assert_eq!(n, 3);
    let got = read_skills(&path, eql).unwrap();
    assert_eq!(
        got.into_iter().collect::<Vec<_>>(),
        [
            ("Baking".to_string(), 45),
            ("Fishing".to_string(), 20),
            ("Tinkering".to_string(), 1)
        ]
    );
    // Written for this game, so the other game's run refuses it.
    assert!(read_skills(&path, Game::EverQuest).is_err());
}
