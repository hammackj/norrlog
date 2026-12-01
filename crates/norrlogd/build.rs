//! Embeds norrlogd.exe's version resource on Windows; see
//! packaging/windows/versioninfo.rs.

include!("../../packaging/build_number.rs");
include!("../../packaging/windows/versioninfo.rs");

fn main() {
    let version = build_version();
    println!("cargo:rustc-env=NORRLOG_VERSION={version}");
    embed_version_info("Norrlog daemon", "norrlogd.exe", None, &version);
}
