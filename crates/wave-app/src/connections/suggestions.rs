//! What the dialog for choosing a connection offers for what is typed so far.

use std::collections::HashMap;

use serde_json::json;
use wave_backend::Meta;
use wave_backend::rpc::{ConnStatus, FullConfigType};

use super::status::{GIT_BASH, color, is_connected, is_local, keywords, unknown};

/// What choosing an entry does.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// Moves the block there; empty is this computer.
    Connection(String),
    /// Changes of the block's metadata, and the connection they lead to.
    Project(Meta, String),
    Reconnect,
    Disconnect,
    Edit,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub label: String,
    pub icon: String,
    /// Of a connection that is up.
    pub color: Option<u32>,
    pub is_current: bool,
    pub choice: Choice,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: Option<&'static str>,
    pub entries: Vec<Entry>,
}

/// What there is to choose from.
pub struct Offer<'a> {
    /// The block's own.
    pub current: &'a str,
    pub local_name: &'a str,
    pub has_git_bash: bool,
    /// Names of distributions, without `wsl://`.
    pub wsl: &'a [String],
    pub remote: &'a [String],
    pub statuses: &'a HashMap<String, ConnStatus>,
    pub config: &'a FullConfigType,
    /// Leaves out connections that do without wsh, for views that need it.
    pub needs_wsh: bool,
}

impl Offer<'_> {
    pub fn sections(&self, typed: &str) -> Vec<Section> {
        let single = |entry: Entry| Section { title: None, entries: vec![entry] };
        let group = |title, entries| Section { title: Some(title), entries };
        let command = |label: String, icon: &str, choice| Entry {
            label,
            icon: icon.into(),
            color: None,
            is_current: false,
            choice,
        };
        let status = self.statuses.get(self.current).cloned().unwrap_or_else(|| unknown(self.current));
        let is_down = matches!(status.status.as_str(), "disconnected" | "error");

        let mut sections = Vec::new();
        if typed.is_empty() && is_down {
            let label = format!("Reconnect to {}", self.current);
            sections.push(single(command(label, "arrow-right-arrow-left", Choice::Reconnect)));
        }
        sections.push(group("Local", self.local(typed)));
        sections.push(group("Remote", self.known(self.remote.iter().cloned(), typed)));
        sections.push(group("Projects", self.projects(typed)));
        if !is_local(self.current) && is_connected(&status) {
            sections.push(single(command(format!("Disconnect {}", self.current), "xmark", Choice::Disconnect)));
        }
        if typed.is_empty() {
            sections.push(single(command("Edit Connections & Projects".into(), "gear", Choice::Edit)));
        } else if !self.exists(typed) {
            let label = format!("{typed} (New Connection)");
            sections.push(single(command(label, "plus", Choice::Connection(typed.into()))));
        }
        sections.retain(|section| !section.entries.is_empty());
        sections
    }

    fn exists(&self, name: &str) -> bool {
        name == self.local_name
            || self.remote.iter().any(|known| known == name)
            || self.wsl.iter().any(|known| known == name || name.strip_prefix("wsl://") == Some(known))
    }

    fn local(&self, typed: &str) -> Vec<Entry> {
        let here = |label: &str, value: &str, is_current| Entry {
            label: label.into(),
            icon: "laptop".into(),
            color: None,
            is_current,
            choice: Choice::Connection(value.into()),
        };
        let mut entries = Vec::new();
        if self.local_name.contains(typed) {
            entries.push(here(self.local_name, "", self.current.is_empty()));
        }
        if self.has_git_bash && "git bash".contains(&typed.to_lowercase()) {
            entries.push(here("Git Bash", GIT_BASH, self.current == GIT_BASH));
        }
        entries.extend(self.known(self.wsl.iter().map(|name| format!("wsl://{name}")), typed));
        self.sort(entries)
    }

    fn known(&self, names: impl Iterator<Item = String>, typed: &str) -> Vec<Entry> {
        let is_offered = |name: &String| {
            let keywords = keywords(&self.config.connections, name);
            let is_hidden = keywords.and_then(|keywords| keywords.display_hidden).unwrap_or(false);
            let has_wsh = keywords.and_then(|keywords| keywords.conn_wshenabled).unwrap_or(true);
            name.contains(typed) && !is_hidden && (has_wsh || !self.needs_wsh)
        };
        let entry = |name: String| {
            let status = self.statuses.get(&name);
            Entry {
                icon: "arrow-right-arrow-left".into(),
                color: status.filter(|status| is_connected(status)).map(|status| color(Some(status))),
                is_current: name == self.current,
                label: name.clone(),
                choice: Choice::Connection(name),
            }
        };
        self.sort(names.filter(is_offered).map(entry).collect())
    }

    /// By `display:order`; the others stay in the order they came.
    fn sort(&self, mut entries: Vec<Entry>) -> Vec<Entry> {
        let order = |entry: &Entry| match &entry.choice {
            Choice::Connection(name) => keywords(&self.config.connections, name).map_or(0.0, |k| k.display_order),
            _ => 0.0,
        };
        entries.sort_by(|a, b| order(a).total_cmp(&order(b)));
        entries
    }

    fn projects(&self, typed: &str) -> Vec<Entry> {
        let typed = typed.to_lowercase();
        let mut projects: Vec<_> =
            self.config.projects.iter().filter(|(name, _)| name.to_lowercase().contains(&typed)).collect();
        projects.sort_by(|(_, a), (_, b)| a.display_order.total_cmp(&b.display_order));
        let entry = |(name, project): (&String, &wave_backend::rpc::ProjectConfigType)| Entry {
            label: name.clone(),
            icon: if project.icon.is_empty() { "folder".into() } else { project.icon.clone() },
            color: None,
            is_current: false,
            choice: Choice::Project(move_to_folder(&project.connection, &project.path), project.connection.clone()),
        };
        projects.into_iter().map(entry).collect()
    }
}

/// The metadata that takes a block to another computer. A path means nothing
/// there, so a view of files starts in the home and a shell where it wants.
pub fn move_to(connection: &str, old_file: &str) -> Meta {
    let file = if old_file.is_empty() { "" } else { "~" };
    changes(connection, file, None)
}

fn move_to_folder(connection: &str, path: &str) -> Meta {
    changes(connection, path, Some(path))
}

fn changes(connection: &str, file: &str, directory: Option<&str>) -> Meta {
    let connection = Some(connection).filter(|name| !name.is_empty());
    let changes = json!({ "connection": connection, "file": file, "cmd:cwd": directory });
    changes.as_object().expect("made as one above").clone()
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::{ConnKeywords, ProjectConfigType};

    use super::*;

    fn labels(offer: &Offer, typed: &str) -> Vec<String> {
        let label = |section: Section| {
            let title = section.title.unwrap_or("-");
            section.entries.into_iter().map(move |entry| format!("{title}: {}", entry.label)).collect::<Vec<_>>()
        };
        offer.sections(typed).into_iter().flat_map(label).collect()
    }

    fn config() -> FullConfigType {
        let mut config = FullConfigType::default();
        let mut add = |name: &str, keywords| config.connections.insert(name.into(), keywords);
        add("me@last", ConnKeywords { display_order: 5.0, ..Default::default() });
        add("me@hidden", ConnKeywords { display_hidden: Some(true), ..Default::default() });
        add("me@bare", ConnKeywords { conn_wshenabled: Some(false), ..Default::default() });
        let project = ProjectConfigType { path: "~/site".into(), connection: "me@web".into(), ..Default::default() };
        config.projects.insert("Website".into(), project);
        config
    }

    #[test]
    fn everything_is_offered_before_anything_is_typed() {
        let config = config();
        let remote = ["me@last", "me@web", "me@hidden", "me@bare"].map(String::from);
        let statuses = HashMap::from([(
            "me@web".to_string(),
            ConnStatus { status: "connected".into(), active_conn_num: 2, ..Default::default() },
        )]);
        let mut offer = Offer {
            current: "me@web",
            local_name: "me@here",
            has_git_bash: true,
            wsl: &["Ubuntu".to_string()],
            remote: &remote,
            statuses: &statuses,
            config: &config,
            needs_wsh: false,
        };
        let all = [
            "Local: me@here",
            "Local: Git Bash",
            "Local: wsl://Ubuntu",
            "Remote: me@web",
            "Remote: me@bare",
            "Remote: me@last",
            "Projects: Website",
            "-: Disconnect me@web",
            "-: Edit Connections & Projects",
        ];
        assert_eq!(labels(&offer, ""), all);
        let remote = &offer.sections("")[1].entries[0];
        assert_eq!((remote.is_current, remote.color), (true, Some(0xaa67ff)));

        offer.needs_wsh = true;
        assert!(!labels(&offer, "").contains(&"Remote: me@bare".to_string()));
        offer.current = "me@last";
        assert_eq!(labels(&offer, "")[0], "-: Reconnect to me@last");
    }

    #[test]
    fn typing_filters_and_offers_a_new_connection() {
        let config = config();
        let remote = ["me@last".to_string(), "me@web".to_string()];
        let offer = Offer {
            current: "",
            local_name: "me@here",
            has_git_bash: false,
            wsl: &[],
            remote: &remote,
            statuses: &HashMap::new(),
            config: &config,
            needs_wsh: false,
        };
        assert_eq!(labels(&offer, "web"), ["Remote: me@web", "Projects: Website", "-: web (New Connection)"]);
        assert_eq!(labels(&offer, "me@web"), ["Remote: me@web"], "it exists already");
        assert_eq!(labels(&offer, "me@new"), ["-: me@new (New Connection)"]);
    }

    #[test]
    fn moving_forgets_the_place_on_the_old_computer() {
        let there = move_to("me@web", "/etc/hosts");
        assert_eq!(serde_json::Value::from(there), json!({ "connection": "me@web", "file": "~", "cmd:cwd": null }));
        assert_eq!(
            serde_json::Value::from(move_to("", "")),
            json!({ "connection": null, "file": "", "cmd:cwd": null })
        );
        let project = move_to_folder("", "~/site");
        assert_eq!(
            serde_json::Value::from(project),
            json!({ "connection": null, "file": "~/site", "cmd:cwd": "~/site" })
        );
    }
}
