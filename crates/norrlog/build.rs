//! Embeds the icon Explorer and the taskbar show for norrlog.exe, and its
//! version resource. Nothing to do anywhere else: Linux takes its icon from
//! the desktop entry, macOS from the app bundle.
//!
//! Checks the target, not `cfg!`: a build script runs on the host.

include!("../../packaging/build_number.rs");
include!("../../packaging/windows/versioninfo.rs");

fn main() {
    let version = build_version();
    println!("cargo:rustc-env=NORRLOG_VERSION={version}");
    embed_version_info("Norrlog", "norrlog.exe", Some("norrlog.ico"), &version);
}
