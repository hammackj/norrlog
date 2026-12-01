// Included by the build scripts of norrlog and norrlogd (`include!`), so the
// app and the daemon report the same version.
//
// The workspace version is the public one, 0.X.0. A build made here between
// releases adds how many commits have landed since that version was set:
// 0.2.0 and then 0.2.1, 0.2.2, ... with every commit, so two local builds can
// be told apart at a glance. The count resets when the version is bumped.
//
// A release build sets NORRLOG_BUILD_NUMBER=0: what it ships is the tagged
// version exactly, and signing checks the Windows version resource against
// the tag. A checkout with no git, or too shallow to find the bump, counts 0.

/// The version to report: the workspace version, its last part raised by
/// the build number. Also tells Cargo when to work it out again.
fn build_version() -> String {
    println!("cargo:rerun-if-env-changed=NORRLOG_BUILD_NUMBER");
    let public = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let n = match std::env::var("NORRLOG_BUILD_NUMBER") {
        Ok(v) => v.trim().parse::<u32>().unwrap_or(0),
        Err(_) => commits_since_bump(&public).unwrap_or(0),
    };
    let mut parts: Vec<u32> = public
        .split(['-', '+'])
        .next()
        .unwrap_or("0.0.0")
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect();
    parts.resize(3, 0);
    format!("{}.{}.{}", parts[0], parts[1], parts[2] + n)
}

/// Commits on HEAD after the one that set `version` in the workspace's
/// Cargo.toml.
fn commits_since_bump(version: &str) -> Option<u32> {
    let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").ok()?).join("../..");
    let git = |args: &[&str]| -> Option<String> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    // Moves with every commit, checkout and reset, in a worktree too.
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        for f in ["HEAD", "logs/HEAD"] {
            println!("cargo:rerun-if-changed={dir}/{f}");
        }
    }
    println!("cargo:rerun-if-changed=../../Cargo.toml");
    let needle = format!("version = \"{version}\"");
    let bump = git(&["log", "-1", "--format=%H", "-S", &needle, "--", "Cargo.toml"])?;
    if bump.is_empty() {
        return None;
    }
    git(&["rev-list", "--count", &format!("{bump}..HEAD")])?
        .parse()
        .ok()
}
