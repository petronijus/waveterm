//! How this copy of the app was packaged, and where the files that came with
//! it are. `tools/package` writes both; a build from `cargo` has neither.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// `CFBundleIdentifier` of the bundle, and the app's name for Windows. The one
/// Wave always had: macOS ties permissions to it, and updates need the same.
pub const ID: &str = "dev.commandline.waveterm";
pub const NAME: &str = "Wave";
/// The name of the program, and of the Linux package.
pub const PROGRAM: &str = "waveterm";
/// From `Cargo.toml`, the only place that has it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// When the code of this build was committed, in seconds since 1970.
const BUILT: Option<&str> = option_env!("WAVETERM_BUILT");
/// The file that names the kind.
const MARK: &str = "package";

const ARCH: &str = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An application bundle on macOS.
    App,
    /// A single file on Linux.
    AppImage,
    /// A directory on Linux that somebody unpacked.
    Tar,
    /// Installed on Windows by our own installer.
    Setup,
    /// A directory on Windows that somebody unpacked.
    Zip,
    /// The system's package manager put it there, and only that may replace it.
    Deb,
    Rpm,
    Pacman,
}

impl Kind {
    fn named(name: &str) -> Option<Self> {
        Some(match name.trim() {
            "app" => Self::App,
            "appimage" => Self::AppImage,
            "tar" => Self::Tar,
            "setup" => Self::Setup,
            "zip" => Self::Zip,
            "deb" => Self::Deb,
            "rpm" => Self::Rpm,
            "pacman" => Self::Pacman,
            _ => return None,
        })
    }

    /// The file of a release that a copy like this one comes from. The same
    /// names are in `tools/package/common.py`.
    pub fn file(self, version: &str) -> String {
        let (system, end) = match self {
            Self::App => ("macos", ".zip"),
            Self::AppImage => ("linux", ".AppImage"),
            Self::Tar => ("linux", ".tar.gz"),
            Self::Setup => ("windows", "-setup.exe"),
            Self::Zip => ("windows", ".zip"),
            Self::Deb => ("linux", ".deb"),
            Self::Rpm => ("linux", ".rpm"),
            Self::Pacman => ("linux", ".pkg.tar.zst"),
        };
        format!("{NAME}-{version}-{system}-{ARCH}{end}")
    }

    /// Whether the app may put a new version in the place of this one. On
    /// Windows nothing can replace the directory of a program that runs.
    pub fn updates_itself(self) -> bool {
        matches!(self, Self::App | Self::AppImage | Self::Tar | Self::Setup)
    }
}

/// None when `cargo` built it and nobody packaged it.
pub fn kind() -> Option<Kind> {
    static KIND: OnceLock<Option<Kind>> = OnceLock::new();
    *KIND.get_or_init(|| Kind::named(&std::fs::read_to_string(resources()?.join(MARK)).ok()?))
}

/// None when `cargo` built it.
pub fn built() -> Option<jiff::Timestamp> {
    jiff::Timestamp::from_second(BUILT?.parse().ok()?).ok()
}

/// What the app's directories are called. A build from `cargo` has its own, so
/// that it never opens the store of the Wave that is installed.
pub fn directory() -> &'static str {
    if kind().is_some() { PROGRAM } else { "waveterm-dev" }
}

/// The directory with `bin`, `schema` and `tsunamiscaffold`, which `wavesrv`
/// wants side by side: in a bundle `Contents/Resources`, elsewhere the
/// program's own.
pub fn resources() -> Option<PathBuf> {
    Some(resources_of(&program()?))
}

/// What an update replaces: the bundle, the image or the directory.
pub fn installed(kind: Kind) -> Option<PathBuf> {
    match kind {
        Kind::App => program()?.ancestors().nth(3).map(Path::to_path_buf),
        Kind::AppImage => std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|path| path.is_file()),
        _ => program()?.parent().map(Path::to_path_buf),
    }
}

fn program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    // A symbolic link on the way here must not hide the bundle. Windows would
    // answer with a `\\?\` path, which programs do not expect.
    if cfg!(windows) { Some(program) } else { program.canonicalize().ok() }
}

fn resources_of(program: &Path) -> PathBuf {
    let directory = program.parent().unwrap_or(Path::new("."));
    match directory.parent() {
        Some(contents) if directory.ends_with("Contents/MacOS") => contents.join("Resources"),
        _ => directory.to_path_buf(),
    }
}

/// Whether the UI check drives this run: nothing may appear on the desktop.
pub fn is_driven() -> bool {
    cfg!(feature = "driver") && std::env::var_os("GPUI_KIT_DRIVER").is_some()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{ARCH, Kind, resources_of};

    #[test]
    fn a_bundle_keeps_its_files_beside_the_program_directory() {
        let resources = |program: &str| resources_of(Path::new(program));
        assert_eq!(
            resources("/Applications/w.app/Contents/MacOS/w"),
            Path::new("/Applications/w.app/Contents/Resources")
        );
        assert_eq!(resources("/usr/lib/waveterm/w"), Path::new("/usr/lib/waveterm"));
    }

    #[test]
    fn a_package_knows_the_file_it_came_from() {
        assert_eq!(Kind::named("deb\n"), Some(Kind::Deb));
        assert_eq!(Kind::named("snap"), None);
        assert_eq!(Kind::App.file("1.2.0"), format!("Wave-1.2.0-macos-{ARCH}.zip"));
        assert_eq!(Kind::Setup.file("1.2.0-beta.1"), format!("Wave-1.2.0-beta.1-windows-{ARCH}-setup.exe"));
    }
}
