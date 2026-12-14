//! The command line and the one-shot helpers around it. Nothing here reads
//! the real config: paths are made up or under the system temp dir.

use super::*;

fn args(a: &[&str]) -> Result<Config, String> {
    parse_args_from(a.iter().map(OsString::from))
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
        "--no-tray",
    ])
    .unwrap();
    assert_eq!(cfg.log.as_deref(), Some(Path::new("b.txt")), "the last one");
    assert_eq!(cfg.logs_dir.as_deref(), Some(Path::new("logs")));
    assert_eq!(cfg.game_dir.as_deref(), Some(Path::new("game")));
    assert_eq!(cfg.game, Some(Game::EverQuestLegends));
    assert_eq!(cfg.since, Some(8 * 3600));
    assert!(cfg.no_tray);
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
    assert!(
        args(&["--log", "--no-tray"]).is_err(),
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
        "--shots",
        "shots",
        "--no-shots",
        "--no-archive",
        "--archive-dry-run",
        "--backlog",
        "--eqdb",
        "http://site.example",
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
fn version_line_names_the_workspace_version() {
    assert_eq!(
        version_line(),
        format!("norrlogd {}", env!("CARGO_PKG_VERSION"))
    );
    assert!(version_line().starts_with("norrlogd 0."));
}

/// A path is whatever bytes the system allows, so one that is not UTF-8 is
/// kept as given rather than panicking before the command line is read.
#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_is_kept_as_given() {
    use std::os::unix::ffi::OsStrExt;
    let raw = std::ffi::OsStr::from_bytes(b"/logs/eqlog_Tharn_\xff.txt");
    let cfg = parse_args_from(
        [
            std::ffi::OsString::from("--log"),
            raw.to_os_string(),
            "--logs-dir".into(),
            raw.to_os_string(),
            "--game-dir".into(),
            raw.to_os_string(),
        ]
        .into_iter(),
    )
    .unwrap();
    assert_eq!(cfg.log.as_deref(), Some(Path::new(raw)));
    assert_eq!(cfg.logs_dir.as_deref(), Some(Path::new(raw)));
    assert_eq!(cfg.game_dir.as_deref(), Some(Path::new(raw)));
}

/// A flag that takes text, given bytes that are not text, is an error that
/// names the flag, as is an unknown flag that is not text.
#[cfg(unix)]
#[test]
fn a_text_flag_that_is_not_utf8_is_an_error() {
    use std::os::unix::ffi::OsStrExt;
    let bad = std::ffi::OsStr::from_bytes(b"8\xff").to_os_string();
    for flag in ["--port", "--game", "--since", "--idle-exit"] {
        let got = parse_args_from([std::ffi::OsString::from(flag), bad.clone()].into_iter());
        let err = got.err().unwrap_or_else(|| panic!("{flag} took bytes"));
        assert!(err.contains(flag), "{flag}: {err}");
    }
    let got = parse_args_from([std::ffi::OsString::from("--fr\u{f8}b")].into_iter());
    assert!(got.is_err());
    let unknown = std::ffi::OsStr::from_bytes(b"--\xff").to_os_string();
    let err = parse_args_from([unknown].into_iter()).err().unwrap();
    assert!(err.starts_with("unknown argument"), "{err}");
}
