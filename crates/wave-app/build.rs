//! The key that updates are signed with, and on Windows the program's icon and
//! version.

use std::path::Path;

/// Written by whoever makes the key, see `docs/release.md`.
const KEY: &str = "../../tools/package/update.pub";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    update_key();
    #[cfg(windows)]
    resources();
}

/// Without the file the app only tells about new versions.
fn update_key() {
    // Of a file that is not there cargo would say that it changed, every time.
    let changed = if Path::new(KEY).exists() { KEY } else { "../../tools/package" };
    println!("cargo:rerun-if-changed={changed}");
    let Ok(text) = std::fs::read_to_string(KEY) else { return };
    let key = text.lines().nth(1).unwrap_or_default().trim();
    // Ed25519 or SLH-DSA, which minisign makes since version 2.
    let is_key = key.len() == 56 && (key.starts_with("RW") || key.starts_with("U0"));
    assert!(is_key, "{KEY} is not a public key of minisign");
    println!("cargo:rustc-env=UPDATE_KEY={key}");
}

/// The manifest comes with GPUI (one identical name is allowed per program);
/// `tools/package` adds long paths to it.
#[cfg(windows)]
fn resources() {
    const ICON: &str = "../../assets/icon/icon.ico";
    println!("cargo:rerun-if-changed={ICON}");
    let mut resource = winresource::WindowsResource::new();
    // GPUI gives its windows the icon with this number.
    resource.set_icon_with_id(ICON, "1");
    resource.set("ProductName", "waveterm-next");
    resource.set("FileDescription", "waveterm-next");
    resource.set("LegalCopyright", "Apache-2.0");
    resource.compile().expect("the resource compiler of the Windows SDK");
}
