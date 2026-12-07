//! The daemon's answers decode into `norrlog-api` types, through the client
//! the other apps use, against the real binary.
//!
//! Unit tests in the daemon check that handlers build the right values; these
//! check the thing that breaks between processes — a field serialised under
//! one name and read under another, a 503 where a client expects a body, a
//! socket the daemon never counts — and the shared-daemon lifecycle: two apps
//! racing to start it get one daemon, and it exits after the last one leaves.
//!
//! Each test runs its own daemon on a free port with `HOME` and the XDG
//! directories pointed into a scratch folder, so nothing here reads or writes
//! anybody's history, item ids or screenshots.

use futures_util::StreamExt;
use norrlog_client::{api::Event, Client, Spawn};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

const START: &[&str] = &[
    "[Tue Jul 28 12:00:00 2026] You have entered West Commonlands.",
    "[Tue Jul 28 12:00:05 2026] --You have looted a Stale Bread from a rat's corpse.--",
];

struct Scratch {
    dir: PathBuf,
    log: PathBuf,
    game: PathBuf,
}

fn scratch(name: &str) -> Scratch {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("contract-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let game = dir.join("game");
    std::fs::create_dir_all(game.join("Logs")).unwrap();
    std::fs::create_dir_all(dir.join("home")).unwrap();
    let log = game.join("Logs").join("eqlog_Tharn_freeport.txt");
    std::fs::write(&log, START.join("\n") + "\n").unwrap();
    std::fs::write(
        game.join("Tharn_freeport-Inventory.txt"),
        "Location\tName\tID\tCount\tSlots\n\
         General1\tRusty Dagger\t400\t1\t0\n\
         General2\tRusty Dagger +2\t400\t1\t0\n\
         General3\tSpider Silk\t401\t3\t0\n",
    )
    .unwrap();
    Scratch { dir, log, game }
}

fn spawn(s: &Scratch) -> Spawn {
    let home = s.dir.join("home");
    let mut sp = Spawn::new(env!("CARGO_BIN_EXE_norrlogd"));
    sp.args = [
        "--log".into(),
        s.log.clone().into_os_string(),
        "--game-dir".into(),
        s.game.clone().into_os_string(),
    ]
    .into_iter()
    .chain(["--no-shots", "--no-tray", "--eqdb", "http://127.0.0.1:1"].map(Into::into))
    .collect();
    sp.env = vec![
        ("HOME".into(), home.clone().into()),
        ("XDG_CONFIG_HOME".into(), home.join(".config").into()),
        ("XDG_DATA_HOME".into(), home.join(".local/share").into()),
        // Windows keeps both kinds of state under %APPDATA%. Left alone, the
        // tests shared the machine's real history.db, and on a CI runner two
        // of them at once lost the store to file locking.
        ("APPDATA".into(), home.join("AppData/Roaming").into()),
    ];
    sp.idle_exit = Duration::from_secs(2);
    sp.wait = Duration::from_secs(30);
    sp
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Wait for a condition, failing the test after `secs`.
async fn eventually<F: AsyncFnMut() -> bool>(secs: u64, what: &str, mut f: F) {
    let end = std::time::Instant::now() + Duration::from_secs(secs);
    while std::time::Instant::now() < end {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{what} did not happen within {secs}s");
}

/// Wait for the daemon to exit on its own.
///
/// Watched by connecting a bare socket, not by asking `/api/hello`: every
/// request counts as activity, so polling with one keeps the daemon alive —
/// which is what the first version of this test did.
async fn gone(port: u16) {
    eventually(15, "the daemon exiting once idle", async || {
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_endpoints_and_events() {
    let s = scratch("typed");
    let port = free_port();
    let c = Client::attach_or_spawn(port, &spawn(&s)).await.unwrap();
    assert!(c.started_daemon());
    assert_eq!(c.hello().character, "Tharn");
    assert_eq!(c.hello().idle_exit_secs, Some(2));

    let mut events = c.events().await.unwrap();
    // The backlog is parsed, and the stream counted as a client.
    let mut c2 = c.clone();
    eventually(10, "the event socket counting as a client", async || {
        c2.refresh_hello()
            .await
            .map(|h| h.clients == 1)
            .unwrap_or(false)
    })
    .await;
    eventually(10, "the backlog being parsed", async || {
        c.pickups(Some(0))
            .await
            .map(|p| !p.pickups.is_empty())
            .unwrap_or(false)
    })
    .await;

    let p = c.pickups(Some(0)).await.unwrap();
    assert_eq!(p.pickups[0].item, "Stale Bread");
    assert_eq!(p.pickups[0].zone.as_deref(), Some("West Commonlands"));

    eventually(10, "the dump being swept", async || {
        c.bags().await.map(|b| !b.items.is_empty()).unwrap_or(false)
    })
    .await;
    let b = c.bags().await.unwrap();
    assert_eq!(
        (b.character.as_str(), b.server.as_str()),
        ("Tharn", "freeport")
    );
    assert_eq!(b.sources.len(), 1);
    let dagger = b
        .items
        .iter()
        .find(|i| i.name == "Rusty Dagger")
        .expect("dagger");
    assert_eq!(dagger.grades, vec![0, 2]);

    // Decodes as the core `Bundle`, which is the point.
    c.bundle().await.unwrap();

    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&s.log)
        .unwrap();
    writeln!(
        f,
        "[Tue Jul 28 12:01:00 2026] You have entered East Commonlands."
    )
    .unwrap();
    writeln!(
        f,
        "[Tue Jul 28 12:01:05 2026] --You have looted a Rusty Dagger from a rat's corpse.--"
    )
    .unwrap();
    writeln!(f, "[Tue Jul 28 12:01:06 2026] Taking a screenshot...").unwrap();
    drop(f);

    let mut got = Vec::new();
    while got.len() < 3 {
        let e = tokio::time::timeout(Duration::from_secs(10), events.next())
            .await
            .expect("an event within 10s")
            .expect("the stream open")
            .expect("an event that decodes");
        got.push(e);
    }
    assert!(
        matches!(&got[0], Event::ZoneChanged { zone: Some(z), .. } if z == "East Commonlands"),
        "{got:?}"
    );
    assert!(
        matches!(&got[1], Event::Pickup(p) if p.item == "Rusty Dagger" && p.held),
        "{got:?}"
    );
    assert!(matches!(got[2], Event::ScreenshotTaken { .. }), "{got:?}");

    // The zone, now that the log has said one.
    let mut c3 = c.clone();
    eventually(10, "hello naming the zone", async || {
        c3.refresh_hello()
            .await
            .map(|h| h.zone.as_deref() == Some("East Commonlands"))
            .unwrap_or(false)
    })
    .await;

    // The overlay's panel slot: put, list, refresh in place, refuse, take down.
    use norrlog_client::api::{Panel, PanelRow, Panels};
    let row = |n: &str| PanelRow {
        name: n.into(),
        value: "icon".into(),
        note: None,
        note_value: None,
        highlight: false,
    };
    let panel = |rows: Vec<PanelRow>| Panel {
        title: "Worth a picture".into(),
        meta: String::new(),
        rows,
        ttl_secs: 30,
    };
    c.put_panel("eqldb", &panel(vec![row("Rusty Dagger")]))
        .await
        .unwrap();
    c.put_panel("other", &panel(vec![])).await.unwrap();
    c.put_panel("eqldb", &panel(vec![row("Bone Chips")]))
        .await
        .unwrap();
    let up: Panels = c.get("/api/panels").await.unwrap();
    let ids: Vec<&str> = up.panels.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["eqldb", "other"], "a refresh keeps its place");
    assert_eq!(up.panels[0].panel.rows[0].name, "Bone Chips");
    assert!(c.put_panel("no/slash", &panel(vec![])).await.is_err());
    assert!(c
        .put_panel(
            "long",
            &panel((0..9).map(|i| row(&i.to_string())).collect())
        )
        .await
        .is_err());
    c.delete_panel("other").await.unwrap();
    c.delete_panel("never-was").await.unwrap();
    let up: Panels = c.get("/api/panels").await.unwrap();
    assert_eq!(up.panels.len(), 1);

    // Let go, and the daemon goes: 2 s idle, checked every 2 s.
    drop(events);
    let port = c.port();
    drop(c);
    gone(port).await;
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_apps_starting_at_once_share_one_daemon() {
    let s = scratch("race");
    let port = free_port();
    let sp = spawn(&s);
    let (a, b) = tokio::join!(
        Client::attach_or_spawn(port, &sp),
        Client::attach_or_spawn(port, &sp)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.hello().pid, b.hello().pid, "one daemon");
    assert_eq!(
        [a.started_daemon(), b.started_daemon()]
            .iter()
            .filter(|x| **x)
            .count(),
        1,
        "exactly one of them started it"
    );
    // A third arrives later and attaches without starting anything.
    let c = Client::attach_or_spawn(port, &sp).await.unwrap();
    assert!(!c.started_daemon());
    assert_eq!(c.hello().pid, a.hello().pid);
    drop((a, b, c));
    gone(port).await;
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// A raw request's status line, with the headers given.
async fn status_of(port: u16, path: &str, headers: &[(&str, String)]) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\n");
    if !headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("connection"))
    {
        req.push_str("Connection: close\r\n");
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

/// Another website, through the user's browser, gets nothing: not the live
/// snapshot over /ws, not the events, not the API. The daemon's own overlay
/// page and native clients are let through.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_from_another_site_is_refused() {
    let s = scratch("origin");
    let port = free_port();
    let c = Client::attach_or_spawn(port, &spawn(&s)).await.unwrap();
    let host = ("Host", format!("127.0.0.1:{port}"));
    let ws = [
        ("Upgrade", "websocket".to_string()),
        ("Connection", "Upgrade".to_string()),
        ("Sec-WebSocket-Version", "13".to_string()),
        ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==".to_string()),
    ];
    let with = |extra: &[(&'static str, String)]| -> Vec<(&'static str, String)> {
        [&[host.clone()][..], &ws[..], extra].concat()
    };
    for path in ["/ws", "/api/events"] {
        let foreign = status_of(
            port,
            path,
            &with(&[("Origin", "http://untrusted.example".into())]),
        )
        .await;
        assert!(
            foreign.contains(" 403 "),
            "{path} from a foreign site: {foreign}"
        );
        let own = status_of(
            port,
            path,
            &with(&[("Origin", format!("http://127.0.0.1:{port}"))]),
        )
        .await;
        assert!(own.contains(" 101 "), "{path} from the overlay page: {own}");
        let native = status_of(port, path, &with(&[])).await;
        assert!(
            native.contains(" 101 "),
            "{path} from a native client: {native}"
        );
    }
    let api = status_of(
        port,
        "/api/snapshot",
        &[host.clone(), ("Origin", "http://untrusted.example".into())],
    )
    .await;
    assert!(api.contains(" 403 "), "the API from a foreign site: {api}");
    let rebound = status_of(
        port,
        "/api/snapshot",
        &[("Host", format!("rebound.example:{port}"))],
    )
    .await;
    assert!(rebound.contains(" 403 "), "a rebound host name: {rebound}");
    // The client the apps use still attaches.
    c.bags().await.unwrap();
    let port = c.port();
    drop(c);
    gone(port).await;
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// `--record-out` reads the game's recipe books as the daemon does: a tool
/// a book names is handed back, not made, and a product it names is
/// attributed to its tradeskill.
#[test]
fn a_record_export_reads_the_recipe_books() {
    let s = scratch("record-books");
    let home = s.dir.join("home");
    // The config directory, where each platform keeps it (paths::config_base).
    let config = if cfg!(target_os = "windows") {
        home.join("AppData/Roaming")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join(".config")
    };
    let books = config.join("norrlog/recipe-books/everquest");
    std::fs::create_dir_all(&books).unwrap();
    std::fs::write(
        books.join("test.json"),
        r#"{"tools": ["Tharn's Whittler"],
            "recipes": [{"product": "Tharn's Arrow", "skill": "Fletching"}]}"#,
    )
    .unwrap();
    let made = "You have fashioned the items together to create something new:";
    std::fs::write(
        &s.log,
        format!(
            "[Tue Jul 28 12:00:00 2026] You have entered West Commonlands.\n\
             [Tue Jul 28 12:00:10 2026] {made} Tharn's Arrow.\n\
             [Tue Jul 28 12:00:10 2026] {made} Tharn's Whittler.\n"
        ),
    )
    .unwrap();
    let out = s.dir.join("record");
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_norrlogd"))
        .arg("--log")
        .arg(&s.log)
        .args(["--game", "eq", "--record-out"])
        .arg(&out)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("APPDATA", home.join("AppData/Roaming"))
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(
        &std::fs::read(out.join("tradeskills.eqlog_Tharn_freeport.json")).unwrap(),
    )
    .unwrap();
    let crafts = report["crafts"].as_array().unwrap();
    let names: Vec<&str> = crafts.iter().filter_map(|c| c["item"].as_str()).collect();
    assert!(
        !names.contains(&"Tharn's Whittler"),
        "a tool counted as made: {names:?}"
    );
    let arrow = crafts
        .iter()
        .find(|c| c["item"] == "Tharn's Arrow")
        .unwrap();
    assert_eq!(arrow["skill"], "Fletching");
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// Every checkpoint under `dir`.
fn checkpoints(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if p.extension().is_some_and(|x| x == "ckpt") {
                found.push(p);
            }
        }
    }
    found
}

/// A class level and an XP bar set after the last checkpoint are what a
/// restart that resumes from it shows: the checkpoint holds the engine as
/// it was, and the history database what was said since.
#[tokio::test(flavor = "multi_thread")]
async fn corrections_made_after_a_checkpoint_survive_resuming_from_it() {
    let s = scratch("resume");
    let port = free_port();
    let sp = spawn(&s);
    let a = Client::attach_or_spawn(port, &sp).await.unwrap();
    eventually(30, "a checkpoint of the log", async || {
        !checkpoints(&s.dir).is_empty()
    })
    .await;
    a.post_json(
        "/api/class-levels",
        &serde_json::json!({"class": "WAR", "level": 20}),
    )
    .await
    .unwrap();
    a.post_json("/api/xp-bar", &serde_json::json!({"percent": 55.5}))
        .await
        .unwrap();
    let said = |levels: serde_json::Value, exp: serde_json::Value| {
        let war = levels["classes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["abbrev"] == "WAR")
            .map(|c| c["level"].clone());
        (
            war,
            exp["current_percent"].clone(),
            exp["calibrated"].clone(),
        )
    };
    let before = said(
        a.get("/api/class-levels").await.unwrap(),
        a.get("/api/experience").await.unwrap(),
    );
    assert_eq!(before.0, Some(serde_json::json!(20)));
    drop(a);
    gone(port).await;

    let b = Client::attach_or_spawn(port, &sp).await.unwrap();
    let mut b = b;
    eventually(30, "the resumed parse finishing", async || {
        b.refresh_hello().await.is_ok_and(|h| h.parsing.is_none())
    })
    .await;
    let after = said(
        b.get("/api/class-levels").await.unwrap(),
        b.get("/api/experience").await.unwrap(),
    );
    assert_eq!(after, before);
    drop(b);
    gone(port).await;
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// A one-shot run of the binary with `HOME` and the config and data
/// directories in `home`.
fn one_shot(home: &Path, args: &[&std::ffi::OsStr]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_norrlogd"))
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("APPDATA", home.join("AppData/Roaming"))
        .env_remove("NORRLOG_COLLECTED")
        .output()
        .unwrap()
}

/// The item ids in a bundle written to `path`.
fn bundled_ids(path: &Path) -> Vec<u64> {
    let b: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    b["item_ids"]
        .as_array()
        .map(|rows| rows.iter().filter_map(|r| r["item_id"].as_u64()).collect())
        .unwrap_or_default()
}

/// Ids read from an EverQuest install never reach a Legends bundle, in the
/// run that read them or in any later one.
#[test]
fn a_legends_bundle_carries_no_everquest_item_ids() {
    let s = scratch("bundle-games");
    let home = s.dir.join("home");
    let eq = s.dir.join("eq.json");
    let run = one_shot(
        &home,
        &[
            "--game".as_ref(),
            "eq".as_ref(),
            "--game-dir".as_ref(),
            s.game.as_os_str(),
            "--log".as_ref(),
            s.log.as_os_str(),
            "--bundle-out".as_ref(),
            eq.as_os_str(),
        ],
    );
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        bundled_ids(&eq).is_empty(),
        "the bundle is Legends', and these ids are EverQuest's"
    );

    let eql = s.dir.join("eql.json");
    let run = one_shot(
        &home,
        &[
            "--game".as_ref(),
            "eql".as_ref(),
            "--log".as_ref(),
            s.log.as_os_str(),
            "--bundle-out".as_ref(),
            eql.as_os_str(),
        ],
    );
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        bundled_ids(&eql).is_empty(),
        "a later Legends run still carries EverQuest's ids: {:?}",
        bundled_ids(&eql)
    );
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// A bundle aimed at the item-id record or at an inventory dump it reads
/// is refused, and the file keeps its bytes.
#[test]
fn a_bundle_is_not_written_over_the_item_record_or_a_dump() {
    let s = scratch("bundle-inputs");
    let home = s.dir.join("home");
    let config = if cfg!(target_os = "windows") {
        home.join("AppData/Roaming")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join(".config")
    };
    let record = config.join("norrlog/item-ids.json");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    let ids = r#"{"note":"","game":"everquest-legends","key":"item_id","sources":[],
        "items":[{"item_id":7,"item":"Thing","sources":[]}]}"#;
    std::fs::write(&record, ids).unwrap();
    let dump = s.game.join("Tharn_freeport-Inventory.txt");
    let dumped = std::fs::read(&dump).unwrap();
    for out in [&record, &dump] {
        let run = one_shot(
            &home,
            &[
                "--game".as_ref(),
                "eql".as_ref(),
                "--game-dir".as_ref(),
                s.game.as_os_str(),
                "--log".as_ref(),
                s.log.as_os_str(),
                "--bundle-out".as_ref(),
                out.as_os_str(),
            ],
        );
        assert!(!run.status.success(), "{} was written", out.display());
    }
    assert_eq!(std::fs::read(&dump).unwrap(), dumped);
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert_eq!(
        kept["items"][0]["item_id"], 7,
        "the record is still a record"
    );
    assert!(kept.get("contributor").is_none(), "not a bundle");
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// Run `--record-out` into `out` for `game`, with skills.json seeded.
fn record_over(s: &Scratch, out: &Path, game: &str, skills: &[u8]) -> std::process::Output {
    std::fs::create_dir_all(out).unwrap();
    std::fs::write(out.join("skills.json"), skills).unwrap();
    one_shot(
        &s.dir.join("home"),
        &[
            "--log".as_ref(),
            s.log.as_os_str(),
            "--game".as_ref(),
            game.as_ref(),
            "--record-out".as_ref(),
            out.as_os_str(),
        ],
    )
}

/// A skills aggregate that cannot be read whole is not replaced: the run
/// fails and the file keeps its bytes.
#[test]
fn a_record_export_keeps_a_skills_file_it_cannot_read() {
    let s = scratch("record-skills-bad");
    for (n, bad) in [
        &br#"{"game": "eq", "skills": [{"skill": "Foraging", "at_le"#[..],
        br#"{"game": "eq", "skills": [{"skill": "Foraging"}]}"#,
        br#"{"game": "eq", "skills": [{"skill": "Foraging", "at_least": 4294967296, "game": "eq"}]}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let out = s.dir.join(format!("record-{n}"));
        let run = record_over(&s, &out, "eq", bad);
        assert!(!run.status.success(), "case {n} was accepted");
        assert_eq!(std::fs::read(out.join("skills.json")).unwrap(), bad, "case {n}");
    }
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// Ceilings from one game are never filed under another's name; the same
/// game's are kept and merged as before.
#[test]
fn a_record_export_keeps_each_game_s_skill_ceilings() {
    let s = scratch("record-skills-games");
    let eq = br#"{"game": "eq", "skills": [{"skill": "Foraging", "at_least": 124, "game": "eq"}]}"#;
    let out = s.dir.join("record");
    let run = record_over(&s, &out, "eql", eq);
    assert!(
        !run.status.success(),
        "a Legends log took EverQuest's ceilings"
    );
    assert_eq!(std::fs::read(out.join("skills.json")).unwrap(), eq);

    let run = record_over(&s, &out, "eq", eq);
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let kept: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.join("skills.json")).unwrap()).unwrap();
    assert_eq!(kept["game"], "eq");
    assert_eq!(kept["skills"][0]["skill"], "Foraging");
    assert_eq!(kept["skills"][0]["at_least"], 124);
    assert_eq!(kept["skills"][0]["game"], "eq");
    let _ = std::fs::remove_dir_all(&s.dir);
}
