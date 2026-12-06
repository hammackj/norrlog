//! Embeds norrlogd.exe's version resource on Windows (see
//! packaging/windows/versioninfo.rs), and fingerprints the code that decides
//! what a log line means, for the startup checkpoint.

include!("../../packaging/build_number.rs");
include!("../../packaging/windows/versioninfo.rs");

fn main() {
    let version = build_version();
    println!("cargo:rustc-env=NORRLOG_VERSION={version}");
    println!("cargo:rustc-env=NORRLOG_ENGINE_HASH={:016x}", engine_hash());
    embed_version_info("Norrlog daemon", "norrlogd.exe", None, &version);
}

/// Files in norrlogd/src that never touch what the engine holds: serving,
/// the tray, updates, packet collection and the like. Everything else in
/// it counts, so a new module counts until it is named here.
const NOT_ENGINE: &[&str] = &[
    "main.rs",
    "server.rs",
    "collect.rs",
    "tray.rs",
    "update.rs",
    "bundle.rs",
    "dumps.rs",
    "search.rs",
    "logring.rs",
    "locks.rs",
    "catchup.rs",
];

/// A fingerprint of everything that can change what reading a log leaves
/// in the engine: norrlog-core (code and the assets it embeds), the API
/// types the engine holds, norrlog-engine, norrlogd's engine-facing side,
/// and the locked dependency versions. A checkpoint is used only by a build with the same
/// one, so a build that changes none of it (the app, the server, the
/// collector) keeps the last one.
fn engine_hash() -> u64 {
    let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let mut files = Vec::new();
    for dir in [
        "crates/norrlog-core/src",
        "crates/norrlog-core/assets",
        "crates/norrlog-api/src",
        "crates/norrlog-engine/src",
    ] {
        println!("cargo:rerun-if-changed=../../{dir}");
        walk(&root.join(dir), &mut files);
    }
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
    for f in [
        "Cargo.lock",
        "crates/norrlog-core/Cargo.toml",
        "crates/norrlog-engine/Cargo.toml",
    ] {
        println!("cargo:rerun-if-changed=../../{f}");
        files.push(root.join(f));
    }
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
    h
}

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}
