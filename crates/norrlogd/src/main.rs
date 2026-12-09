//! `norrlogd` — the EverQuest Legends log analysis daemon.
//!
//! Parses a character's log, follows it live, and serves both a REST/WebSocket
//! API and the overlay page. The native desktop app (`norrlog`, built on GPUI)
//! and OBS both talk to this one process, so there is a single source of
//! truth for what is happening in game.

// Clippy 1.100.0 overflows its stack running this lint over this crate
// (1.97.1 did not; a 256 MiB stack does not help, so it recurses without
// end). An item-level allow does not stop the analysis, only the report, so
// it has to be crate-wide. The one site 1.97 flagged (server.rs, a borrowed
// String into serde_json's `Value::get`) is fixed. Remove this once a clippy
// release runs clean without it: `cargo clippy -p norrlogd`.
#![allow(clippy::needless_borrows_for_generic_args)]

mod bundle;
mod catchup;
mod checkpoint;
mod dumps;
mod files;
mod guides;
use norrlog_engine as engine;
mod itemdb;
mod locks;
mod logring;
mod paths;
mod recipes;
use norrlog_engine::record;
mod search;
mod server;
mod store;
mod tail;
#[cfg(target_os = "linux")]
mod tray;
mod update;

use anyhow::Context;
use engine::Engine;
use locks::{Guarded, Shared};
use norrlog_core::game::Game;
use norrlog_core::Parser;
use server::AppState;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::broadcast;

/// How many recent encounters to include in the pushed snapshot. The full set
/// is available through the REST API; this only bounds the live payload.
pub(crate) const SNAPSHOT_RECENT: usize = 40;

const DEFAULT_PORT: u16 = 8777;

/// How often durable history is written while following live.
const HISTORY_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

struct Config {
    log: Option<PathBuf>,
    logs_dir: Option<PathBuf>,
    game_dir: Option<PathBuf>,
    port: u16,
    /// Which game the log is from, when declared. Left `None` to infer it
    /// from the install path.
    game: Option<Game>,
    /// Origins of the eqdb companion site, tried in order.
    ///
    /// A list, because both defaults are right at different times: a local
    /// instance while the site is being worked on, and the published one
    /// otherwise. A wrong guess costs a refused connection.
    eqdb: Vec<String>,
    /// How far back to read on startup, in seconds. `None` reads everything.
    since: Option<i64>,
    /// Exit this many seconds after the last client has gone and nothing has
    /// been asked of the daemon. `None` keeps running.
    idle_exit: Option<u64>,
    /// The client's `Screenshots` folder, when it is not under `--game-dir`.
    shots: Option<PathBuf>,
    /// No tray icon: headless use, tests, a second daemon.
    no_tray: bool,
    /// A previously accumulated item-id record to take on, once.
    adopt_item_ids: Option<PathBuf>,
    /// Read the log once, write the record's reports as JSON, and exit.
    record_out: Option<PathBuf>,
    /// Every `--log` given, in order. `log` above is the one the daemon
    /// follows; this is the whole list, which only the one-shot bundle modes
    /// read. A contributor has one log per character per server and the
    /// record is the union of all of them.
    logs: Vec<PathBuf>,
    /// Build the bundle from the record and write it here, then exit.
    bundle_out: Option<PathBuf>,
    /// Whose rows these are, for this run. Falls back to the name on file.
    contributor: Option<String>,
}

/// Parse a load window: `2h`, `4h`, `8h`, `1d`, `2d`, `all`. Shared with
/// the app, which checks a saved window by the same rules before passing it
/// on: see [`norrlog_client::since`].
fn parse_since(raw: &str) -> Option<Option<i64>> {
    norrlog_client::since::parse(raw)
}

/// Where to look for the companion site when nothing says otherwise.
///
/// The published site, and only it, now that there is one. A local instance
/// was tried first while the site was being built, which was right then and is
/// wrong now: it meant whoever happened to be running a copy on port 8788 got
/// different answers from everyone else, and a half-built local copy silently
/// took precedence over the finished article.
///
/// Developing against a local instance is still a `--eqdb http://localhost:8788`
/// away — deliberately something you say rather than something you get.
const DEFAULT_EQDB: &[&str] = &["https://eqldb.hammackj.com"];

const HELP: &str = "norrlogd — EverQuest Legends log parser daemon

USAGE:
    norrlogd [--log <file>] [--logs-dir <dir>] [--game-dir <dir>] [--port <n>]
               [--game <eq|eql>]

OPTIONS:
    --log <file>       Log file to follow. If omitted, the newest eqlog_*.txt
                       in --logs-dir is used.
    --logs-dir <dir>   Directory of EverQuest logs.
    --game-dir <dir>   Game install directory, for spells_us.txt. Without it,
                       buff timers and class detection are unavailable.
    --game <name>      Which game this log is from: eq (EverQuest) or eql
                       (EverQuest Legends). Inferred from the install path
                       when omitted, and left unknown if that says nothing.
                       Everything the daemon records is tagged with it.
    --port <n>         HTTP port (default 8777).
    --since <window>   How much of the log to read on startup: 2h, 4h, 8h, 1d,
                       2d, or all (default). A shorter window starts faster,
                       at the cost of every figure derived from the log — a
                       two-hour window means two hours of loot, kills and
                       encounters, not a lifetime of them. Durable history in
                       the database is unaffected.
    --shots <dir>      The client's Screenshots folder, reported in /api/hello
                       for other apps. Defaults to $NORRLOG_SHOTS_DIR,
                       else <game-dir>/Screenshots. This daemon reads none of
                       it: --no-shots, --ocr, --no-archive, --archive-dry-run
                       and --backlog are accepted and ignored.
    --no-tray          No tray icon (Linux). There is none anyway without a
                       D-Bus session; the daemon never needs one.
    --adopt-item-ids <file>
                       Fold a previously accumulated item-id record into this
                       machine's, sweep the game folder once, and exit without
                       following anything. For the record the Python capture
                       tree kept: its ids include items whose dumps have since
                       been overwritten, which no rescan can recover. Ids
                       already known are left alone, so running it twice
                       changes nothing.
    --bundle-out <file>
                       Parse, build the contribution bundle, print what
                       sending it would do to the site, write it here and
                       exit. Follows nothing and opens no port. This daemon
                       never sends it.

                       Reads *every* log it is given, not the newest: pass
                       --log more than once, or --logs-dir on its own to read
                       the whole folder. A bundle says what you know, and
                       that is the union of your characters. The record
                       accumulates in the same history the app uses, so a log
                       read today still counts after it has rotated away.
    --contributor <name>
                       Whose rows these are, for this run. A name, given by
                       the person it belongs to -- never taken from the
                       token, which would be a credential filing rows under
                       a name nobody chose.
    --record-out <dir> Parse the log once, write the record — considers,
                       faction, players, skills, carto, spots — into <dir> as
                       <what>.<log stem>.json, and exit. The file names and
                       shapes eqldb's rebuild has always written, so the two
                       readings of one log can be diffed against each other.
                       Touches no history database and follows nothing.
    --idle-exit <secs> Exit once no client has held a socket open and nothing
                       has been asked of the daemon for <secs> seconds. For a
                       daemon shared by several apps: whichever starts it, it
                       outlives any one of them and goes when all are done.
                       The OBS overlay holds a socket, so a stream keeps it up.
    --eqdb <url>       Origin of the eqdb companion site, used for item
                       tooltips (default https://eqldb.hammackj.com, or
                       $NORRLOG_EQDB). May be given more than once, or as a
                       comma-separated list, and is tried in order — pass a
                       local instance to develop against one. Never required:
                       when none can be reached, tooltips show only what the
                       log itself says about an item (no stats or icons).
                       `--eqdb off` (or NORRLOG_EQDB=off) asks no site
                       anything; tooltips are then from the log alone.

EXIT STATUS:
    3                  The port is already taken -- most likely by another
                       norrlogd. Nothing was started; attach to that one
                       (GET /api/hello says who holds the port).

ENDPOINTS:
    /                  Status page with overlay setup instructions
    /api/hello         Who this daemon is, what it follows, and its API version
    /api/events        Live typed events (WebSocket)
    /api/pickups       What you picked up since ?since= (log clock; default an hour)
    /api/bags          What the followed character's inventory dumps hold
    /api/panels        Panels other apps put up for the overlay
    /api/bundle        The contribution bundle itself, as --bundle-out writes it
    /overlay           The overlay (add to OBS as a Browser Source)
    /api/snapshot      Current state
    /api/encounters    Historical encounters (filter, search, paginate)
    /api/loot          Aggregated loot
    /api/search        Lines in the log matching ?q= (regex=1, case=1, log=)
    /ws                Live snapshot stream
";

fn usage() -> ! {
    eprintln!("{HELP}");
    std::process::exit(2)
}

/// `--eqdb off` (or `none`): no item site at all.
fn is_off(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "none")
}

/// Split a comma-separated list of origins, dropping blanks.
fn split_origins(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn parse_args() -> Config {
    match parse_args_from(std::env::args().skip(1), std::env::var("NORRLOG_EQDB").ok()) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("[norrlogd] {e}");
            usage()
        }
    }
}

/// The value after `flag`. Missing, or the next flag, is an error: taken
/// as absent, a daemon asked to write a file and exit would start
/// following the log instead.
fn value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    match args.next() {
        Some(v) if !v.starts_with("--") => Ok(v),
        _ => Err(format!("{flag} needs a value")),
    }
}

/// A `--port`: 1 to 65535. Zero would ask the system for a port that the
/// pid file and the reported address would not know.
fn parse_port(raw: &str) -> Result<u16, String> {
    match raw.parse::<u16>() {
        Ok(0) | Err(_) => Err(format!("--port {raw:?} is not a port (1-65535)")),
        Ok(p) => Ok(p),
    }
}

/// The command line, without its program name. `eqdb_env` is
/// `NORRLOG_EQDB`.
fn parse_args_from(
    args: impl Iterator<Item = String>,
    eqdb_env: Option<String>,
) -> Result<Config, String> {
    let mut cfg = Config {
        log: None,
        logs_dir: None,
        game_dir: None,
        port: DEFAULT_PORT,
        game: None,
        since: None,
        eqdb: match eqdb_env {
            Some(v) if is_off(&v) => Vec::new(),
            v => v
                .map(|v| split_origins(&v))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| DEFAULT_EQDB.iter().map(|s| s.to_string()).collect()),
        },
        // Off by default: run from a terminal, this daemon belongs to whoever
        // started it and should outlive nothing in particular.
        idle_exit: None,
        shots: None,
        no_tray: false,
        adopt_item_ids: None,
        record_out: None,
        logs: Vec::new(),
        bundle_out: None,
        contributor: None,
    };
    let mut saw_eqdb = false;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--log" => {
                // Kept in both: `log` is what the daemon follows and `logs`
                // is everything that was named. Given twice, a daemon can
                // only follow one and takes the last -- which is what it did
                // before this list existed.
                let p = PathBuf::from(value(&mut args, "--log")?);
                cfg.log = Some(p.clone());
                cfg.logs.push(p);
            }
            "--logs-dir" => cfg.logs_dir = Some(value(&mut args, &a)?.into()),
            "--game-dir" => cfg.game_dir = Some(value(&mut args, &a)?.into()),
            "--game" => {
                let raw = value(&mut args, &a)?;
                cfg.game = Some(
                    Game::parse(&raw)
                        .ok_or_else(|| format!("unknown --game {raw:?}; expected eq or eql"))?,
                );
            }
            "--port" => cfg.port = parse_port(&value(&mut args, &a)?)?,
            "--since" => {
                let raw = value(&mut args, &a)?;
                cfg.since = parse_since(&raw).ok_or_else(|| {
                    format!("unknown --since {raw:?}; expected 2h, 4h, 8h, 1d, 2d or all")
                })?;
            }
            "--eqdb" => {
                let u = value(&mut args, &a)?;
                // Repeating the flag adds an origin rather than replacing
                // the last one, but the first `--eqdb` replaces the
                // defaults: having asked for a specific site, being
                // silently fallen back to another is not what was meant.
                if !saw_eqdb {
                    cfg.eqdb.clear();
                    saw_eqdb = true;
                }
                // `off` asks no site anything: tooltips show what the
                // log says, with no stats or icons.
                if !is_off(&u) {
                    cfg.eqdb.extend(split_origins(&u));
                }
            }
            // Gone: nothing in Norrlog reads screenshots any more. Still
            // swallowed, with any argument, so a saved command
            // line or launcher carrying one keeps working rather than dying
            // on an unknown flag.
            "--ocr" => {
                let _ = args.next();
                eprintln!("[norrlogd] --ocr is ignored: Norrlog does not read screenshots");
            }
            "--no-shots" => {}
            "--no-archive" | "--archive-dry-run" | "--backlog" => {
                eprintln!("[norrlogd] {a} is ignored: Norrlog does not read or file screenshots");
            }
            "--send" => {
                eprintln!(
                    "[norrlogd] --send is gone: norrlogd does not send bundles. \
                     --bundle-out <file> still writes one."
                );
                std::process::exit(2);
            }
            "--shots" => cfg.shots = Some(value(&mut args, &a)?.into()),
            "--no-tray" => cfg.no_tray = true,
            "--adopt-item-ids" => cfg.adopt_item_ids = Some(value(&mut args, &a)?.into()),
            "--record-out" => cfg.record_out = Some(value(&mut args, &a)?.into()),
            "--bundle-out" => cfg.bundle_out = Some(value(&mut args, &a)?.into()),
            "--contributor" => cfg.contributor = Some(value(&mut args, &a)?),
            "--idle-exit" => {
                let raw = value(&mut args, &a)?;
                cfg.idle_exit =
                    Some(raw.parse().map_err(|_| {
                        format!("--idle-exit takes a number of seconds, not {raw:?}")
                    })?);
            }
            "-h" | "--help" => usage(),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(cfg)
}

/// Resolve which log file to follow.
///
/// An explicit `--log` always wins. Otherwise we take the most recently written
/// log in `--logs-dir`, which is the character the user was last playing.
fn resolve_log(cfg: &Config) -> anyhow::Result<PathBuf> {
    if let Some(p) = &cfg.log {
        return Ok(p.clone());
    }
    if let Some(dir) = &cfg.logs_dir {
        if let Some(p) = tail::newest_log_in(dir) {
            return Ok(p);
        }
        anyhow::bail!("no eqlog_*.txt found in {}", dir.display());
    }
    anyhow::bail!("specify --log <file> or --logs-dir <dir>")
}

fn main() -> anyhow::Result<()> {
    // Before the runtime exists, so that nothing closed here is one of its.
    #[cfg(unix)]
    close_inherited_fds();
    // Arguments first: `--help` or a bad one exits before anything below
    // resolves a path, and with it moves an old config directory.
    let cfg = parse_args();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(cfg))
}

/// Close every descriptor this process was handed beyond stdin, stdout and
/// stderr.
///
/// A daemon outlives whoever started it, so whatever that parent leaked into
/// it stays held for as long as the daemon runs. Electron leaks plenty that
/// was not opened close-on-exec: its devtools listening socket (the next
/// instance could not bind the port), Chromium's shared memory, and a file in
/// the app's own profile. None of it is the daemon's, so none of it is kept.
#[cfg(unix)]
fn close_inherited_fds() {
    let dir = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    // Collected first: the listing holds a descriptor of its own while it is
    // being read, and closing that mid-listing would end it early. Once the
    // listing is dropped, closing its number again is a harmless EBADF.
    let fds: Vec<i32> = entries
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .filter(|&fd| fd > 2)
        .collect();
    for fd in fds {
        // SAFETY: nothing in this process has opened anything yet; these
        // are all inherited.
        unsafe {
            libc::close(fd);
        }
    }
}

async fn run(cfg: Config) -> anyhow::Result<()> {
    // The migration, and nothing else. It needs no log, no history database
    // and no port — and a second daemon opening the history database beside
    // the one the desktop app is running is a worse thing to ask of somebody
    // than a flag that does one job and stops.
    if let Some(legacy) = cfg.adopt_item_ids.clone() {
        return adopt_item_ids_once(&cfg, &legacy);
    }

    let log_path = resolve_log(&cfg)?;

    // The other one-shot. Unlike the migration above this needs a log, so it
    // sits after `resolve_log` and before anything opens a database or a port.
    if let Some(dir) = cfg.record_out.clone() {
        return record_out_once(&cfg, &log_path, &dir);
    }

    // The one-shot a contributor runs. Above the identity line below because
    // it reads every log rather than one, and resolves its own.
    if cfg.bundle_out.is_some() {
        return bundle_once(&cfg).await;
    }

    // The port, before anything slow. The initial parse takes the better part
    // of a minute on a long log, and a second daemon started meanwhile used to
    // parse all of it before finding the port taken. Bound here, the second
    // one is refused at once, and a client probing the port meets a listener
    // that answers when the parse is done rather than a refused connection
    // that looks like nobody is there.
    let (addr, listener) = bind_port(cfg.port).await?;
    // From here this is a daemon that stays up, so its stderr is kept for
    // `/api/daemon-log` (see `logring`). Not earlier: a process that prints
    // and exits at once (usage, a taken port) could lose lines still in the
    // pipe.
    logring::capture();

    // The filename is the only place the character and server appear; history
    // is keyed on both so an alt or a second server keeps its own records.
    let (player, server) = Parser::identity_from_filename(&log_path.to_string_lossy())
        .unwrap_or_else(|| ("You".to_string(), String::new()));
    eprintln!(
        "[norrlogd] following {} (character: {player}, server: {})",
        log_path.display(),
        if server.is_empty() {
            "unknown"
        } else {
            &server
        }
    );

    let game = decide_game(&cfg, &log_path);

    // The site that describes this game, unless one was asked for.
    let sites = if cfg.eqdb == DEFAULT_EQDB {
        vec![norrlog_core::profile::profile(game).item_site.to_string()]
    } else {
        cfg.eqdb.clone()
    };

    // The recipe books, named before the first engine reads them.
    recipes::prepare(game, sites.clone()).await;
    let books = recipes::load(game);
    eprintln!(
        "[norrlogd] recipe books for {}: {}",
        game.slug(),
        books.len()
    );
    // The quest guides, the same way.
    guides::prepare(game, sites.clone()).await;
    let guide_files = guides::files(game);
    eprintln!(
        "[norrlogd] quest guides for {}: {}",
        game.slug(),
        guide_files.len()
    );
    // Before the engine reads them; see `checkpoint::Loaded::take`.
    let loaded = checkpoint::Loaded::take(cfg.game_dir.as_deref(), &books, &guide_files);

    let ids = open_item_ids(&cfg, game);

    let spell_db = Engine::load_spell_db(cfg.game_dir.as_deref());
    let engine =
        Engine::with_game(player.clone(), spell_db, game).with_settings_dir(paths::config_dir());

    let history = open_history(&player, &server);

    let mut engine = engine;
    if let Some(store) = &history {
        restore_saved(&mut engine, store);
    }

    let engine = Arc::new(Mutex::new(engine));
    let snapshot = Arc::new(RwLock::new(
        engine.locked("engine").snapshot(SNAPSHOT_RECENT),
    ));
    let (updates, _) = broadcast::channel(64);
    let (events, _) = broadcast::channel::<norrlog_api::Event>(256);

    let itemdb = std::sync::Arc::new(crate::itemdb::ItemDb::for_game(sites, game));

    if let Some(ids) = &ids {
        spawn_id_sweep(Arc::clone(ids), events.clone());
    }
    spawn_aa_recasts(Arc::clone(&engine), Arc::clone(&itemdb));
    start_catchup(&cfg, &log_path, game);

    let screenshots_dir = cfg
        .shots
        .clone()
        .or_else(|| std::env::var_os("NORRLOG_SHOTS_DIR").map(PathBuf::from))
        .or_else(|| cfg.game_dir.as_ref().map(|g| g.join("Screenshots")))
        .filter(|d| d.is_dir());
    let life = Arc::new(crate::server::Life::new(norrlog_api::Hello {
        identity: norrlog_api::IDENTITY.into(),
        version: env!("NORRLOG_VERSION").into(),
        api_version: norrlog_api::API_VERSION,
        pid: std::process::id(),
        port: cfg.port,
        started_at: crate::server::unix_now(),
        game: game.slug().into(),
        log: log_path.to_string_lossy().into_owned(),
        character: if player == "You" {
            String::new()
        } else {
            player.clone()
        },
        server: server.clone(),
        game_dir: cfg
            .game_dir
            .as_ref()
            .map(|d| d.to_string_lossy().into_owned()),
        screenshots_dir: screenshots_dir.map(|d| d.to_string_lossy().into_owned()),
        clients: 0,
        idle_exit_secs: cfg.idle_exit,
        // Filled per request by the handler: it changes with every live line.
        clock_offset: None,
        zone: None,
        features: Some(
            norrlog_core::profile::profile(game)
                .features()
                .into_iter()
                .map(String::from)
                .collect(),
        ),
        // Filled by `Life::hello` while the initial parse runs.
        parsing: None,
        collect: false,
    }));
    // After `life`, which the initial parse holds off the idle exit with.
    spawn_follower_since(
        log_path.clone(),
        cfg.since,
        Arc::clone(&engine),
        Arc::clone(&snapshot),
        updates.clone(),
        events.clone(),
        history.clone(),
        Arc::clone(&life),
        Some(checkpoint::Reading {
            log: log_path.clone(),
            player: player.clone(),
            game,
            loaded,
        }),
    );
    if let Some(secs) = cfg.idle_exit {
        crate::server::spawn_idle_exit(Arc::clone(&life), secs);
    }
    #[cfg(target_os = "linux")]
    if !cfg.no_tray {
        let engine = Arc::clone(&engine);
        crate::tray::spawn(Arc::clone(&life), tray_zone(engine));
    }

    let state = AppState {
        life,
        log_path: log_path.clone(),
        logs_dir: cfg.logs_dir.clone(),
        engine,
        snapshot,
        updates,
        events,
        store: history,
        itemdb,
        ids: ids.clone(),
        panels: Default::default(),
    };

    eprintln!("[norrlogd] listening on http://{addr}");
    eprintln!("[norrlogd] overlay:  http://{addr}/overlay");

    axum::serve(listener, server::router(state)).await?;
    Ok(())
}

/// The daemon's port, bound before anything slow, or exit 3 if another
/// daemon holds it. Records the pid for the port; see
/// `norrlog_api::pidfile`.
async fn bind_port(port: u16) -> anyhow::Result<(std::net::SocketAddr, tokio::net::TcpListener)> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            eprintln!(
                "[norrlogd] port {port} is already in use, most likely by another norrlogd; \
                 not starting a second (GET http://{addr}/api/hello says who holds it)"
            );
            std::process::exit(3);
        }
        Err(e) => return Err(e.into()),
    };
    // Who holds the port, for a restart that comes before the parse is done
    // and there is a `/api/hello` to ask (see `norrlog_api::pidfile`).
    if let Err(e) = norrlog_api::pidfile::write(port) {
        eprintln!("[norrlogd] could not record the pid for port {port}: {e}");
    }
    Ok((addr, listener))
}

/// Which game wrote the log, declared or detected, said out loud.
fn decide_game(cfg: &Config, log_path: &Path) -> Game {
    // Nothing in a log says which game wrote it, so this comes from the
    // install being followed, or is declared. An install directory is the
    // better evidence of the two paths — a log file can be copied anywhere.
    let game = cfg.game.unwrap_or_else(|| {
        Game::detect(
            [cfg.game_dir.as_deref(), Some(log_path)]
                .into_iter()
                .flatten(),
        )
    });
    eprintln!(
        "[norrlogd] game: {game}{}",
        match (cfg.game.is_some(), game) {
            (true, _) => " (declared)",
            // Worth saying out loud: everything recorded from here on carries
            // this tag, and an untagged pile of observations is hard to fix
            // afterwards.
            (false, Game::Unknown) =>
                " — pass --game eq or --game eql to tag what this session records",
            (false, _) => " (from the install path)",
        }
    );

    game
}

/// The item-id record, swept once now, or `None` without a config directory.
fn open_item_ids(cfg: &Config, game: Game) -> Option<Arc<Mutex<dumps::Ids>>> {
    // Item ids, out of the client's own inventory dumps and loot filters.
    //
    // Before the daemon reads a line: the fold is fast, and a record that only
    // updates once somebody plays is a record that is stale exactly when
    // somebody is looking at it after a session.
    let ids = dumps::Ids::open(cfg.game_dir.as_deref(), game).map(|mut ids| {
        let sweep = ids.sweep(&dumps::today());
        report_sweep(&sweep, ids.registry().items.len(), ids.path());
        Arc::new(Mutex::new(ids))
    });
    if ids.is_none() {
        eprintln!("[norrlogd] item ids: not recorded — no config directory to keep the record in");
    } else if cfg.game_dir.is_none() {
        eprintln!(
            "[norrlogd] item ids: nothing to read — pass --game-dir to find the client's \
             inventory dumps and loot filters"
        );
    }

    ids
}

/// This character's history database, or `None` (said why) to run without
/// one.
fn open_history(player: &str, server: &str) -> Option<Arc<Mutex<store::Store>>> {
    // History outlives any one log file. Opened before the follower starts so
    // the first flush after catch-up has somewhere to go.
    // A path that cannot be anchored is an error like any other, and lands in
    // the same "running without it" branch. Before, it became the *relative*
    // path `.config/eqlparser/history.db`: the database followed the working
    // directory, so a daemon started from elsewhere found an empty history and
    // accumulated nothing — which reads as a parsing fault, not a path one.
    match history_path()
        .ok_or_else(|| anyhow::anyhow!("no absolute home directory; set HOME, or XDG_DATA_HOME"))
        .and_then(|db| store::Store::open_as(&db, player, server))
    {
        Ok(s) => {
            if let Ok((k, e, l)) = s.counts() {
                eprintln!(
                    "[norrlogd] history for {player}: {k} boss kills, {e} raid fights, {l} levels"
                );
            }
            if let Ok(all) = s.characters() {
                if all.len() > 1 {
                    let others: Vec<String> = all
                        .iter()
                        .filter(|(c, sv, _)| c != player || sv != server)
                        .map(|(c, sv, n)| format!("{c} on {sv} ({n} kills)"))
                        .collect();
                    if !others.is_empty() {
                        eprintln!("[norrlogd] other characters on file: {}", others.join(", "));
                    }
                }
            }
            Some(Arc::new(Mutex::new(s)))
        }
        Err(e) => {
            eprintln!("[norrlogd] history unavailable ({e}); running without it");
            None
        }
    }
}

/// What the history database kept for the engine, applied before the log is
/// read: stated class levels, the last known level, the XP bar and alerts.
fn restore_saved(engine: &mut Engine, store: &Mutex<store::Store>) {
    SavedCorrections::read(store).apply(engine);
}

/// What the player told the daemon, as the history database keeps it: read
/// with only the database locked, then applied to an engine. Each part is
/// `None` where it could not be read, and is then left as the engine has it.
#[derive(Default)]
struct SavedCorrections {
    /// Levels the player entered by hand.
    levels: Option<Vec<(norrlog_core::class::Class, u32, i64)>>,
    /// The level the bestiary should assume until the log says otherwise;
    /// see `Store::last_known_level` for where it comes from.
    known_level: Option<u32>,
    /// The XP bar, `Some(None)` where there is none (never set, or cleared).
    xp_bar: Option<Option<crate::engine::XpBar>>,
    /// Alerts are not scoped to a character, so these load whichever log is
    /// being followed. They stay disarmed until the backlog is consumed; see
    /// `Engine::set_live`.
    alerts: Option<Vec<norrlog_core::alert::AlertRule>>,
}

impl SavedCorrections {
    fn read(store: &Mutex<store::Store>) -> SavedCorrections {
        let Ok(store) = store.lock() else {
            return SavedCorrections::default();
        };
        let levels = match store.class_levels() {
            Ok(rows) => Some(
                rows.into_iter()
                    .filter_map(|(abbrev, level, at)| {
                        let class = norrlog_core::class::parse_class_list(&abbrev)
                            .into_iter()
                            .next()?;
                        Some((class, level, at))
                    })
                    .collect(),
            ),
            Err(e) => {
                eprintln!("[norrlogd] could not read stated class levels: {e}");
                None
            }
        };
        let known_level = match store.last_known_level() {
            Ok(level) => Some(level),
            Err(e) => {
                eprintln!("[norrlogd] could not read the last known level: {e}");
                None
            }
        };
        let xp_bar = match store.xp_bar() {
            Ok(bar) => Some(bar),
            Err(e) => {
                eprintln!("[norrlogd] could not read the saved XP bar: {e}");
                None
            }
        };
        let alerts = match store.alerts() {
            Ok(rules) => {
                if !rules.is_empty() {
                    eprintln!("[norrlogd] {} alert rules loaded", rules.len());
                }
                Some(rules)
            }
            Err(e) => {
                eprintln!("[norrlogd] could not read alert rules: {e}");
                None
            }
        };
        SavedCorrections {
            levels,
            known_level,
            xp_bar,
            alerts,
        }
    }

    /// Applied before the log is read, so the parse can raise a stated
    /// level but never start from scratch (a class that capped before this
    /// log began has nothing in it to say so); and again over a checkpoint,
    /// which holds the engine as it was when it was written, not the
    /// corrections made since.
    ///
    /// A stated level is left out where the engine already holds a reading
    /// of that class as new as the statement and at least as high: over a
    /// checkpoint, that is a statement it already saw, overtaken since by the
    /// log. Stating it again would put the class back to the older number
    /// and send the level-ups after it to other classes, though a full read
    /// of the same log ends at the newer one. A statement newer than what the
    /// engine holds, or above it, is applied as before.
    fn apply(&self, engine: &mut Engine) {
        for &(class, level, at) in self.levels.iter().flatten() {
            // Every class the engine holds, declared or not: the report
            // leaves out one the log showed but the loadout does not have.
            let overtaken = engine.class_level(class).is_some_and(|c| {
                c.source != norrlog_core::classlevel::LevelSource::Baseline
                    && c.at >= at
                    && c.level >= level
            });
            if !overtaken {
                engine.set_stated_level(class, level, at);
            }
        }
        if let Some(level) = self.known_level {
            engine.set_known_level(level);
        }
        match self.xp_bar {
            Some(Some(bar)) => {
                if let Err(e) = engine.restore_xp_bar(bar) {
                    eprintln!("[norrlogd] the saved XP bar is not used: {e}");
                }
            }
            Some(None) => {
                // Clearing cannot be refused.
                let _ = engine.set_xp_bar(None);
            }
            None => {}
        }
        if let Some(rules) = &self.alerts {
            engine.set_alert_rules(rules.clone());
        }
    }
}

/// Start catching up the other characters' logs, where there is a history
/// database to read them into and a folder to find them in.
fn start_catchup(cfg: &Config, log_path: &Path, game: Game) {
    // The other characters' logs. Only where there is a history database to
    // put them in -- without one there is nothing for a catch-up to be for.
    match (
        history_path(),
        catchup::folder(cfg.logs_dir.as_deref(), log_path),
    ) {
        (Some(db), Some(dir)) => {
            eprintln!(
                "[norrlogd] catching up other logs in {} every {} min",
                dir.display(),
                catchup::SWEEP_INTERVAL.as_secs() / 60
            );
            spawn_log_catchup(dir, log_path.to_path_buf(), db, cfg.game_dir.clone(), game);
        }
        (None, _) => eprintln!("[norrlogd] other logs: no history database to read them into"),
        (_, None) => eprintln!("[norrlogd] other logs: no folder to look in"),
    }
}

/// Fold a previously accumulated item-id record in, sweep once, and stop.
///
/// One-shot rather than a mode the daemon runs in, because adopting is a
/// migration: it happens once per machine, the record it reads is going away,
/// and running it twice must be — and is — a no-op, since an id already known
/// is left alone.
/// Parse one log and write the record's reports, then stop.
///
/// The proof that moving the collectors into the daemon changed nothing: the
/// same six answers, from the same lines, under the same file names the
/// rebuild has always written. Nothing here opens the history database — this
/// is a reading of one file, not a contribution to the record.
/// Build the bundle from a person's own logs, and write it.
///
/// # Why this exists beside a daemon that already does it
///
/// The panel and the button need the desktop app, and most of the people who
/// contribute to this site have never run it: they send a log file and
/// somebody parses it on the server. That works and it is the wrong shape --
/// a 366 MB upload for facts that compress to 670 KB, and a parse that has to
/// happen on the machine serving the site rather than on the one that has the
/// game installed.
///
/// So this parses what you have, says what sending it would do, and writes
/// it. This daemon never sends it; a written bundle can be handed to
/// whoever files it with the site.
///
/// # Every log, not the newest one
///
/// The daemon follows one log because it is showing you the fight you are in.
/// A bundle is a different claim -- it says *this is what I know* -- and the
/// record behind it is the union of every character on every server. That
/// distinction is not academic: declaring a source over a record built from
/// one log is how four turn-ins recorded on another character came to be
/// marked for deletion, which is written up in `crate::bundle`'s `OURS`.
///
/// So `--log` may be given more than once, and with none of them a
/// `--logs-dir` means all of it.
///
/// # It writes to the same history every other run uses
///
/// Deliberately, and unlike `--record-out`, which touches no database. The
/// record accumulates: a log rotates, an old one is deleted, and what was
/// parsed out of it stays. A one-shot that built its own throwaway store
/// would send less than the same machine sent last week and call it an
/// update.
async fn bundle_once(cfg: &Config) -> anyhow::Result<()> {
    let logs: Vec<PathBuf> = if !cfg.logs.is_empty() {
        cfg.logs.clone()
    } else if let Some(dir) = &cfg.logs_dir {
        let all = tail::logs_in(dir);
        if all.is_empty() {
            anyhow::bail!("no eqlog_*.txt found in {}", dir.display());
        }
        all
    } else {
        anyhow::bail!(
            "specify --log <file> (more than once for more than one) or \
             --logs-dir <dir> to read all of them"
        );
    };

    let db = history_path()
        .ok_or_else(|| anyhow::anyhow!("no absolute home directory; set HOME, or XDG_DATA_HOME"))?;
    // Before anything is read: an output that is an input would be read,
    // then overwritten with the export. The item-id records and the dumps
    // swept into them are inputs too, and the only ones that cannot be
    // rebuilt: a record outlives the dumps it was read from.
    let inputs = || -> Vec<PathBuf> {
        logs.iter()
            .cloned()
            .chain(store_files(&db))
            .chain(dumps::files_read(cfg.game_dir.as_deref()))
            .collect()
    };
    if let Some(out) = &cfg.bundle_out {
        refuse_an_input(out, &inputs())?;
    }
    let game = cfg.game.unwrap_or_else(|| {
        Game::detect(
            [cfg.game_dir.as_deref(), logs.first().map(|p| p.as_path())]
                .into_iter()
                .flatten(),
        )
    });

    // The game's recipe books, fetched as the daemon fetches them when there
    // is no copy yet: a craft the log does not name a skill for takes it from
    // the book, and without one a bundle's recipes came out skill-less.
    let sites = if cfg.eqdb == DEFAULT_EQDB {
        vec![norrlog_core::profile::profile(game).item_site.to_string()]
    } else {
        cfg.eqdb.clone()
    };
    recipes::prepare(game, sites).await;
    recipes::load(game);

    // Parsed one at a time rather than into one engine: the engine is built
    // around a character, and history rows are keyed on character and server
    // so an alt keeps its own. One log, one identity, one flush.
    let mut identity = None;
    for path in &logs {
        let Some((player, server)) = Parser::identity_from_filename(&path.to_string_lossy()) else {
            eprintln!(
                "[norrlogd] skipping {}: the client names a log \
                 eqlog_<Character>_<server>.txt and nothing inside states either",
                path.display()
            );
            continue;
        };
        let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        eprint!(
            "[norrlogd] reading {} ({} MB, {player} on {server})… ",
            path.display(),
            bytes / 1_048_576
        );
        let spells = Engine::load_spell_db(cfg.game_dir.as_deref());
        let engine = Arc::new(Mutex::new(
            Engine::with_game(player.clone(), spells, game).with_settings_dir(paths::config_dir()),
        ));
        let file =
            std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let ident = tail::ident(&file);
        let started = std::time::Instant::now();
        let mut counted = tail::Counted::new(file);
        let lines = {
            let mut e = engine.locked("parse");
            norrlog_core::lines::each_line(std::io::BufReader::new(&mut counted), |l| {
                e.push_line(l)
            })
            .with_context(|| format!("reading {}", path.display()))?
        };
        let read = tail::Mark::taken(path, counted.consumed(), ident);
        let store = Arc::new(Mutex::new(
            store::Store::open_as(&db, &player, &server)
                .with_context(|| format!("opening {}", db.display()))?,
        ));
        if let Err(e) = flush_history(&engine, &store, path, Some(read)) {
            anyhow::bail!("writing the history of {}: {e}", path.display());
        }
        eprintln!("{lines} lines in {:.1}s", started.elapsed().as_secs_f64());
        identity = Some((player, server));
    }
    let Some((player, server)) = identity else {
        anyhow::bail!("none of the logs given could be attributed to a character");
    };

    // The client's own files, on the same sweep the daemon runs every minute.
    // They are where item ids come from, and they are not in any log.
    let ids = dumps::Ids::open(cfg.game_dir.as_deref(), game).map(|mut ids| {
        let sweep = ids.sweep(&dumps::today());
        report_sweep(&sweep, ids.registry().items.len(), ids.path());
        ids
    });
    if ids.is_none() {
        eprintln!("[norrlogd] item ids: no record open for {}", game.slug());
    } else if cfg.game_dir.is_none() {
        eprintln!("[norrlogd] item ids: no --game-dir, so no dumps were read this run");
    }
    if ids.is_some() && game != Game::EverQuestLegends {
        eprintln!(
            "[norrlogd] item ids: kept in {}'s record, and not sent: the bundle is Legends'",
            game.slug()
        );
    }

    let who = cfg
        .contributor
        .clone()
        .unwrap_or_else(crate::server::contributor);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let store = store::Store::open_as(&db, &player, &server)?;
    let b = crate::bundle::build(&store, ids.as_ref().map(|i| i.registry()), &who, now)?;
    let p = crate::bundle::preview(&b);
    print_verdicts(&p);

    if let Some(out) = &cfg.bundle_out {
        // Compact, not pretty. This file is meant to *be* the upload -- sent
        // by hand, or mailed to somebody who will send it -- and the site
        // files a bundle under the digest of the bytes it received. Pretty
        // printing would give the same document a different id from the one
        // the collector sends, which is a difference nobody would look for.
        let json = serde_json::to_vec(&b)?;
        // Again, for a link made while the bundle was built, or a dump the
        // client wrote meanwhile.
        refuse_an_input(out, &inputs())?;
        write_replacing(out, &json).with_context(|| format!("writing {}", out.display()))?;
        eprintln!(
            "\n[norrlogd] wrote {} ({} KB of JSON)",
            out.display(),
            json.len().div_ceil(1024)
        );
    }
    Ok(())
}

/// The history database's files: the database and SQLite's own beside it.
fn store_files(db: &Path) -> Vec<PathBuf> {
    let name = db.as_os_str().to_owned();
    let mut files = vec![db.to_path_buf()];
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut n = name.clone();
        n.push(suffix);
        files.push(PathBuf::from(n));
    }
    files
}

/// Refuse to write `out` when it is one of `inputs`: by path, or as the
/// same file under another name (a hard or symbolic link).
fn refuse_an_input(out: &Path, inputs: &[PathBuf]) -> anyhow::Result<()> {
    let id = |p: &Path| std::fs::File::open(p).ok().and_then(|f| tail::ident(&f));
    // A file that is not there yet (a record no sweep has saved) is
    // resolved through its directory, so another spelling of it still
    // matches.
    let resolved = |p: &Path| {
        std::fs::canonicalize(p)
            .ok()
            .or_else(|| {
                let dir = std::fs::canonicalize(p.parent()?).ok()?;
                Some(dir.join(p.file_name()?))
            })
            .unwrap_or_else(|| p.to_path_buf())
    };
    let same_path = |p: &Path| resolved(out) == resolved(p);
    let out_id = id(out);
    for input in inputs {
        if same_path(input) || (out_id.is_some() && id(input) == out_id) {
            anyhow::bail!(
                "{} is {}, which this reads: choose another file to write",
                out.display(),
                input.display()
            );
        }
    }
    Ok(())
}

/// Write `bytes` to `path` through a staging file beside it, renamed into
/// place: a failed write leaves what was there as it was. The staging file
/// is this write's own; see [`files`].
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    files::replace_file(path, bytes)
}

/// The panel's four groups, as text.
///
/// Ordered by consequence rather than by table name, and the deletions first,
/// for the reason `crate::bundle` gives: a table carrying nothing that the
/// bundle has claimed is a deletion, and a tidy zero in an alphabetical list
/// has technically shown that and in practice hidden it.
fn print_verdicts(p: &crate::bundle::Preview) {
    use crate::bundle::Verdict;
    eprintln!();
    eprintln!(
        "  contributor  {}",
        if p.contributor.is_empty() {
            "— not set —"
        } else {
            &p.contributor
        }
    );
    eprintln!("  game         {}", p.game);
    eprintln!(
        "  document     {} rows, {} KB of JSON, {} KB gzipped",
        p.rows,
        p.bytes.div_ceil(1024),
        p.gzip_bytes.div_ceil(1024)
    );
    eprintln!(
        "  claims       {}",
        if p.sources.is_empty() {
            "nothing — every table is added to rather than replaced".to_string()
        } else {
            p.sources.join(", ")
        }
    );
    for (verdict, title) in [
        (Verdict::Deletes, "WOULD DELETE"),
        (Verdict::Replaces, "replaces"),
        (Verdict::Merges, "merges"),
    ] {
        let rows: Vec<&crate::bundle::TableView> =
            p.tables.iter().filter(|t| t.verdict == verdict).collect();
        if rows.is_empty() {
            continue;
        }
        eprintln!("\n  {title}");
        for t in rows {
            eprintln!("    {:<22} {:>8}", t.table, t.rows);
        }
    }
    let absent = p
        .tables
        .iter()
        .filter(|t| t.verdict == Verdict::Absent)
        .count();
    eprintln!("\n  {absent} table(s) left alone: nothing here claims them.");
    for why in &p.blocked {
        eprintln!("\n  NOT SAFE TO SEND: {why}");
    }
}

fn record_out_once(cfg: &Config, log_path: &Path, dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let (player, _server) = Parser::identity_from_filename(&log_path.to_string_lossy())
        .with_context(|| {
            format!(
                "cannot tell whose log {} is. The client names a log \
                 eqlog_<Character>_<server>.txt and nothing inside it states \
                 either.",
                log_path.display()
            )
        })?;
    let game = cfg.game.unwrap_or_else(|| {
        Game::detect(
            [cfg.game_dir.as_deref(), Some(log_path)]
                .into_iter()
                .flatten(),
        )
    });
    // Before anything is written: an aggregate that cannot be folded into
    // fails the run now, not after the per-log files are out.
    read_skills(&dir.join("skills.json"), game)?;
    // The game's recipe books, as the daemon names them, so the tradeskill
    // report tells tools from products the same way. Only those on disk: an
    // export stays offline.
    recipes::load(game);
    // The spell database matters here even though none of the six collectors
    // reads one: class detection does, and the Sky report is gated on which
    // classes you have played. Skipping it would make this run answer a
    // different question from the daemon's.
    let spells = Engine::load_spell_db(cfg.game_dir.as_deref());
    let mut engine = Engine::with_game(player, spells, game).with_settings_dir(paths::config_dir());
    let file =
        std::fs::File::open(log_path).with_context(|| format!("opening {}", log_path.display()))?;
    let start = std::time::Instant::now();
    let lines =
        norrlog_core::lines::each_line(std::io::BufReader::new(file), |l| engine.push_line(l))
            .with_context(|| format!("reading {}", log_path.display()))?;
    // The tag is the log's stem, as it was when a script fetched these off
    // this daemon's API.
    let tag = log_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let reports = engine.record_reports(&tag);
    // Straight from the struct, never through `serde_json::Value`. A `Value`
    // is a sorted map here, so a round trip through one alphabetises every
    // object and the file stops matching the one the rebuild wrote — same
    // bytes, different order, and a diff that is all noise.
    for (what, json) in [
        ("players", serde_json::to_string_pretty(&reports.players)?),
        ("consider", serde_json::to_string_pretty(&reports.consider)?),
        ("faction", serde_json::to_string_pretty(&reports.faction)?),
        ("spots", serde_json::to_string_pretty(&reports.spots)?),
        ("carto", serde_json::to_string_pretty(&reports.carto)?),
        // The other three the rebuild writes per log. These come off the
        // engine's own trackers rather than the record's collectors — it has
        // always had them — and are written here so the same one command
        // covers everything a log gives up.
        ("sky", serde_json::to_string_pretty(&engine.sky_report())?),
        (
            "tasks",
            serde_json::to_string_pretty(&engine.task_report())?,
        ),
        (
            "quests",
            serde_json::to_string_pretty(&engine.task_report())?,
        ),
        (
            "tradeskills",
            serde_json::to_string_pretty(&engine.tradeskill_report())?,
        ),
    ] {
        let p = dir.join(format!("{what}.{tag}.json"));
        std::fs::write(&p, json + "\n").with_context(|| format!("writing {}", p.display()))?;
    }
    // A ceiling is the highest anybody has reached, so it has no log's stem
    // in its name and is folded into whatever is already there — the same
    // rule, and for the same reason, as the rebuild that wrote it before.
    let skills_path = dir.join("skills.json");
    let skills = fold_skills(&skills_path, game, &reports.skills.skills)
        .with_context(|| format!("folding this log's skills into {}", skills_path.display()))?;

    eprintln!(
        "[norrlogd] record: {tag} — {lines} lines in {:.2}s; {} consider(s), \
         {} faction hit(s), {} turn-in(s), {} player(s), {} marker(s), {} spot(s), \
         {} skill(s) into {}",
        start.elapsed().as_secs_f64(),
        reports.consider.considers.len(),
        reports.faction.hits.len(),
        reports.faction.turnins.len(),
        reports.players.players.len(),
        reports.carto.markers.len(),
        reports.spots.spots.len(),
        skills,
        dir.display()
    );
    Ok(())
}

/// One row of a skills aggregate already on disk.
#[derive(serde::Deserialize)]
struct PriorSkill {
    skill: String,
    at_least: u32,
    /// Absent on a row means the document's game.
    game: Option<String>,
}

/// A skills aggregate already on disk: only the part that is merged.
#[derive(serde::Deserialize)]
struct PriorSkills {
    game: Option<String>,
    skills: Vec<PriorSkill>,
}

/// The ceilings already in `path`, by skill, for `game`.
///
/// One directory holds one game's ceilings. The record keys rows on the
/// game, and a ceiling merged by name and stamped with this run's game
/// would file another game's achievement under this one's — an EverQuest
/// Foraging of 124 rewritten as Legends' by a Legends log with no skill
/// lines at all. So an aggregate that says another game, or none, is
/// refused rather than merged.
///
/// Only a file that is not there is an empty aggregate. One that cannot be
/// read, will not parse, or has a row without a name or a value in range is
/// an error: it is the only copy of ceilings from logs that may be gone,
/// and merging around it would write a smaller aggregate over it.
fn read_skills(path: &Path, game: Game) -> anyhow::Result<std::collections::BTreeMap<String, u32>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let prior: PriorSkills = serde_json::from_str(&text).with_context(|| {
        format!(
            "{} is not a skills aggregate this can fold into; move it aside",
            path.display()
        )
    })?;
    let want = record::tag(game);
    let Some(theirs) = prior.game.as_deref() else {
        anyhow::bail!(
            "{} does not say which game its skill ceilings are; move it aside",
            path.display()
        );
    };
    let mut best = std::collections::BTreeMap::new();
    for row in prior.skills {
        let row_game = row.game.as_deref().unwrap_or(theirs);
        if row_game != want {
            anyhow::bail!(
                "{} holds skill ceilings for {row_game:?} and this log is {want:?}; \
                 write each game's record to a directory of its own",
                path.display()
            );
        }
        if row.skill.trim().is_empty() {
            anyhow::bail!("{} has a row with no skill name", path.display());
        }
        let e = best.entry(row.skill).or_insert(0);
        *e = (*e).max(row.at_least);
    }
    Ok(best)
}

/// Fold `seen` into the skills aggregate at `path` and write it back,
/// returning how many skills it holds.
///
/// The read, the merge and the write hold a lock beside the file, so two
/// exports into one directory take turns rather than each writing what it
/// read before the other wrote; the write goes through a staging file of
/// its own and a rename, so a failed one leaves the old aggregate whole.
fn fold_skills(path: &Path, game: Game, seen: &[record::SkillRow]) -> anyhow::Result<usize> {
    let _turn = files::lock_beside(path)?;
    let mut best = read_skills(path, game)?;
    for s in seen {
        let e = best.entry(s.skill.clone()).or_insert(0);
        *e = (*e).max(s.at_least);
    }
    let skills = record::SkillsReport {
        note: record::SKILLS_NOTE,
        source: "logs",
        game: record::tag(game),
        skills: best
            .into_iter()
            .map(|(skill, at_least)| record::SkillRow {
                skill,
                at_least,
                game: record::tag(game),
            })
            .collect(),
    };
    files::replace_file(
        path,
        (serde_json::to_string_pretty(&skills)? + "\n").as_bytes(),
    )?;
    Ok(skills.skills.len())
}

fn adopt_item_ids_once(cfg: &Config, legacy: &Path) -> anyhow::Result<()> {
    let game = cfg.game.unwrap_or_else(|| {
        Game::detect(
            [cfg.game_dir.as_deref(), cfg.log.as_deref()]
                .into_iter()
                .flatten(),
        )
    });
    let Some(mut ids) = dumps::Ids::open(cfg.game_dir.as_deref(), game) else {
        anyhow::bail!(
            "no config directory to keep an item-id record in; set HOME or XDG_CONFIG_HOME"
        );
    };
    let (taken, corrected) = ids
        .adopt(legacy)
        .with_context(|| format!("adopting {}", legacy.display()))?;
    eprintln!(
        "[norrlogd] item ids: adopted {taken} id(s) from {} — {corrected} of them had grades \
         a loot filter saw on a corpse filed as grades somebody held, and now say seen",
        legacy.display()
    );
    if cfg.game_dir.is_none() {
        eprintln!(
            "[norrlogd] item ids: nothing swept — pass --game-dir to fold the client's \
             current dumps and loot filters on top"
        );
    }
    let sweep = ids.sweep(&dumps::today());
    report_sweep(&sweep, ids.registry().items.len(), ids.path());
    Ok(())
}

/// Say what a sweep of the game folder found.
///
/// Always, including when it found nothing new: a fold that quietly does
/// nothing and a fold that is not running look identical from outside, and
/// this record is one nobody checks until an id is missing from it.
fn report_sweep(sweep: &dumps::Sweep, held: usize, path: &Path) {
    if sweep.changed_anything() {
        eprintln!(
            "[norrlogd] item ids: folded {} — {} new, {} updated, {held} on file in {}",
            sweep.folded.join(", "),
            sweep.added,
            sweep.updated,
            path.display()
        );
    } else {
        eprintln!(
            "[norrlogd] item ids: {held} on file, {} source(s) already folded",
            sweep.looked_at
        );
    }
    for note in &sweep.notes {
        eprintln!("[norrlogd] item ids: {note}");
    }
    for bad in &sweep.failures {
        eprintln!("[norrlogd] item ids: {bad}");
    }
}

/// Re-examine the game folder while the daemon runs.
///
/// A player types `/outputfile inventory` mid-session and expects the record
/// to know about it without restarting anything. Quiet unless something was
/// actually folded — see `report_sweep` for why the startup pass is not.
/// Catch the logs the daemon is not following up, on a timer.
///
/// See [`crate::catchup`] for why this is a sweep rather than a tailer per
/// log. Runs once at startup after a short delay and then on the interval:
/// the delay is so a daemon that has just started does not compete with its
/// own initial parse of the followed log, which is the expensive one.
///
/// Failures are printed and the loop continues. A log that cannot be read is
/// one log, and taking the sweep down with it would silently stop the others.
fn spawn_log_catchup(
    dir: PathBuf,
    followed: PathBuf,
    db: PathBuf,
    game_dir: Option<PathBuf>,
    game: Game,
) {
    tokio::spawn(async move {
        tokio::time::sleep(catchup::FIRST_SWEEP_AFTER).await;
        loop {
            let (dir, followed, db, game_dir) =
                (dir.clone(), followed.clone(), db.clone(), game_dir.clone());
            // On a blocking thread: this parses a file, which is CPU-bound and
            // synchronous, and a long catch-up on the async runtime would stall
            // every request the daemon is serving.
            let caught = tokio::task::spawn_blocking(move || {
                // The watermarks are read once, through a store of their own,
                // rather than borrowing the daemon's -- that one is locked by
                // the follower for the length of every batch it ingests.
                let marks = catchup::watermarks(&db);
                catchup::sweep(&dir, &followed, &db, game_dir.as_deref(), game, &|p| {
                    marks.get(p).copied().unwrap_or_default()
                })
            })
            .await
            .unwrap_or_default();
            for c in &caught {
                eprintln!(
                    "[norrlogd] caught up {} ({} on {}): {} line(s), {} MB, {:.1}s",
                    c.path,
                    c.player,
                    c.server,
                    c.lines,
                    (c.to - c.from) / 1_048_576,
                    c.seconds,
                );
            }
            tokio::time::sleep(catchup::SWEEP_INTERVAL).await;
        }
    });
}

/// How often the class being played is looked at for its AA recasts.
const AA_LOOK: std::time::Duration = std::time::Duration::from_secs(30);
/// How long to wait before asking again for a class eqdb did not answer
/// for (no AA section yet, or unreachable).
const AA_RETRY: std::time::Duration = std::time::Duration::from_secs(3600);

/// Give the engine the AA recasts of the class being played, from eqdb,
/// once per class: the server holds AA recasts and the log says them only
/// after an ability is pressed early. The engine is only tried, never
/// waited on, as the tray's zone is: the first read holds it for minutes.
fn spawn_aa_recasts(engine: Arc<Mutex<Engine>>, itemdb: Arc<crate::itemdb::ItemDb>) {
    if itemdb.off() {
        return;
    }
    tokio::spawn(async move {
        let mut given = std::collections::HashSet::new();
        let mut asked: std::collections::HashMap<norrlog_core::class::Class, std::time::Instant> =
            std::collections::HashMap::new();
        loop {
            tokio::time::sleep(AA_LOOK).await;
            let class = match engine.try_lock() {
                Ok(e) => e.played_class(),
                Err(_) => continue,
            };
            let Some(class) = class.filter(|c| !given.contains(c)) else {
                continue;
            };
            if asked.get(&class).is_some_and(|at| at.elapsed() < AA_RETRY) {
                continue;
            }
            asked.insert(class, std::time::Instant::now());
            let Some(recasts) = itemdb.aa_recasts(class.index() + 1).await else {
                continue;
            };
            let engine = Arc::clone(&engine);
            let set = tokio::task::spawn_blocking(move || {
                engine.locked("engine").set_aa_recasts(class, recasts);
            });
            if set.await.is_ok() {
                given.insert(class);
            }
        }
    });
}

fn spawn_id_sweep(ids: Arc<Mutex<dumps::Ids>>, events: broadcast::Sender<norrlog_api::Event>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(dumps::SWEEP_INTERVAL).await;
            let mut guard = ids.locked("item ids");
            let sweep = guard.sweep(&dumps::today());
            if sweep.changed_anything() || !sweep.failures.is_empty() {
                report_sweep(&sweep, guard.registry().items.len(), guard.path());
            }
            if sweep.changed_anything() {
                let _ = events.send(norrlog_api::Event::BagsChanged);
            }
        }
    });
}

/// The zone the tray shows, without waiting on the engine.
///
/// The first read of the log holds the engine for a minute or more. The
/// tray refreshes every few seconds on a runtime worker, and waiting there
/// for the engine parked the worker that was driving the runtime's I/O:
/// from then on no connection was accepted, `/api/hello` included, so the
/// app said the daemon was not answering instead of showing the read's
/// progress. Only a daemon with a tray icon did this. While the engine is
/// busy this answers with the zone it last saw; the next refresh catches up.
#[cfg(any(target_os = "linux", test))]
fn tray_zone(engine: Arc<Mutex<Engine>>) -> Box<dyn Fn() -> Option<String> + Send + Sync> {
    let last = Mutex::new(None::<String>);
    Box::new(move || {
        let mut last = last.locked("tray zone");
        match engine.try_lock() {
            Ok(e) => *last = e.zone_place(),
            Err(std::sync::TryLockError::Poisoned(p)) => *last = p.into_inner().zone_place(),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        last.clone()
    })
}

/// Where durable history lives: `history.db`, one per machine, shared by
/// every character and log the daemon follows.
///
/// Each table says whose rows it holds:
/// - by character and server: `class_levels`, `stated_values`,
///   `spell_grants`, `skills`;
/// - by game, character, server and log (`source`): the record (drops,
///   kills, vendors, considers, faction, coin, forage, players, markers,
///   spots), each log's rows replaced as a whole;
/// - by game: `map_zones`;
/// - by log path: `sources`, how far each log has been read;
/// - by nothing: `encounters`, `boss_kills`, `levels`, `aa_purchases`,
///   `sky_turnins` and `alerts`, which are the machine's as a whole.
fn history_path() -> Option<PathBuf> {
    paths::data_file("history.db")
}

/// Write derived history to the store.
///
/// Every row carries a natural key and is written with REPLACE, so this is
/// safe to call as often as we like: re-flushing unchanged history is a no-op
/// in effect, and a flush that now knows more (a build label that needed later
/// evidence) improves the stored row.
/// Write what the engine has learnt to the history database.
///
/// `whole` says the engine read `path` from its first byte. Drops, vendor
/// prices, the bestiary and the record are written by replacing everything
/// stored for the source, so an engine that saw only part of the log (a
/// `--since` window) must not write them: it would swap the log's totals for
/// the window's. The keyed rows (kills, encounters, levels, AA, grants, Sky)
/// are upserts and safe either way.
///
/// An error means nothing after the failed write was stored, and the caller
/// must not record the source as read.
pub(crate) fn flush_history(
    engine: &Arc<Mutex<Engine>>,
    store: &Arc<Mutex<store::Store>>,
    path: &Path,
    // How much of the log the engine has read, when it read it from the
    // start: `None` for a windowed read, which stores no whole-log totals.
    // Taken by the caller with the engine state being written, never from
    // the file's size now; see `tail::Mark`.
    read: Option<tail::Mark>,
) -> Result<(), String> {
    let whole = read.is_some();
    let (kills, encs, levels, aa) = { engine.locked("engine").history_to_persist() };
    let sky_turn_ins = { engine.locked("engine").sky_turn_ins() };
    let grants = { engine.locked("engine").grants_to_persist() };
    let (drops, tradeskills, game, bestiary, health, record) = {
        let e = engine.locked("engine");
        (
            e.drop_report(),
            e.tradeskill_report(),
            e.game(),
            e.bestiary_report(),
            e.bestiary_health_samples(),
            // Settled but not disturbed: a faction burst straddling this
            // flush stays open in the live collector. See `crate::record`.
            e.record(),
        )
    };
    let source = store::source_key(path);
    let mut st = store.locked("history");
    // A whole read stands for the file, whatever it was called before.
    if let Some(mark) = &read {
        if let Err(e) = st.adopt_aliases(&source, mark) {
            eprintln!("[norrlogd] history write failed: {e}");
            return Err(e.to_string());
        }
    }
    // A bar reading carried over a level-up, so that a restart that does
    // not read back past the level-up still starts from it. Marked saved
    // only once it is; a failed save is tried at the next flush.
    let moved_bar = { engine.locked("engine").moved_xp_bar() };
    if let Some(bar) = moved_bar {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        match st.put_xp_bar(bar, now) {
            Ok(()) => engine.locked("engine").moved_xp_bar_saved(bar),
            Err(e) => {
                eprintln!("[norrlogd] could not save the carried XP bar (tried again later): {e}")
            }
        }
    }
    let keyed = st
        .put_kills(&kills)
        .and_then(|_| {
            if whole {
                st.replace_encounters(&source, &encs)
            } else {
                st.put_encounters(&source, &encs)
            }
        })
        .and_then(|_| st.put_levels(&levels))
        .and_then(|_| st.put_aa(game.slug(), &aa))
        .and_then(|_| st.put_sky_turnins(&sky_turn_ins))
        .and_then(|_| st.put_grants(&grants));
    let written = if whole {
        keyed
            .and_then(|_| st.put_drops(game.slug(), &source, &drops))
            .and_then(|_| st.put_vendors(game.slug(), &source, &tradeskills.prices))
            .and_then(|_| st.put_tradeskills(game.slug(), &source, &tradeskills))
            .and_then(|_| st.put_bestiary(game.slug(), &source, &bestiary, &health))
            .and_then(|_| st.put_record(game, &source, &record))
    } else {
        keyed
    };
    if let Err(e) = written {
        eprintln!("[norrlogd] history write failed: {e}");
        return Err(e.to_string());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // The watermark says the whole log is stored, drops and the rest
    // included, and catch-up skips a log whose watermark is its length. A
    // windowed read stored none of those, so it must not move it: it did, and
    // the loot of a `--since` session never reached the history, because the
    // log looked read once something else was followed. Left where it was,
    // the next sweep reads the log whole.
    if let Some(mark) = read {
        st.note_mark(&source, &mark, now)
    } else {
        st.note_seen(&source, now)
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Run the log follower on its own thread.
///
/// Parsing is CPU-bound and synchronous, so it lives on a dedicated OS thread
/// rather than competing with the async runtime. It publishes a snapshot after
/// each batch and signals listeners.
#[allow(clippy::too_many_arguments)] // the shared state, one handle each
fn spawn_follower_since(
    path: PathBuf,
    since: Option<i64>,
    engine: Arc<Mutex<Engine>>,
    snapshot: Arc<RwLock<engine::Snapshot>>,
    updates: broadcast::Sender<()>,
    events: broadcast::Sender<norrlog_api::Event>,
    store: Option<Arc<Mutex<store::Store>>>,
    life: Arc<crate::server::Life>,
    reading: Option<checkpoint::Reading>,
) {
    // Busy from before the server answers, not from once the log is open:
    // restoring a checkpoint reads the log's covered part back for its
    // tells, and a window first looks for where it starts. Marked later,
    // `/api/hello` said ready and the idle exit could stop the daemon while
    // that was still going. Not while waiting for a log the game has not
    // made yet: that is waiting, not work, and says so on its own.
    let busy = path.exists().then(|| ParseBusy::start(&life));
    std::thread::spawn(move || {
        // EverQuest creates the log at `/log on`, so a chosen log that is not
        // there yet is normal on a first run. Wait for it, and say so: giving
        // up here left the app reading "parsing…" for ever, and never
        // followed the file once the game made it.
        if !path.exists() {
            eprintln!("[norrlogd] waiting for {} to be created", path.display());
            engine.locked("engine").set_log_missing(true);
            publish(&engine, &snapshot, &updates, &events);
            while !path.exists() {
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            engine.locked("engine").set_log_missing(false);
        }
        // Cleared when dropped, however this thread leaves the first read.
        let busy = busy.unwrap_or_else(|| ParseBusy::start(&life));
        #[cfg(test)]
        tests::before_opening(&path);
        // A window is measured from the log's own end, not the wall clock:
        // the two are a timezone apart, and a log last written yesterday would
        // otherwise come back empty.
        let cutoff = since.and_then(|secs| {
            tail::Follower::last_timestamp(&path)
                .ok()
                .flatten()
                .map(|end| end - secs)
        });
        // Only a log read from its start may replace what is stored for it.
        let whole = cutoff.is_none();
        life.set_window(cutoff);
        // A checkpoint stands for the whole log, so a window never uses or
        // writes one.
        let saving = reading
            .filter(|_| whole)
            .and_then(|r| Some((checkpoint::path_for(&path)?, r)));
        let opened = match cutoff {
            Some(c) => tail::Follower::open_since(&path, c),
            None => saving
                .as_ref()
                .and_then(|(at, r)| resume(&engine, at, r, &path, store.as_deref()))
                .map_or_else(|| tail::Follower::open(&path), Ok),
        };
        let mut follower = match opened {
            Ok(f) => f,
            Err(e) => {
                eprintln!("[norrlogd] cannot open {}: {e}", path.display());
                return;
            }
        };

        // Initial pass over the whole file builds history.
        let start = std::time::Instant::now();
        let mut backlog = 0usize;
        // Bytes, for the progress `/api/hello` reports: the line plus the
        // CRLF the client writes, which is close enough to say how far.
        let total = std::fs::metadata(&path).map_or(0, |m| m.len());
        let mut read = follower.position();
        life.parse_progress(read, total);
        // What a checkpoint already covers: where a resumed read starts, or
        // nothing. The writer moves it on as each checkpoint commits.
        let committed = Arc::new(std::sync::atomic::AtomicU64::new(follower.position()));
        let generation = follower.generation();
        // Whether the engine holds exactly the file from its start, every
        // line once: what lets it stand for the whole log in the history and
        // a checkpoint. A read error leaves no gap (the follower rewinds to
        // its last whole line), but until a read reaches the end cleanly the
        // engine holds only a prefix, and a prefix's totals must not replace
        // the whole log's.
        let mut clean = false;
        {
            let mut eng = engine.locked("engine");
            for attempt in 1..=INITIAL_READ_ATTEMPTS {
                match follower.read_available(|line| {
                    eng.push_line(line);
                    backlog += 1;
                    read += line.len() as u64 + 2;
                    if backlog.is_multiple_of(20_000) {
                        life.parse_progress(read, total);
                    }
                }) {
                    Ok(_) => {
                        clean = true;
                        break;
                    }
                    Err(e) => {
                        eprintln!(
                            "[norrlogd] read error at {:.1} MB ({e}); attempt {attempt} of {INITIAL_READ_ATTEMPTS}",
                            follower.position() as f64 / 1e6
                        );
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                }
            }
            if !clean {
                eprintln!(
                    "[norrlogd] following from {:.1} MB without finishing the first read; \
                     its history is not stored, nor a checkpoint made, until a read reaches the end",
                    follower.position() as f64 / 1e6
                );
            }
            eng.set_live(true);
        }
        drop(busy);
        publish(&engine, &snapshot, &updates, &events);
        eprintln!(
            "[norrlogd] parsed {backlog} lines in {:.2}s; following live",
            start.elapsed().as_secs_f64()
        );
        // Replaced or truncated under the first read: the engine holds two
        // files' lines, and stands for neither.
        let mut one_file = follower.generation() == generation;
        let stands_whole = |clean: bool, one_file: bool| whole && clean && one_file;
        if let Some(st) = &store {
            if clean {
                let _ = flush_history(
                    &engine,
                    st,
                    &path,
                    stands_whole(clean, one_file).then(|| follower.mark()),
                );
            }
        }
        if let Some((at, r)) = &saving {
            if stands_whole(clean, one_file)
                && follower.position() != committed.load(Ordering::Acquire)
            {
                save_checkpoint(&engine, at, r, follower.mark(), &committed);
            }
        }

        // Follow.
        let mut last_flush = std::time::Instant::now();
        let mut last_checkpoint = std::time::Instant::now();
        loop {
            std::thread::sleep(tail::POLL_INTERVAL);
            {
                let mut eng = engine.locked("engine");
                let before = follower.generation();
                match follower.read_available(|line| eng.push_line(line)) {
                    // Every line read once, to the end: what the first read
                    // could not finish is finished now.
                    Ok(_) if !clean => {
                        clean = true;
                        eprintln!("[norrlogd] the first read of the log is complete");
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("[norrlogd] read error: {e}"),
                }
                if follower.generation() != before && one_file {
                    one_file = false;
                    // The live view carries on, as one play session; what is
                    // stored for the log waits for a restart, which reads
                    // the new file alone.
                    eprintln!(
                        "[norrlogd] {} was replaced or truncated; its history and \
                         checkpoint are not updated again until norrlogd restarts",
                        path.display()
                    );
                }
                // Time-based alerts. Runs on the quiet polls too — a buff
                // running out while nothing is happening is precisely when a
                // warning earns its keep, and no line marks it.
                eng.tick();
            }
            // Always republish: buff timers count down even with no new lines.
            publish(&engine, &snapshot, &updates, &events);

            // History changes on the scale of minutes, so flushing on the poll
            // interval would be pure write amplification.
            if last_flush.elapsed() >= HISTORY_FLUSH_INTERVAL {
                last_flush = std::time::Instant::now();
                if let Some(st) = &store {
                    // The follower reads on this thread only, so where it
                    // stands now is exactly what the engine has seen.
                    if clean {
                        let _ = flush_history(
                            &engine,
                            st,
                            &path,
                            stands_whole(clean, one_file).then(|| follower.mark()),
                        );
                    }
                }
            }
            if let Some((at, r)) = &saving {
                // Against what the writer committed, not what was asked: a
                // save skipped (one still being written) or failed is asked
                // again at the next interval, though no line has come since.
                if last_checkpoint.elapsed() >= CHECKPOINT_INTERVAL
                    && stands_whole(clean, one_file)
                    && follower.position() != committed.load(Ordering::Acquire)
                {
                    last_checkpoint = std::time::Instant::now();
                    save_checkpoint(&engine, at, r, follower.mark(), &committed);
                }
            }
        }
    });
}

/// The daemon marked busy with the first read of its log, from preparing it
/// (restoring a checkpoint, finding a window's start) to following live;
/// cleared when dropped, on every way out, a panic included.
struct ParseBusy(Arc<crate::server::Life>);

impl ParseBusy {
    fn start(life: &Arc<crate::server::Life>) -> ParseBusy {
        life.set_parsing(true);
        ParseBusy(Arc::clone(life))
    }
}

impl Drop for ParseBusy {
    fn drop(&mut self) {
        self.0.set_parsing(false);
    }
}

/// How many times the first read of a log is tried when it fails part-way,
/// a second apart, before the daemon follows on from where it got to.
const INITIAL_READ_ATTEMPTS: u32 = 3;

/// How often a log being followed is checkpointed, when anything has been
/// read since: a start after a crash reads at most this much again.
const CHECKPOINT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(600);

/// Load the checkpoint for `log` into `engine` and open the log where it
/// stopped, when there is one that still holds; `None` reads the log whole.
///
/// The checkpoint is finished before it is adopted: its tells are read
/// back through the follower's own handle (the file the mark was checked
/// against), and a failure there reads the log whole rather than resume
/// without them. Once adopted, the corrections in the history database are
/// applied over it, since it holds the engine as it was when written.
fn resume(
    engine: &Arc<Mutex<Engine>>,
    at: &Path,
    reading: &checkpoint::Reading,
    log: &Path,
    store: Option<&Mutex<store::Store>>,
) -> Option<tail::Follower> {
    let started = std::time::Instant::now();
    let (mark, saved) = match checkpoint::load(at, &reading.key(), log) {
        Ok(v) => v,
        Err(why) => {
            eprintln!("[norrlogd] checkpoint: not used ({why}); reading the whole log");
            return None;
        }
    };
    match tail::Follower::open_at(log, &mark) {
        Ok(Some(mut f)) => {
            let mut saved = saved;
            if let Err(err) = finish_checkpoint(&mut f, &mut saved) {
                eprintln!(
                    "[norrlogd] checkpoint: could not read the tells back ({err}); reading the whole log"
                );
                return None;
            }
            // History, then the engine, as everywhere else.
            let corrections = store.map(SavedCorrections::read);
            let mut e = engine.locked("engine");
            e.adopt(saved);
            if let Some(c) = &corrections {
                c.apply(&mut e);
            }
            drop(e);
            eprintln!(
                "[norrlogd] checkpoint: resumed {:.1} MB into the log in {:.2}s; reading on from there",
                mark.bytes as f64 / 1e6,
                started.elapsed().as_secs_f64()
            );
            Some(f)
        }
        Ok(None) => {
            eprintln!(
                "[norrlogd] checkpoint: the log changed while it loaded; reading the whole log"
            );
            None
        }
        Err(e) => {
            eprintln!("[norrlogd] checkpoint: could not open the log at its mark ({e}); reading the whole log");
            None
        }
    }
}

/// Read back into a loaded checkpoint what checkpoints leave out, private
/// tells, from the part of the log it covered, through `f`'s handle.
fn finish_checkpoint(f: &mut tail::Follower, saved: &mut Engine) -> std::io::Result<u64> {
    f.read_prefix(|prefix| saved.read_tells(prefix))
}

/// Checkpoint `engine` as read to `mark`. The state is taken under the lock,
/// which is the short part; compressing and writing happen on a thread of
/// their own. One write at a time: a save asked for while one is still
/// going is skipped, and the next interval catches up.
/// Write a checkpoint of the engine as it stands at `mark`, in the
/// background. `committed` is moved to `mark.bytes` once it is on disk, and
/// only then: a skipped or failed save leaves it, so the caller asks again.
fn save_checkpoint(
    engine: &Arc<Mutex<Engine>>,
    at: &Path,
    reading: &checkpoint::Reading,
    mark: tail::Mark,
    committed: &Arc<std::sync::atomic::AtomicU64>,
) {
    use std::sync::atomic::AtomicBool;
    static WRITING: AtomicBool = AtomicBool::new(false);
    if WRITING.swap(true, Ordering::AcqRel) {
        return;
    }
    let started = std::time::Instant::now();
    let encoded = checkpoint::encode(&engine.locked("engine"));
    let held = started.elapsed();
    let encoded = match encoded {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[norrlogd] checkpoint: could not save ({e})");
            WRITING.store(false, Ordering::Release);
            return;
        }
    };
    let key = reading.key();
    let at = at.to_path_buf();
    let committed = Arc::clone(committed);
    std::thread::spawn(move || {
        match checkpoint::write(&at, &key, mark, &encoded) {
            Ok(bytes) => {
                committed.store(mark.bytes, Ordering::Release);
                eprintln!(
                    "[norrlogd] checkpoint: saved {:.1} MB at {:.1} MB into the log (engine held {:.2}s, {:.2}s in all)",
                    bytes as f64 / 1e6,
                    mark.bytes as f64 / 1e6,
                    held.as_secs_f64(),
                    started.elapsed().as_secs_f64()
                )
            }
            Err(e) => eprintln!("[norrlogd] checkpoint: could not save ({e})"),
        }
        WRITING.store(false, Ordering::Release);
    });
}

fn publish(
    engine: &Arc<Mutex<Engine>>,
    snapshot: &Arc<RwLock<engine::Snapshot>>,
    updates: &broadcast::Sender<()>,
    events: &broadcast::Sender<norrlog_api::Event>,
) {
    let (snap, news) = {
        let mut eng = engine.locked("engine");
        (eng.snapshot(SNAPSHOT_RECENT), eng.take_events())
    };
    *snapshot.writing("snapshot") = snap;
    // No receivers is normal (nothing connected yet), so ignore send errors.
    let _ = updates.send(());
    for e in news {
        let _ = events.send(e);
    }
}

#[cfg(test)]
mod tests {
    /// Run when the follower for its path is about to open the log: where a
    /// test holds the preparation (a checkpoint restoring, say) open.
    #[allow(clippy::type_complexity)]
    static BEFORE_OPENING: std::sync::Mutex<
        Option<(std::path::PathBuf, Box<dyn FnOnce() + Send>)>,
    > = std::sync::Mutex::new(None);

    pub(super) fn before_opening(path: &std::path::Path) {
        let mut slot = BEFORE_OPENING.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|(p, _)| p == path) {
            let (_, hook) = slot.take().unwrap();
            drop(slot);
            hook();
        }
    }

    /// From the moment the follower is started until the first read is
    /// done, preparation included, the daemon says it is reading and does
    /// not count as idle; then it does.
    #[test]
    fn preparing_the_first_read_counts_as_reading() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("norrlogd-prep-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("eqlog_Tharn_halas.txt");
        std::fs::write(&log, "[Tue Jul 28 10:00:00 2026] Welcome to EverQuest!\r\n").unwrap();
        let (entered, held) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        *BEFORE_OPENING.lock().unwrap() = Some((
            log.clone(),
            Box::new(move || {
                let _ = entered.send(());
                let _ = released.recv();
            }),
        ));
        let life = Arc::new(crate::server::Life::new(crate::server::tests::test_hello()));
        let engine = Arc::new(Mutex::new(Engine::new(
            "Tharn".to_string(),
            norrlog_core::spell::SpellDb::empty(),
        )));
        let snapshot = Arc::new(RwLock::new(engine.locked("engine").snapshot(1)));
        let (updates, _) = broadcast::channel(4);
        let (events, _) = broadcast::channel(4);
        spawn_follower_since(
            log.clone(),
            None,
            engine,
            snapshot,
            updates,
            events,
            None,
            Arc::clone(&life),
            None,
        );
        held.recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let later = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        assert!(life.hello().parsing.is_some(), "ready while preparing");
        assert!(!life.idle_past(later, 1), "idle while preparing");
        release.send(()).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while life.is_parsing() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            life.hello().parsing.is_none(),
            "still reading after the first read"
        );
        assert!(life.idle_past(later, 1));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A stated level older than the log's newer reading of that class does
    /// not put the class back (as resuming from a checkpoint did, when the
    /// checkpoint had read past the statement); one made after the reading
    /// still holds, as it did for issue #29.
    #[test]
    fn a_stated_level_does_not_overrule_newer_log_evidence() {
        use norrlog_core::class::Class;
        let war = |e: &Engine| {
            e.class_level_report()
                .classes
                .iter()
                .find(|c| c.class == Class::Warrior)
                .map(|c| c.level)
        };
        let who =
            "[Tue Jul 28 15:03:15 2026] [50 WAR/DRU/BRD] Tharn (Ogre) ZONE: Rivervale (rivervale)";
        let reading = norrlog_core::parser::split_timestamp(who).unwrap().0;
        let stated = |at: i64| super::SavedCorrections {
            levels: Some(vec![(Class::Warrior, 20, at)]),
            ..Default::default()
        };
        let mut e = Engine::new("Tharn".to_string(), norrlog_core::spell::SpellDb::empty());
        // Stated before the log's reading, then read through it: a full read.
        stated(reading - 3600).apply(&mut e);
        e.push_line(who);
        assert_eq!(war(&e), Some(50));
        // The same statement over that engine, as a resume applies it.
        stated(reading - 3600).apply(&mut e);
        assert_eq!(war(&e), Some(50), "the older statement put it back");
        // Stated after the reading: the player's word holds.
        stated(reading + 60).apply(&mut e);
        assert_eq!(war(&e), Some(20));
    }

    /// The same for a class the log showed but the character never
    /// declared and does not have loaded: the class-level report leaves it
    /// out, so the check could not see the newer reading and the older
    /// statement put the class back.
    #[test]
    fn a_stated_level_does_not_overrule_an_undeclared_classs_evidence() {
        use norrlog_core::class::Class;
        let druid = |e: &Engine| e.class_level(Class::Druid).map(|c| c.level);
        let lines = [
            "[Tue Jul 28 15:00:00 2026] [30 WAR/BRD/SHM] Tharn (Ogre)",
            "[Tue Jul 28 15:05:00 2026] You have completed achievement: Druid's Combat Proficiency, Level 40",
        ];
        let reading = norrlog_core::parser::split_timestamp(lines[1]).unwrap().0;
        let stated = |at: i64| super::SavedCorrections {
            levels: Some(vec![(Class::Druid, 20, at)]),
            ..Default::default()
        };
        let mut e = Engine::new("Tharn".to_string(), norrlog_core::spell::SpellDb::empty());
        for l in lines {
            e.push_line(l);
        }
        assert!(
            e.class_level_report()
                .classes
                .iter()
                .all(|c| c.class != Class::Druid),
            "the fixture needs a class the report leaves out"
        );
        assert_eq!(druid(&e), Some(40));
        stated(reading - 3600).apply(&mut e);
        assert_eq!(druid(&e), Some(40), "the older statement put it back");
        stated(reading + 60).apply(&mut e);
        assert_eq!(druid(&e), Some(20));
    }

    /// The committed mark moves only when a checkpoint is on disk: a save
    /// that fails leaves it, so the follow loop asks again though the log
    /// has not grown.
    #[test]
    fn a_checkpoint_counts_as_saved_only_once_written() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let dir = std::env::temp_dir().join(format!("norrlogd-ckpt-commit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("eqlog_Tharn_halas.txt");
        std::fs::write(&log, "[Tue Jul 28 10:00:00 2026] Welcome to EverQuest!\r\n").unwrap();
        let engine = Arc::new(Mutex::new(Engine::new(
            "Tharn".to_string(),
            norrlog_core::spell::SpellDb::empty(),
        )));
        let reading = super::checkpoint::Reading {
            log: log.clone(),
            player: "Tharn".into(),
            game: norrlog_core::game::Game::EverQuestLegends,
            loaded: Default::default(),
        };
        let mut f = super::tail::Follower::open(&log).unwrap();
        f.read_available(|_| {}).unwrap();
        let mark = f.mark();
        let committed = Arc::new(AtomicU64::new(0));
        let settle = |c: &AtomicU64, want: u64| {
            for _ in 0..200 {
                if c.load(Ordering::Acquire) == want {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            false
        };

        // Into a directory that is a file: the write fails.
        std::fs::write(dir.join("blocked"), "").unwrap();
        let bad = dir.join("blocked").join("a.ckpt");
        super::save_checkpoint(&engine, &bad, &reading, mark, &committed);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(committed.load(Ordering::Acquire), 0, "nothing was saved");

        let good = dir.join("a.ckpt");
        super::save_checkpoint(&engine, &good, &reading, mark, &committed);
        assert!(settle(&committed, mark.bytes), "saved, so committed");
        assert!(good.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A bar carried over a level-up that the database refuses stays to be
    /// saved, and the next flush saves it.
    #[test]
    fn a_carried_bar_the_database_refused_is_saved_at_the_next_flush() {
        let dir = std::env::temp_dir().join(format!("norrlogd-carried-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("history.db");
        let log = dir.join("eqlog_Tharn_halas.txt");
        let store = Arc::new(Mutex::new(
            store::Store::open_as(&db, "Tharn", "halas").unwrap(),
        ));
        let engine = Arc::new(Mutex::new(Engine::new(
            "Tharn".to_string(),
            norrlog_core::spell::SpellDb::empty(),
        )));
        {
            let mut e = engine.locked("engine");
            for l in [
                "[Tue Jul 28 14:00:00 2026] You have gained a level! Welcome to level 20!",
                "[Tue Jul 28 14:01:00 2026] You gain experience! (3.000%)",
            ] {
                e.push_line(l);
            }
            e.set_xp_bar(Some(97.0)).unwrap();
            for l in [
                "[Tue Jul 28 14:05:00 2026] You have gained a level! Welcome to level 21!",
                "[Tue Jul 28 14:05:00 2026] You gain experience! (4.000%)",
            ] {
                e.push_line(l);
            }
            assert!(e.moved_xp_bar().is_some(), "carried over the level");
        }
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.execute_batch("ALTER TABLE stated_values RENAME TO hidden")
            .unwrap();
        let _ = flush_history(&engine, &store, &log, None);
        assert!(
            engine.locked("engine").moved_xp_bar().is_some(),
            "refused, so still to be saved"
        );
        raw.execute_batch("ALTER TABLE hidden RENAME TO stated_values")
            .unwrap();
        let _ = flush_history(&engine, &store, &log, None);
        assert_eq!(engine.locked("engine").moved_xp_bar(), None);
        let saved = store.locked("history").xp_bar().unwrap().unwrap();
        assert_eq!(saved.level, 21);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An export named as one of its inputs, directly or through a hard link,
    /// is refused, and the input is left alone.
    #[test]
    fn a_bundle_is_not_written_over_what_it_reads() {
        let dir = std::env::temp_dir().join(format!("norrlogd-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("eqlog_Tharn_halas.txt");
        std::fs::write(&log, "[Tue Jul 28 10:00:00 2026] Welcome to EverQuest!\n").unwrap();
        let db = dir.join("history.db");
        std::fs::write(&db, "").unwrap();
        let inputs: Vec<PathBuf> = std::iter::once(log.clone())
            .chain(store_files(&db))
            .collect();
        let linked = dir.join("bundle.json");
        std::fs::hard_link(&log, &linked).unwrap();
        for out in [
            log.clone(),
            dir.join(".").join("eqlog_Tharn_halas.txt"),
            linked,
            db.clone(),
        ] {
            assert!(refuse_an_input(&out, &inputs).is_err(), "{}", out.display());
        }
        // An input not written yet, named another way.
        let record = dir.join("item-ids.everquest.json");
        let with_record: Vec<PathBuf> = inputs.iter().cloned().chain([record]).collect();
        let spelled = dir.join(".").join("item-ids.everquest.json");
        assert!(refuse_an_input(&spelled, &with_record).is_err());
        let fine = dir.join("out.json");
        assert!(refuse_an_input(&fine, &inputs).is_ok());
        write_replacing(&fine, b"{}").unwrap();
        assert_eq!(std::fs::read(&fine).unwrap(), b"{}");
        // Failing (a directory where the file goes) leaves no staging file.
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(blocked.join("x")).unwrap();
        assert!(write_replacing(&blocked, b"{}").is_err());
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty());
        assert!(std::fs::read_to_string(&log).unwrap().contains("Welcome"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A staging name another process left behind is not this export's to
    /// remove, even when creating its own staging file runs into it.
    #[test]
    fn a_bundle_write_leaves_a_staging_file_it_did_not_make() {
        let dir = std::env::temp_dir().join(format!("norrlogd-staging-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("bundle.json");
        let theirs = dir.join(format!(".bundle.json.{}.tmp", std::process::id()));
        std::fs::write(&theirs, b"another writer's").unwrap();
        write_replacing(&out, b"{}").unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"{}");
        assert_eq!(std::fs::read(&theirs).unwrap(), b"another writer's");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The help promises only what ships: the bundled item data is empty, so
    /// it must not say tooltips fall back to it.
    #[test]
    fn the_help_does_not_promise_bundled_item_data() {
        assert!(pages_have_no_bundled_items());
        let help = HELP.to_lowercase().replace(char::is_whitespace, " ");
        assert!(!help.contains("bundled"), "{HELP}");
        assert!(help.contains("never required"));
    }

    fn pages_have_no_bundled_items() -> bool {
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(
            crate::server::WIKI_ITEMS_FOR_TESTS,
        )
        .is_ok_and(|m| m.is_empty())
    }

    /// The tray asks for the zone before the server starts. With the first
    /// read holding the engine, that ask must not wait for it.
    #[test]
    fn the_tray_zone_does_not_wait_on_a_busy_engine() {
        let engine = Arc::new(Mutex::new(Engine::new(
            "Tharn".to_string(),
            norrlog_core::spell::SpellDb::empty(),
        )));
        let zone = super::tray_zone(Arc::clone(&engine));
        let held = engine.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(zone()).unwrap());
        let got = rx.recv_timeout(std::time::Duration::from_secs(2));
        drop(held);
        assert_eq!(got, Ok(None), "answered at once, with nothing seen yet");
    }

    use super::*;

    fn args(a: &[&str]) -> Result<Config, String> {
        parse_args_from(a.iter().map(|s| s.to_string()), None)
    }

    /// A value left off, or a bad port, stops the daemon before it starts,
    /// rather than becoming absent (and following the log) or the default.
    #[test]
    fn missing_values_and_bad_ports_are_refused() {
        for bad in [
            &["--log", "x.txt", "--record-out"][..],
            &["--record-out", "--log", "x.txt"],
            &["--port", "88o"],
            &["--port", "0"],
            &["--port", "70000"],
            &["--port"],
            &["--idle-exit", "soon"],
            &["--game", "wow"],
            &["--frobnicate"],
        ] {
            assert!(args(bad).is_err(), "{bad:?} was accepted");
        }
        let cfg = args(&[
            "--log",
            "x.txt",
            "--port",
            "8791",
            "--record-out",
            "out",
            "--idle-exit",
            "5",
        ])
        .unwrap();
        assert_eq!(cfg.port, 8791);
        assert_eq!(cfg.record_out.as_deref(), Some(std::path::Path::new("out")));
        assert_eq!(cfg.idle_exit, Some(5));
        assert_eq!(args(&[]).unwrap().port, DEFAULT_PORT);
    }

    #[test]
    fn explicit_log_wins_over_directory() {
        let cfg = Config {
            log: Some(PathBuf::from("/tmp/eqlog_Tharn_test.txt")),
            logs_dir: Some(PathBuf::from("/nonexistent")),
            game_dir: None,
            port: DEFAULT_PORT,
            game: None,
            since: None,
            eqdb: DEFAULT_EQDB.iter().map(|s| s.to_string()).collect(),
            idle_exit: None,
            shots: None,
            no_tray: false,
            adopt_item_ids: None,
            record_out: None,
            logs: Vec::new(),
            bundle_out: None,
            contributor: None,
        };
        assert_eq!(
            resolve_log(&cfg).unwrap(),
            PathBuf::from("/tmp/eqlog_Tharn_test.txt")
        );
    }

    #[test]
    fn missing_log_and_dir_is_an_error() {
        let cfg = Config {
            log: None,
            logs_dir: None,
            game_dir: None,
            port: DEFAULT_PORT,
            game: None,
            since: None,
            eqdb: DEFAULT_EQDB.iter().map(|s| s.to_string()).collect(),
            idle_exit: None,
            shots: None,
            no_tray: false,
            adopt_item_ids: None,
            record_out: None,
            logs: Vec::new(),
            bundle_out: None,
            contributor: None,
        };
        assert!(resolve_log(&cfg).is_err());
    }

    #[test]
    fn player_name_comes_from_the_filename() {
        assert_eq!(
            Parser::player_from_filename("/x/eqlog_Tharn_freeport.txt").as_deref(),
            Some("Tharn")
        );
    }
    /// A small vocabulary on purpose: the picker offers these and nothing
    /// else, so accepting `90m` would mean a setting it cannot show.
    #[test]
    fn the_load_window_accepts_what_the_picker_offers() {
        assert_eq!(parse_since("2h"), Some(Some(7_200)));
        assert_eq!(parse_since("8h"), Some(Some(28_800)));
        assert_eq!(parse_since("1d"), Some(Some(86_400)));
        assert_eq!(parse_since("2d"), Some(Some(172_800)));
        assert_eq!(parse_since("all"), Some(None));
        assert_eq!(parse_since(""), Some(None));
        assert_eq!(parse_since("ALL"), Some(None));
        // Rejected rather than quietly reinterpreted.
        assert_eq!(parse_since("90m"), None);
        assert_eq!(parse_since("0h"), None);
        assert_eq!(parse_since("-2h"), None);
        assert_eq!(parse_since("h"), None);
        assert_eq!(parse_since("banana"), None);
        assert_eq!(parse_since("+2h"), None);
        // Not a byte boundary before the last character, and not a panic.
        assert_eq!(parse_since("é"), None);
        assert_eq!(parse_since("2日"), None);
        // Overflowing or absurd windows are refused, not wrapped.
        assert_eq!(parse_since("9223372036854775807h"), None);
        assert_eq!(parse_since("9223372036854775807d"), None);
        assert_eq!(parse_since("106752000000000d"), None);
        assert_eq!(parse_since("3650d"), Some(Some(3650 * 86_400)));
        assert_eq!(parse_since("3651d"), None);
    }
}

#[cfg(test)]
mod cli_tests;
