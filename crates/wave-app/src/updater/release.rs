//! The releases on GitHub, and which of them is an update.

use anyhow::{Context as _, Result};
use semver::Version;
use serde::Deserialize;

use super::download;

const RELEASES: &str = "https://api.github.com/repos/petronijus/waveterm-next/releases?per_page=30";
/// Another address, for tests. It opens nothing: an update from there needs the
/// same signature.
const ADDRESS: &str = "WAVETERM_NEXT_UPDATES";
/// The channel without prereleases, as Wave calls it.
pub const STABLE: &str = "latest";
const SIGNATURE: &str = ".minisig";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub title: String,
    /// The page that tells what is new.
    pub page: String,
    pub package: Asset,
    pub signature: Asset,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    #[serde(rename = "browser_download_url")]
    pub address: String,
}

#[derive(Deserialize)]
struct Listed {
    tag_name: String,
    name: Option<String>,
    html_url: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

/// Asks GitHub; not for the interface's thread. `package` names the file that
/// a copy like this one needs from the release of a version.
pub fn find(current: &Version, channel: &str, package: impl Fn(&str) -> String) -> Result<Option<Release>> {
    let address = std::env::var(ADDRESS).unwrap_or_else(|_| RELEASES.into());
    let listed = download::text(&address)?;
    let listed: Vec<Listed> = serde_json::from_str(&listed).context("unreadable list of releases")?;
    Ok(newest(listed, current, channel, package))
}

/// Besides the asked channel the one of the running version counts always: the
/// settings may come from another app, and must not cut a prerelease off.
/// A release that has no signed file for this system is passed over: the
/// systems are built one after another.
fn newest(listed: Vec<Listed>, current: &Version, channel: &str, package: impl Fn(&str) -> String) -> Option<Release> {
    let update = |listed: Listed| {
        let version = Version::parse(listed.tag_name.trim_start_matches('v')).ok()?;
        // One with a plain version that GitHub calls a prerelease is for nobody
        // yet.
        let is_ours = match version.pre.is_empty() {
            true => !listed.prerelease,
            false => [channel, channel_of(current)].contains(&channel_of(&version)),
        };
        if listed.draft || version <= *current || !is_ours {
            return None;
        }
        let name = package(&version.to_string());
        let asset = |name: &str| listed.assets.iter().find(|asset| asset.name == name).cloned();
        let (package, signature) = (asset(&name)?, asset(&format!("{name}{SIGNATURE}"))?);
        let title = listed.name.filter(|name| !name.is_empty()).unwrap_or(listed.tag_name);
        Some(Release { version, title, page: listed.html_url, package, signature })
    };
    listed.into_iter().filter_map(update).max_by(|a, b| a.version.cmp(&b.version))
}

/// `beta` for `1.2.0-beta.3`.
pub fn channel_of(version: &Version) -> &str {
    version.pre.split('.').next().filter(|name| !name.is_empty()).unwrap_or(STABLE)
}

#[cfg(test)]
mod tests {
    use semver::Version;
    use serde_json::json;

    use super::{channel_of, newest};

    fn chosen(releases: &[(&str, &str)], current: &str, channel: &str) -> Option<String> {
        let listed = releases.iter().map(|(tag, traits)| {
            let file = format!("app-{}.zip", tag.trim_start_matches('v'));
            let mut assets = vec![json!({"name": "other.zip", "size": 1, "browser_download_url": "x"})];
            if !traits.contains("unbuilt") {
                assets.push(json!({"name": file, "size": 1, "browser_download_url": "x"}));
            }
            if !traits.contains("unsigned") {
                assets.push(json!({"name": format!("{file}.minisig"), "size": 1, "browser_download_url": "x"}));
            }
            json!({
                "tag_name": tag, "name": null, "html_url": "x", "assets": assets,
                "draft": traits.contains("draft"), "prerelease": traits.contains("prerelease"),
            })
        });
        let listed = serde_json::from_value(listed.collect()).unwrap();
        let found = newest(listed, &Version::parse(current).unwrap(), channel, |version| format!("app-{version}.zip"));
        found.map(|release| release.version.to_string())
    }

    #[test]
    fn the_highest_version_wins_and_never_an_older_one() {
        let releases = [("v0.9.0", ""), ("v0.10.0", ""), ("nightly", ""), ("v0.2.0", "")];
        assert_eq!(chosen(&releases, "0.3.0", "latest").as_deref(), Some("0.10.0"));
        assert_eq!(chosen(&releases, "0.10.0", "latest"), None);
        assert_eq!(chosen(&releases, "0.11.0", "latest"), None);
    }

    #[test]
    fn prereleases_are_for_their_channel_only() {
        let releases = [("v1.0.0", ""), ("v1.1.0-beta.2", ""), ("v1.2.0-alpha.1", ""), ("v1.3.0", "prerelease")];
        assert_eq!(chosen(&releases, "0.9.0", "latest").as_deref(), Some("1.0.0"));
        assert_eq!(chosen(&releases, "0.9.0", "beta").as_deref(), Some("1.1.0-beta.2"));
        assert_eq!(chosen(&releases, "1.1.0-beta.1", "pj").as_deref(), Some("1.1.0-beta.2"));
        // From a beta to the release it became.
        assert_eq!(chosen(&[("v1.1.0", "")], "1.1.0-beta.2", "beta").as_deref(), Some("1.1.0"));
        // A name from another app's settings.
        assert_eq!(chosen(&releases, "0.9.0", "pj").as_deref(), Some("1.0.0"));
    }

    #[test]
    fn a_release_without_our_signed_file_is_passed_over() {
        let releases = [("v1.4.0", "draft"), ("v1.3.0", "unbuilt"), ("v1.2.0", "unsigned"), ("v1.1.0", "")];
        assert_eq!(chosen(&releases, "1.0.0", "latest").as_deref(), Some("1.1.0"));
    }

    #[test]
    fn the_channel_is_in_the_version() {
        let channel = |version: &str| channel_of(&Version::parse(version).unwrap()).to_string();
        assert_eq!((channel("1.0.0"), channel("1.0.0-beta.3")), ("latest".into(), "beta".into()));
    }
}
