//! The logs read, the daemon's own log, the contributor bundle and updates.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct DaemonLogQuery {
    #[serde(default)]
    pub(super) since: u64,
}

/// `GET /api/daemon-log?since=N`: this daemon's own stderr, from line N.
pub(super) async fn daemon_log(Query(q): Query<DaemonLogQuery>) -> Json<norrlog_api::DaemonLog> {
    Json(crate::logring::since(q.since))
}

/// `GET /api/logs/status` — every log in the folder and how much of it has been read.
///
/// One log is followed and the rest are swept on a timer, so "is this log
/// being read" no longer has a single answer, and the number that matters is
/// per log: how far behind the parser is on each. `behind` is the whole point
/// — a log nothing has ever opened reports its own size, which is the loudest
/// possible way to say so.
///
/// The watermarks come from the history database rather than from the running
/// engine, because that is what the sweep reads and writes; an engine's own
/// position would answer for the followed log and invent zeroes for the rest.
/// An unreadable database yields no marks, so every log reads as unparsed —
/// wrong in the direction that sends somebody to look, which is the right one.
pub(super) async fn logs_status(State(state): State<AppState>) -> impl IntoResponse {
    let Some(dir) = crate::catchup::folder(state.logs_dir.as_deref(), &state.log_path) else {
        return Json(serde_json::json!({ "logs": [], "why": "no folder to look in" }));
    };
    let marks = match crate::history_path() {
        Some(db) => crate::catchup::watermarks_seen(&db),
        None => Default::default(),
    };
    let logs = crate::catchup::status(&dir, &state.log_path, &|p| {
        marks.get(p).copied().unwrap_or((0, 0))
    });
    Json(serde_json::json!({
        "dir": dir.to_string_lossy(),
        "every": crate::catchup::SWEEP_INTERVAL.as_secs(),
        "logs": logs,
    }))
}

// ---------------------------------------------------------------------------
// The bundle
// ---------------------------------------------------------------------------
//
// The bundle this daemon builds from its history. The eqldb collector
// fetches it from `/api/bundle`, previews it and sends it; see
// `crate::bundle` for what building it involves.

/// Where the contributor's name is kept.
///
/// The config directory, with the hand-made state, because that is what it is:
/// nothing derives it and nothing can regenerate it. Deliberately not taken
/// from the upload token — a name assigned from a credential is not an
/// attribution, and rows filed under the wrong one cannot be told apart
/// afterwards.
pub(super) fn contributor_path() -> Option<std::path::PathBuf> {
    crate::paths::config_file("contributor")
}

pub fn contributor() -> String {
    contributor_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// The bundle as it stands right now.
///
/// Built for the panel and built again for the send, rather than built once
/// and held. A bundle is a statement about what this machine knows *at the
/// moment it was written*, and sending one a person looked at ten minutes ago
/// would send a document that no longer describes anything. The cost is one
/// pass over the record; the alternative is a cache whose staleness nobody
/// can see.
pub(super) fn build_current(state: &AppState) -> Result<norrlog_core::bundle::Bundle, String> {
    let store = state
        .store
        .as_ref()
        .ok_or("no history database, so there is nothing to send")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // The registry is cloned out from under its lock rather than held across
    // the build: the sweep thread wants it back every minute.
    let ids = state
        .ids
        .as_ref()
        .map(|i| i.locked("item ids").registry().clone());
    let st = store.locked("bundle");
    crate::bundle::build(&st, ids.as_ref(), &contributor(), now).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Screenshots wanted
// ---------------------------------------------------------------------------
//
// eqdb publishes the items it still has no tooltip or icon for. It takes no
// filters and answers with the whole list, so it is fetched here — once, and
// cached — rather than by each panel that wants it. Going through the daemon
// also keeps the window's content-security policy closed to remote origins,
// the same reason item lookups come this way.
//
// Cross-referencing against loot happens here too, so the window and the
// overlay cannot disagree about whether an item is worth photographing.

// ---------------------------------------------------------------------------
// Alerts
// ---------------------------------------------------------------------------

/// The log files available to follow.
///
/// Listed from the directory of the log currently being followed, so it works
/// whether the daemon was pointed at a file or a directory. Only `eqlog_*.txt`
/// counts: the client writes several other files into the same folder and none
/// of them are combat logs.
pub(super) async fn logs(State(s): State<AppState>) -> Json<serde_json::Value> {
    let dir = s
        .logs_dir
        .clone()
        .or_else(|| s.log_path.parent().map(|p| p.to_path_buf()));
    let mut out: Vec<serde_json::Value> = Vec::new();
    if let Some(dir) = &dir {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let path = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                if !(name.starts_with("eqlog_") && name.ends_with(".txt")) {
                    continue;
                }
                let md = e.metadata().ok();
                let modified = md
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                // The client names the file after the character and server,
                // which is the only place the daemon learns either from.
                let ident = norrlog_core::Parser::identity_from_filename(&name);
                out.push(serde_json::json!({
                    "path": path.to_string_lossy(),
                    "name": name,
                    "character": ident.as_ref().map(|(c, _)| c.clone()),
                    "server": ident.as_ref().map(|(_, sv)| sv.clone()),
                    "bytes": md.as_ref().map(|m| m.len()).unwrap_or(0),
                    "modified": modified,
                    "current": path == s.log_path,
                }));
            }
        }
    }
    // Most recently written first: the one you just played is the one you
    // most likely want.
    out.sort_by(|a, b| b["modified"].as_i64().cmp(&a["modified"].as_i64()));
    // Who the history already holds records for, so switching logs shows what
    // is kept separately rather than implying one merged pile.
    let (mut known, mut following) = (Vec::new(), serde_json::Value::Null);
    if let Some(store) = &s.store {
        if let Ok(store) = store.lock() {
            let (c, sv) = store.identity();
            following = serde_json::json!({"character": c, "server": sv});
            if let Ok(rows) = store.characters() {
                known = rows
                    .into_iter()
                    .map(|(c, sv, n)| {
                        serde_json::json!({
                            "character": c, "server": sv, "kills": n,
                        })
                    })
                    .collect();
            }
        }
    }
    Json(serde_json::json!({
        "dir": dir.map(|d| d.to_string_lossy().to_string()),
        "current": s.log_path.to_string_lossy(),
        "following": following,
        "characters": known,
        "logs": out,
    }))
}

/// `GET /api/update/latest`: the newest published release of the app.
pub(super) async fn get_update_latest() -> Response {
    let answer = match crate::update::latest().await {
        Ok(release) => norrlog_api::LatestRelease {
            release,
            error: None,
        },
        Err(e) => norrlog_api::LatestRelease {
            release: None,
            error: Some(e),
        },
    };
    Json(answer).into_response()
}

/// `POST /api/update/fetch`: download a file of the newest release and its
/// signature into the data directory, for the app to check and install.
pub(super) async fn post_update_fetch(Json(req): Json<norrlog_api::FetchUpdate>) -> Response {
    let Some(dir) = crate::paths::data_file("updates") else {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, "no data directory");
    };
    match crate::update::fetch(&req.tag, &req.asset, &dir).await {
        Ok(got) => Json(got).into_response(),
        Err(e) => api_error(StatusCode::BAD_GATEWAY, e),
    }
}

/// `GET /api/bundle`: the export document as it stands, for the collector to
/// check and send. The daemon builds it because the history it is built from
/// is the daemon's; sending it is the collector's business.
pub(super) async fn api_bundle(State(s): State<AppState>) -> Response {
    match build_current(&s) {
        Ok(b) => Json(b).into_response(),
        Err(e) => api_error(StatusCode::SERVICE_UNAVAILABLE, e),
    }
}
