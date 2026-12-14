//! Embeds norrlogd.exe's version resource on Windows (see
//! packaging/windows/versioninfo.rs), and fingerprints the daemon's side of the code that
//! decides what a log line means, for the startup checkpoint.

include!("../../packaging/build_number.rs");
include!("../../packaging/windows/versioninfo.rs");

fn main() {
    let version = build_version();
    println!("cargo:rustc-env=NORRLOG_VERSION={version}");
    println!("cargo:rustc-env=NORRLOG_ENGINE_HASH={:016x}", engine_hash());
    embed_version_info("Norrlog daemon", "norrlogd.exe", None, &version);
}

/// Files in norrlogd/src that never touch what the engine holds: serving,
/// the tray, updates and the like. Everything else in
/// it counts, so a new module counts until it is named here.
const NOT_ENGINE: &[&str] = &[
    "main.rs",
    "server.rs",
    "tray.rs",
    "update.rs",
    "search.rs",
    "logring.rs",
    "locks.rs",
    "catchup.rs",
];

/// A fingerprint of norrlogd's engine-facing side and the locked versions of
/// everything else it is built with (see [`others_locked`]). The engine's
/// own crates fingerprint themselves (`norrlog_engine::FINGERPRINT`, which
/// holds however they were fetched, a local checkout included), and the
/// checkpoint key combines the two. A checkpoint is used only by a build
/// with the same key, so a build that changes none of it (the app, the
/// server, a release that only bumps the version) keeps the last one.
fn engine_hash() -> u64 {
    let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let mut files = Vec::new();
    println!("cargo:rerun-if-changed=src");
    if let Ok(rd) = std::fs::read_dir(root.join("crates/norrlogd/src")) {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_file() && name.ends_with(".rs") && !NOT_ENGINE.contains(&name.as_str()) {
                files.push(p);
            }
        }
    }
    println!("cargo:rerun-if-changed=../../Cargo.lock");
    files.sort();
    // FNV-1a over each file's path (from the root) and contents.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for f in &files {
        let rel = f
            .strip_prefix(&root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        eat(rel.as_bytes());
        eat(&[0]);
        eat(&std::fs::read(f).unwrap_or_default());
        eat(&[0]);
    }
    eat(b"Cargo.lock\0");
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
    eat(others_locked(&lock).as_bytes());
    h
}

/// The lock file without this project's own packages: Norrlog's crates and
/// the engine's. Their versions and the engine's commit change with every
/// release, and say nothing about what a line means: the engine's code is
/// fingerprinted on its own (`norrlog_engine::FINGERPRINT`), and norrlogd's
/// above. Every other dependency counts as locked.
fn others_locked(lock: &str) -> String {
    let mut out = String::new();
    for block in lock.split("\n[[package]]\n").skip(1) {
        let ours = block
            .lines()
            .find_map(|l| l.strip_prefix("name = \""))
            .is_some_and(|n| n.starts_with("norrlog"));
        if !ours {
            out.push_str(block);
            out.push('\n');
        }
    }
    out
}
