//! Node, which builds the styles of the widgets written in Go. Wave's own app
//! gives `wavesrv` Electron for that; here it has to be on the computer, as Go
//! has to be in both.

use std::path::{Path, PathBuf};

const NAME: &str = if cfg!(windows) { "node.exe" } else { "node" };

/// Always a path: `wavesrv` says that nothing is there better than it says that
/// it was given none.
pub fn path() -> PathBuf {
    let search = std::env::var_os("PATH").unwrap_or_default();
    let places: Vec<PathBuf> = std::env::split_paths(&search).chain(usual()).collect();
    find(&places).unwrap_or_else(|| usual().remove(0).join(NAME))
}

/// An app that was not started from a terminal has a `PATH` without them.
fn usual() -> Vec<PathBuf> {
    if cfg!(windows) {
        let programs = std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
        return vec![Path::new(&programs).join("nodejs")];
    }
    let mut places: Vec<PathBuf> = ["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"].map(PathBuf::from).into();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let managers = [".volta/bin", ".local/share/mise/shims", ".asdf/shims", ".local/share/fnm/aliases/default/bin"];
        places.extend(managers.map(|manager| home.join(manager)));
        places.extend(newest(&home.join(".nvm/versions/node")).map(|version| version.join("bin")));
    }
    places
}

fn find(places: &[PathBuf]) -> Option<PathBuf> {
    // A relative entry would be looked up from another directory over there.
    places.iter().filter(|place| place.is_absolute()).map(|place| place.join(NAME)).find(|program| program.is_file())
}

/// The directory with the highest version, of those called like `v24.1.0`.
fn newest(directory: &Path) -> Option<PathBuf> {
    let version = |path: &PathBuf| -> Option<Vec<u32>> {
        path.file_name()?.to_str()?.strip_prefix('v')?.split('.').map(|part| part.parse().ok()).collect()
    };
    let versions = std::fs::read_dir(directory).ok()?.flatten().map(|entry| entry.path());
    versions.filter(|path| version(path).is_some()).max_by_key(version)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{NAME, find, newest};

    #[test]
    fn the_first_place_with_node_wins_and_the_newest_version() {
        let root = std::env::temp_dir().join(format!("wave-node-{}", std::process::id()));
        let versions = root.join("versions");
        for version in ["v9.0.0", "v24.10.0", "v24.9.1", "system"] {
            fs::create_dir_all(versions.join(version)).unwrap();
        }
        assert_eq!(newest(&versions), Some(versions.join("v24.10.0")));

        fs::write(versions.join("v9.0.0").join(NAME), "").unwrap();
        let places = [PathBuf::from("bin"), root.join("missing"), versions.join("v9.0.0"), versions.join("v24.10.0")];
        assert_eq!(find(&places), Some(versions.join("v9.0.0").join(NAME)));
        fs::remove_dir_all(root).unwrap();
    }
}
