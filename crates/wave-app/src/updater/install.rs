//! Putting a verified update in the place of this copy. Everything slow
//! happens ahead ([`prepare`]); what is left for the end of the app is two
//! renames, or starting the installer on Windows.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, bail, ensure};

use crate::package::{self, Kind};

/// An update that needs nothing more than the end of the app.
#[derive(Debug)]
pub enum Prepared {
    Swap {
        new: PathBuf,
        /// What it replaces.
        old: PathBuf,
        /// Where that goes; removed when the next check cleans up.
        aside: PathBuf,
    },
    Setup(PathBuf),
}

/// Whether this copy may be replaced by the user who runs it. It is not when it
/// is in a system directory, on a disk image, or where macOS moves an app that
/// was started from the downloads.
pub fn is_replaceable(kind: Kind) -> bool {
    let Some(old) = package::installed(kind).filter(|_| kind.updates_itself()) else { return false };
    let is_open = |directory: &Path| tempfile::Builder::new().prefix(".waveterm-next-").tempdir_in(directory).is_ok();
    match kind {
        // The installer replaces files inside the directory.
        Kind::Setup => is_open(&old),
        // Moving a directory writes into it too.
        Kind::App | Kind::Tar => old.parent().is_some_and(is_open) && is_open(&old),
        _ => old.parent().is_some_and(is_open),
    }
}

/// Unpacks and checks `file`, somewhere from where one rename is enough.
/// `directory` is ours, for downloads. Waits, so not for the interface's thread.
pub fn prepare(kind: Kind, file: &Path, version: &str, directory: &Path) -> Result<Prepared> {
    if kind == Kind::Setup {
        return Ok(Prepared::Setup(file.to_path_buf()));
    }
    let old = package::installed(kind).context("where is this app installed?")?;
    let staging = staging(&old, directory)?;
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    let unpacked = staging.join("new");
    fs::create_dir_all(&unpacked)?;
    let new = match kind {
        Kind::App => {
            // It keeps the links and attributes that a signature covers.
            run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(file).arg(&unpacked))?;
            let new = only_entry(&unpacked)?;
            check_bundle(&new, &old, version)?;
            new
        }
        Kind::AppImage => {
            let new = unpacked.join("image");
            fs::copy(file, &new)?;
            make_executable(&new)?;
            new
        }
        _ => {
            run(Command::new("tar").arg("-xzf").arg(file).arg("-C").arg(&unpacked))?;
            only_entry(&unpacked)?
        }
    };
    Ok(Prepared::Swap { new, old, aside: staging.join("old") })
}

/// For the very end: `wavesrv` must be gone. Returns what to start again.
pub fn install(prepared: Prepared, restart: bool) -> Result<Option<PathBuf>> {
    match prepared {
        Prepared::Swap { new, old, aside } => {
            fs::rename(&old, &aside).with_context(|| format!("{} cannot be moved", old.display()))?;
            if let Err(error) = fs::rename(&new, &old) {
                fs::rename(&aside, &old).context("the old version cannot be moved back")?;
                return Err(error).context("the new version cannot be moved into place");
            }
            Ok(Some(old))
        }
        // It waits for this process, and starts the new version itself.
        Prepared::Setup(setup) => {
            let mut command = Command::new(setup);
            command.arg("/S").arg(format!("/WAITFOR={}", std::process::id()));
            if restart {
                command.arg("/RELAUNCH");
            }
            command.spawn()?;
            Ok(None)
        }
    }
}

/// Removes what earlier updates left, except the file called `keep`.
pub fn clean_up(kind: Kind, directory: &Path, keep: Option<&str>) {
    let beside = package::installed(kind).and_then(|old| beside(&old)).filter(|path| path.exists());
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    let left = entries.filter(|entry| keep.is_none_or(|keep| entry.file_name() != keep)).map(|entry| entry.path());
    for path in left.chain(beside) {
        let removed = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        if let Err(error) = removed {
            tracing::warn!(%error, "an old update stays at {}", path.display());
        }
    }
}

/// A place on the same volume as `old`, as a rename does not leave one.
fn staging(old: &Path, directory: &Path) -> Result<PathBuf> {
    let beside = beside(old).context("the app is at the root of a volume")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if fs::metadata(directory)?.dev() == fs::metadata(old)?.dev() {
            return Ok(directory.join("staging"));
        }
    }
    #[cfg(not(unix))]
    let _ = directory;
    Ok(beside)
}

fn beside(old: &Path) -> Option<PathBuf> {
    Some(old.parent()?.join(".waveterm-next-update"))
}

fn only_entry(directory: &Path) -> Result<PathBuf> {
    let entries: Vec<_> = fs::read_dir(directory)?.collect::<io::Result<_>>()?;
    match entries.as_slice() {
        [entry] => Ok(entry.path()),
        _ => bail!("the update should contain one thing, not {}", entries.len()),
    }
}

/// The new bundle is whole, is this app in the expected version, and has the
/// same signer as the running one, when that has one.
fn check_bundle(new: &Path, old: &Path, version: &str) -> Result<()> {
    let info = new.join("Contents/Info.plist");
    let value = |key: &str| run(Command::new("/usr/bin/plutil").args(["-extract", key, "raw", "-o", "-"]).arg(&info));
    let (id, found) = (value("CFBundleIdentifier")?, value("CFBundleShortVersionString")?);
    ensure!((id.as_str(), found.as_str()) == (package::ID, version), "the update contains {id} {found}");
    let mut check = Command::new("/usr/bin/codesign");
    check.args(["--verify", "--deep", "--strict"]);
    if let Some(team) = signer(old)? {
        check.arg(format!(
            "-R=anchor apple generic and identifier \"{}\" and certificate leaf[subject.OU] = \"{team}\"",
            package::ID
        ));
    }
    run(check.arg(new)).context("the update's signature is not right")?;
    Ok(())
}

/// The team that signed a bundle; none for one that is signed ad hoc.
fn signer(bundle: &Path) -> Result<Option<String>> {
    let details = Command::new("/usr/bin/codesign").args(["-d", "--verbose=2"]).arg(bundle).output()?;
    Ok(team(&String::from_utf8_lossy(&details.stderr)))
}

fn team(details: &str) -> Option<String> {
    let team = details.lines().find_map(|line| line.strip_prefix("TeamIdentifier="))?;
    team.chars().all(|letter| letter.is_ascii_alphanumeric()).then(|| team.to_string())
}

fn make_executable(file: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

fn run(command: &mut Command) -> Result<String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command.output().with_context(|| program.clone())?;
    let errors = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{program}: {} ({})", errors.trim(), output.status);
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Prepared, install, team};

    #[test]
    fn a_swap_that_fails_leaves_the_old_version() {
        let directory = tempfile::tempdir().unwrap();
        let path = |name: &str| directory.path().join(name);
        fs::create_dir(path("app")).unwrap();
        fs::write(path("app/version"), "1").unwrap();
        let swap = || Prepared::Swap { new: path("new"), old: path("app"), aside: path("aside") };
        let version = || fs::read_to_string(path("app/version")).unwrap();

        assert!(install(swap(), false).is_err());
        assert_eq!(version(), "1");

        fs::create_dir(path("new")).unwrap();
        fs::write(path("new/version"), "2").unwrap();
        assert_eq!(install(swap(), false).unwrap(), Some(path("app")));
        assert_eq!(version(), "2");
        assert_eq!(fs::read_to_string(path("aside/version")).unwrap(), "1");
    }

    #[test]
    fn only_a_real_signature_names_a_team() {
        assert_eq!(team("Identifier=x\nTeamIdentifier=ABCDE12345\n").as_deref(), Some("ABCDE12345"));
        assert_eq!(team("Identifier=x\nTeamIdentifier=not set\n"), None);
    }
}
