//! A terminal's folder as a "project" of Wave: a bookmark in `projects.json`,
//! which the connections offer.

use std::collections::BTreeMap;

use serde_json::json;
use wave_backend::Meta;
use wave_backend::rpc::ProjectConfigType;

type Projects = BTreeMap<String, ProjectConfigType>;

/// What `projects.json` calls this computer, or leaves out.
const LOCAL: &str = "local";

/// A path below the home with `~` in its place, as `wavesrv` writes them.
pub fn tildify(path: &str, home: &str) -> String {
    if home.is_empty() || path.starts_with('~') {
        return path.into();
    }
    let clean = |path: &str| path.replace('\\', "/").trim_end_matches('/').to_string();
    let (whole, home) = (clean(path), clean(home));
    match whole.strip_prefix(&home) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.into(),
    }
}

/// The name of the project of a folder.
pub fn find<'a>(projects: &'a Projects, path: &str, connection: &str, home: &str) -> Option<&'a str> {
    let plain = |path: &str| match tildify(path, home).replace('\\', "/").trim_end_matches('/') {
        "" => "/".to_string(),
        path => path.to_string(),
    };
    let on = |name: &str| if name.is_empty() { LOCAL.to_string() } else { name.to_string() };
    if path.is_empty() {
        return None;
    }
    let (path, connection) = (plain(path), on(connection));
    let is_it = |project: &ProjectConfigType| {
        !project.path.is_empty() && on(&project.connection) == connection && plain(&project.path) == path
    };
    projects.iter().find(|(_, project)| is_it(project)).map(|(name, _)| name.as_str())
}

/// The name and the entry of a new project, after all the others.
pub fn entry(projects: &Projects, path: &str, connection: &str, home: &str) -> (String, Meta) {
    let path = tildify(path, home);
    let order = projects.values().map(|project| project.display_order).fold(0.0, f64::max) + 1.0;
    let mut entry = json!({ "path": path, "display:order": order });
    if !connection.is_empty() && connection != LOCAL {
        entry["connection"] = connection.into();
    }
    let name = unique(&name_of(&path), projects);
    (name, entry.as_object().expect("one above").clone())
}

fn name_of(path: &str) -> String {
    let last = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default();
    match last {
        "~" => "home".into(),
        "" => path.into(),
        last => last.into(),
    }
}

fn unique(name: &str, projects: &Projects) -> String {
    let numbered = (2..).map(|number| format!("{name} ({number})"));
    std::iter::once(name.to_string()).chain(numbered).find(|name| !projects.contains_key(name)).expect("endless")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projects(entries: &[(&str, &str, &str)]) -> Projects {
        let entry = |(order, (name, path, connection)): (usize, &(&str, &str, &str))| {
            let project = ProjectConfigType {
                path: (*path).into(),
                connection: (*connection).into(),
                display_order: order as f64 + 3.0,
                ..Default::default()
            };
            ((*name).to_string(), project)
        };
        entries.iter().enumerate().map(entry).collect()
    }

    #[test]
    fn paths_below_the_home_are_short() {
        for (path, home, short) in [
            ("/home/me/dev", "/home/me", "~/dev"),
            ("/home/me/", "/home/me", "~"),
            ("/home/melon", "/home/me", "/home/melon"),
            (r"C:\Users\me\dev", r"C:\Users\me", "~/dev"),
            ("~/dev", "/home/me", "~/dev"),
            ("/etc", "", "/etc"),
        ] {
            assert_eq!(tildify(path, home), short, "{path}");
        }
    }

    #[test]
    fn a_bookmark_is_found_however_it_is_written() {
        let projects = projects(&[("dev", "~/dev", ""), ("far", "/srv/app/", "me@there")]);
        let find = |path, connection| find(&projects, path, connection, "/home/me");
        assert_eq!(find("/home/me/dev/", ""), Some("dev"));
        assert_eq!(find("~/dev", "local"), Some("dev"));
        assert_eq!(find("~/dev", "me@there"), None);
        assert_eq!(find("/srv/app", "me@there"), Some("far"));
        assert_eq!(find("", ""), None);
    }

    #[test]
    fn a_new_one_gets_a_name_of_its_own() {
        let projects = projects(&[("dev", "~/dev", ""), ("dev (2)", "/dev", "")]);
        let (name, entry) = entry(&projects, "/home/me/work/dev", "me@there", "/home/me");
        assert_eq!(name, "dev (3)");
        assert_eq!(
            Meta::from_iter(entry),
            *json!({
                "path": "~/work/dev", "display:order": 5.0, "connection": "me@there",
            })
            .as_object()
            .unwrap()
        );
        assert_eq!((name_of("~"), name_of("/")), ("home".into(), "/".into()));
    }
}
