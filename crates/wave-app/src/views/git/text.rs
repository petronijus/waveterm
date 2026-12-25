//! What git's answers look like in words, and how its diffs come apart.

use std::collections::BTreeMap;

use gpui_kit::Hsla;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use wave_backend::rpc::{GitFileStatus, ProjectConfigType};

use crate::theme::Colors;
use crate::views::shared::last_part;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;

pub fn ago(then: i64, now: i64) -> String {
    if then == 0 {
        return String::new();
    }
    match now - then {
        ..MINUTE => "just now".into(),
        past @ ..HOUR => format!("{}m ago", past / MINUTE),
        past @ ..DAY => format!("{}h ago", past / HOUR),
        past @ ..WEEK => format!("{}d ago", past / DAY),
        past if past < 30 * DAY => format!("{}w ago", past / WEEK),
        _ => {
            let day = Timestamp::from_second(then).unwrap_or_default().to_zoned_datetime(TimeZone::system());
            day.strftime("%b %-d, %Y").to_string()
        }
    }
}

pub struct Letter {
    pub letter: String,
    pub color: Hsla,
    pub title: &'static str,
}

/// What happened to a file, in the index or in the working tree.
pub fn letter(file: &GitFileStatus, staged: bool, colors: &Colors) -> Letter {
    let code = if staged { &file.index_status } else { &file.work_status };
    let (letter, color, title) = match code.as_str() {
        _ if file.untracked => ("U", colors.success, "Untracked"),
        "" | "M" => ("M", colors.warning, "Modified"),
        "A" => ("A", colors.success, "Added"),
        "D" => ("D", colors.error, "Deleted"),
        "R" => ("R", colors.accent, "Renamed"),
        "C" => ("C", colors.accent, "Copied"),
        code => (code, colors.secondary_text, "Changed"),
    };
    Letter { letter: letter.into(), color, title }
}

/// Where wavesrv keeps the credentials for a host. Its names have only
/// letters, digits and underscores.
pub fn secret_name(host: &str, field: &str) -> String {
    let host: String = host.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("git_https_{host}_{field}")
}

/// A name for a new project in this folder, unlike the others.
pub fn project_name(path: &str, projects: &BTreeMap<String, ProjectConfigType>) -> String {
    let base = match last_part(path) {
        "" | "~" => "home",
        name => name,
    };
    if !projects.contains_key(base) {
        return base.into();
    }
    let names = (2..).map(|number| format!("{base} ({number})"));
    names.into_iter().find(|name| !projects.contains_key(name)).unwrap_or_default()
}

/// The project that stands for a folder. wavesrv stores folders of this
/// computer with `~`, so `home` makes both sides alike.
pub fn project_at<'a>(
    path: &str,
    connection: &str,
    home: &str,
    projects: &'a BTreeMap<String, ProjectConfigType>,
) -> Option<&'a String> {
    let place = |path: &str, connection: &str| {
        let is_local = matches!(connection, "" | "local");
        let below = path.strip_prefix(home).filter(|rest| is_local && !home.is_empty() && is_below(rest));
        (below.map_or_else(|| path.to_string(), |rest| format!("~{rest}")), !is_local, connection.to_string())
    };
    let wanted = place(path, if connection == "local" { "" } else { connection });
    let is_there = |project: &ProjectConfigType| {
        let connection = if project.connection == "local" { "" } else { &project.connection };
        place(&project.path, connection) == wanted
    };
    projects.iter().find(|(_, project)| is_there(project)).map(|(name, _)| name)
}

fn is_below(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(['/', '\\'])
}

/// A piece of a diff, which can be staged by its number.
#[derive(Debug, Clone, PartialEq)]
pub struct Hunk {
    /// As git wrote it.
    pub header: String,
    /// The same change as a patch of its own, for a file called `name`.
    pub patch: String,
    /// From a merge with conflicts, where git cannot stage pieces.
    pub combined: bool,
}

/// Inside a hunk only the first characters say what a line is: the file's own
/// text may look like any header.
pub fn hunks(diff: &str, extension: &str) -> Vec<Hunk> {
    let mut found: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut is_inside = false;
    for line in diff.split('\n') {
        if line.starts_with("@@") {
            found.push((line, Vec::new()));
            is_inside = true;
        } else if line.starts_with("diff ") {
            is_inside = false;
        } else if let (true, Some((_, lines)), false) = (is_inside, found.last_mut(), line.is_empty()) {
            lines.push(line);
        }
    }
    let hunks = found.into_iter().enumerate();
    hunks.map(|(at, (header, lines))| hunk(&format!("{at}.{extension}"), header, &lines)).collect()
}

fn hunk(name: &str, header: &str, lines: &[&str]) -> Hunk {
    // `@@ -1,2 +1,3 @@`, or `@@@ -1,2 -1,2 +1,4 @@@` with a column for each
    // of the two sides.
    let columns = header.chars().take_while(|c| *c == '@').count().saturating_sub(1).max(1);
    let start = |sign: char| {
        let mut parts = header.split(' ').filter_map(|part| part.strip_prefix(sign));
        parts.next().and_then(|part| part.split(',').next()?.parse().ok()).unwrap_or(0_usize)
    };
    let (mut old, mut new) = (0, 0);
    let mut body = String::new();
    for line in lines {
        let split = line.char_indices().nth(columns).map_or(line.len(), |(at, _)| at);
        let (marks, text) = line.split_at(split);
        let mark = match marks {
            marks if marks.starts_with('\\') => {
                body.push_str(line);
                body.push('\n');
                continue;
            }
            marks if marks.contains('+') => '+',
            marks if marks.contains('-') => '-',
            _ => ' ',
        };
        old += usize::from(mark != '+');
        new += usize::from(mark != '-');
        body.push(mark);
        body.push_str(text.trim_end_matches('\r'));
        body.push('\n');
    }
    let (old_start, new_start) = (start('-'), start('+'));
    let patch = format!(
        "diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -{old_start},{old} +{new_start},{new} @@\n{body}"
    );
    Hunk { header: header.trim_end_matches('\r').into(), patch, combined: columns > 1 }
}

/// What tells the language of a file, safe in the name of a patch's file.
pub fn extension(path: &str) -> String {
    let name = last_part(path);
    let extension = name.rsplit_once('.').map_or(name, |(_, extension)| extension);
    let is_plain = !extension.is_empty() && extension.chars().all(|c| c.is_ascii_alphanumeric());
    if is_plain { extension.to_lowercase() } else { "txt".into() }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::diff::DiffFile;

    use super::*;

    #[test]
    fn times_get_coarser() {
        let now = 1_800_000_000;
        let cases = [
            (now + 5, "just now"),
            (now - 59, "just now"),
            (now - 60, "1m ago"),
            (now - 3 * HOUR, "3h ago"),
            (now - 6 * DAY, "6d ago"),
            (now - 29 * DAY, "4w ago"),
            (0, ""),
        ];
        for (then, text) in cases {
            assert_eq!(ago(then, now), text);
        }
        assert_eq!(ago(1_600_000_000, now), "Sep 13, 2020");
    }

    fn projects(all: &[(&str, &str, &str)]) -> BTreeMap<String, ProjectConfigType> {
        let project = |(name, path, connection): &(&str, &str, &str)| {
            let project =
                ProjectConfigType { path: (*path).into(), connection: (*connection).into(), ..Default::default() };
            ((*name).to_string(), project)
        };
        all.iter().map(project).collect()
    }

    #[test]
    fn a_new_project_has_a_name_of_its_own() {
        let projects = projects(&[("wave", "a", ""), ("wave (2)", "b", "")]);
        assert_eq!(project_name("~/dev/wave/", &projects), "wave (3)");
        assert_eq!(project_name("~", &projects), "home");
        assert_eq!(project_name(r"C:\code\term", &projects), "term");
    }

    #[test]
    fn a_project_is_found_however_its_home_is_written() {
        let projects = projects(&[("here", "~/dev/wave", ""), ("there", "/home/me/wave", "me@far")]);
        let at = |path: &str, connection: &str| project_at(path, connection, "/home/me", &projects).map(String::as_str);
        assert_eq!(at("/home/me/dev/wave", "local"), Some("here"));
        assert_eq!(at("~/dev/wave", ""), Some("here"));
        assert_eq!(at("/home/me/wave", "me@far"), Some("there"));
        assert_eq!(at("/home/me/wave", ""), None);
        assert_eq!(at("/home/melon/dev/wave", ""), None);
    }

    #[test]
    fn hosts_become_names_of_secrets() {
        assert_eq!(secret_name("git.my-host.com:8443", "token"), "git_https_git_my_host_com_8443_token");
    }

    const TWO: &str = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@ fn a\n--- old\n+++ new\n same\n\
                       @@ -10 +10,2 @@\n-a\n+@@ b\n+c\n\\ No newline at end of file\n";

    #[test]
    fn text_that_looks_like_a_header_is_text() {
        let hunks = hunks(TWO, "rs");
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].header, "@@ -1,2 +1,2 @@ fn a");
        assert!(hunks[0].patch.ends_with("@@ -1,2 +1,2 @@\n--- old\n+++ new\n same\n"), "{}", hunks[0].patch);
        assert!(hunks[1].patch.contains("@@ -10,1 +10,2 @@\n-a\n+@@ b\n+c\n\\ No newline"), "{}", hunks[1].patch);
    }

    #[test]
    fn every_hunk_is_a_patch_for_the_kit() {
        let patches: String = hunks(TWO, "rs").into_iter().map(|hunk| hunk.patch).collect();
        let files = DiffFile::parse(&patches).expect("patches");
        assert_eq!(files.iter().map(DiffFile::additions).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(files.iter().map(DiffFile::deletions).collect::<Vec<_>>(), [1, 1]);
    }

    #[test]
    fn a_conflict_has_two_columns() {
        let hunks = hunks("diff --cc x\n@@@ -1,2 -1,2 +1,4 @@@\n  same\n++<<<<<<< HEAD\n +ours\n- gone\n", "txt");
        assert!(hunks[0].combined);
        assert!(
            hunks[0].patch.ends_with("@@ -1,2 +1,3 @@\n same\n+<<<<<<< HEAD\n+ours\n-gone\n"),
            "{}",
            hunks[0].patch
        );
    }

    #[test]
    fn languages_by_the_end_of_the_name() {
        for (path, expected) in [("src/main.RS", "rs"), ("Makefile", "makefile"), ("a.b c", "txt"), ("x.", "txt")] {
            assert_eq!(extension(path), expected, "{path}");
        }
    }
}
