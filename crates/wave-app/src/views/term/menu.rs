//! The context menu of the terminal and of its header.

use std::collections::BTreeMap;

use gpui_kit::*;
use serde_json::{Value, json};
use url::Url;
use wave_backend::rpc::FullConfigType;

use super::links::open_inside;
use super::{TerminalView, block, is_remote};
use crate::connections;
use crate::menu::{self, Menu};
use crate::pane::{PaneEvent, Placement};
use crate::state::{AppState, call};

const TMUX: &str = "term:tmux:session";

impl TerminalView {
    pub fn show_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        menu::announce(cx);
        // The link may be under the pointer no more when they are known.
        let link = self.hover.as_ref().and_then(|hover| Url::parse(hover.address()).ok());
        let asked = self.ask_for_tmux_sessions(cx);
        cx.spawn_in(window, async move |this, cx| {
            if let Some(asked) = asked {
                asked.await;
            }
            let _ = this.update_in(cx, |this, window, cx| this.content_menu(link, cx).show(at, window, cx));
        })
        .detach();
    }

    /// Those of another computer; there are none otherwise.
    pub fn ask_for_tmux_sessions(&self, cx: &mut Context<Self>) -> Option<Task<()>> {
        let connection = self.connection(cx);
        if !is_remote(&connection) || self.is_app(cx) {
            return None;
        }
        let sessions = call(&self.context.client, move |client| client.rpc().list_tmux_sessions(&connection));
        Some(cx.spawn(async move |this, cx| {
            // Without a connection or without tmux there are none.
            let sessions = sessions.await.unwrap_or_default();
            let _ = this.update(cx, |this, _| this.tmux_sessions = sessions);
        }))
    }

    /// What a menu's entry does to the view.
    fn act(
        &self,
        cx: &Context<Self>,
        act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let this = cx.weak_entity();
        move |window, cx| {
            let _ = this.update(cx, |this, cx| act(this, window, cx));
        }
    }

    /// Changes the block's metadata.
    fn set(&self, cx: &Context<Self>, changes: Value) -> impl Fn(&mut Window, &mut App) + 'static {
        self.act(cx, move |this, _, cx| this.set_meta(changes.clone(), cx))
    }

    fn content_menu(&self, link: Option<Url>, cx: &mut Context<Self>) -> Menu {
        let mut menu = Menu::new();
        if let Some(raw) = self.terminal.selected_text().filter(|text| !text.is_empty()) {
            let copy = |text: String| {
                move |_: &mut Window, cx: &mut App| cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
            };
            let context = SharedString::from(raw.clone());
            let tidy = self.copy_text().unwrap_or_default();
            menu = menu
                .item("Copy", copy(tidy))
                .item("Copy Raw", copy(raw))
                .separator()
                .item("Send to Wave AI", self.act(cx, move |_, _, cx| cx.emit(PaneEvent::AddContext(context.clone()))))
                .separator();
        }
        if let Some(url) = link {
            let label = url.host_str().map_or("Open URL".into(), |host| format!("Open URL ({host})"));
            let address = url.to_string();
            menu = menu
                .item(label, self.act(cx, move |_, _, cx| cx.emit(open_inside(&url))))
                .item("Open URL in External Browser", move |_, cx| cx.open_url(&address))
                .separator();
        }
        let size = if self.is_magnified { "Un-Magnify Block" } else { "Magnify Block" };
        menu.item("Paste", self.act(cx, |this, _, cx| this.paste_clipboard(cx)))
            .separator()
            .item(size, self.act(cx, |_, _, cx| cx.emit(PaneEvent::Magnify)))
            .section(self.settings_menu(cx))
    }

    pub fn settings_menu(&self, cx: &mut Context<Self>) -> Menu {
        let config = AppState::config(cx);
        let split = |placement| {
            self.act(cx, move |this, _, cx| {
                cx.emit(PaneEvent::Open(this.context.meta.read(cx).all().clone(), placement));
            })
        };
        let mut menu = Menu::new();
        if is_remote(&self.connection(cx)) {
            menu = menu.submenu("Tmux Sessions", self.tmux_menu(cx)).separator();
        }
        menu = menu
            .item("Split Horizontally", split(Placement::Right))
            .item("Split Vertically", split(Placement::Down))
            .separator();
        // In a shell on another computer the folder is one of there.
        let is_elsewhere = self.shell.last_command.as_deref().is_some_and(|it| it.trim_start().starts_with("ssh "));
        if !self.text(cx, "cmd:cwd").is_empty() && !is_elsewhere {
            let open = self.act(cx, |this, _, cx| {
                let mut meta = block("preview", json!({ "file": this.text(cx, "cmd:cwd") }));
                let connection = this.connection(cx);
                if !connection.is_empty() {
                    meta.insert("connection".into(), connection.into());
                }
                cx.emit(PaneEvent::Open(meta, Placement::Auto));
            });
            menu = menu.item("File Browser", open).separator();
        }
        let menu = menu
            .item("Save Session As...", self.act(cx, Self::save_session))
            .separator()
            .submenu("Terminal Theme", self.theme_menu(&config, cx))
            .submenu("UI Theme", self.interface_menu(&config, cx))
            .submenu("Font Size", self.font_menu(&config, cx))
            .submenu("Cursor", self.cursor_menu(cx))
            .submenu("Transparency", self.transparency_menu(cx))
            .separator()
            .submenu("Advanced", self.advanced_menu(&config, cx));
        if !self.has_toolbar(cx) {
            return menu;
        }
        menu.separator().item("Close Toolbar", self.act(cx, |this, _, cx| this.close_toolbar(cx)))
    }

    fn tmux_menu(&self, cx: &Context<Self>) -> Menu {
        let current = self.text(cx, TMUX);
        let sessions = with_current(&self.tmux_sessions, &current);
        if sessions.is_empty() {
            return Menu::new().entry("(No tmux sessions)", false, true, |_, _| {});
        }
        sessions.into_iter().fold(Menu::new(), |menu, session| {
            let is_current = session == current;
            // Choosing the current one again leaves it.
            let wanted = if is_current { Value::Null } else { session.clone().into() };
            let run = self.act(cx, move |this, _, cx| {
                this.set_meta(json!({ TMUX: wanted }), cx);
                this.restart(cx);
            });
            menu.checked(session, is_current, run)
        })
    }

    fn theme_menu(&self, config: &FullConfigType, cx: &Context<Self>) -> Menu {
        let current = self.text(cx, "term:theme");
        let set = |theme: Value| self.set(cx, json!({ "term:theme": theme }));
        let menu = Menu::new().checked("Default", current.is_empty(), set(Value::Null));
        let themes = ordered(&config.term_themes, |theme| (theme.display_order, &theme.display_name));
        themes
            .into_iter()
            .fold(menu, |menu, (name, shown)| menu.checked(shown, *name == current, set(name.as_str().into())))
    }

    fn interface_menu(&self, config: &FullConfigType, cx: &Context<Self>) -> Menu {
        let current = Some(config.settings.app_theme.as_str()).filter(|name| !name.is_empty()).unwrap_or("dracula");
        let themes = ordered(&config.ui_themes, |theme| (theme.display_order, &theme.display_name));
        let menu = themes.into_iter().fold(Menu::new(), |menu, (name, shown)| {
            let theme = name.clone();
            let set = self.act(cx, move |this, _, cx| {
                let settings = wave_backend::Meta::from_iter([("app:theme".to_string(), theme.clone().into())]);
                this.ask(cx, move |client| client.rpc().set_config(&settings));
            });
            menu.checked(shown, name == current, set)
        });
        let edit = self.act(cx, |_, _, cx| {
            cx.emit(PaneEvent::Open(block("themeeditor", Value::Null), Placement::Auto));
        });
        menu.separator().item("Edit Themes…", edit)
    }

    fn font_menu(&self, config: &FullConfigType, cx: &Context<Self>) -> Menu {
        let current = self.context.meta.read(cx).get::<f64>("term:fontsize");
        let otherwise = Some(config.settings.term_fontsize).filter(|size| *size != 0.0).unwrap_or(12.0);
        let set = |size: Value| self.set(cx, json!({ "term:fontsize": size }));
        let menu = Menu::new().checked(format!("Default ({otherwise}px)"), current.is_none(), set(Value::Null));
        (6..=18).fold(menu, |menu, size| {
            menu.checked(format!("{size}px"), current == Some(f64::from(size)), set(size.into()))
        })
    }

    fn cursor_menu(&self, cx: &Context<Self>) -> Menu {
        let meta = self.context.meta.read(cx);
        let (shape, blinks) = (meta.get::<String>("term:cursor"), meta.get::<bool>("term:cursorblink"));
        let is_default = shape.is_none() && blinks.is_none();
        let shape = shape.filter(|shape| matches!(shape.as_str(), "underline" | "bar")).unwrap_or("block".into());
        let set =
            |shape: Value, blinks: Value| self.set(cx, json!({ "term:cursor": shape, "term:cursorblink": blinks }));
        let menu = Menu::new().checked("Default", is_default, set(Value::Null, Value::Null));
        let shapes = [("Block", "block"), ("Bar", "bar"), ("Underline", "underline")];
        let kinds = shapes.into_iter().flat_map(|(label, name)| [(label, name, false), (label, name, true)]);
        kinds.fold(menu, |menu, (label, name, is_blinking)| {
            let label = if is_blinking { format!("{label} (Blinking)") } else { label.into() };
            let is_current = !is_default && shape == name && blinks.unwrap_or(false) == is_blinking;
            menu.checked(label, is_current, set(name.into(), is_blinking.into()))
        })
    }

    fn transparency_menu(&self, cx: &Context<Self>) -> Menu {
        let current = self.context.meta.read(cx).get::<f64>("term:transparency");
        let kinds = [("Default", None), ("Transparent Background", Some(0.5)), ("No Transparency", Some(0.0))];
        kinds.into_iter().fold(Menu::new(), |menu, (label, value)| {
            menu.checked(label, current == value, self.set(cx, json!({ "term:transparency": value })))
        })
    }

    fn advanced_menu(&self, config: &FullConfigType, cx: &Context<Self>) -> Menu {
        let meta = self.context.meta.read(cx);
        let choice = |key: &str, current: Value, choices: &[(&str, Value)]| {
            choices.iter().fold(Menu::new(), |menu, (label, value)| {
                menu.checked((*label).to_string(), current == *value, self.set(cx, json!({ key: value })))
            })
        };
        let is_on = |key: &str| Value::from(meta.get::<bool>(key).unwrap_or(false));
        let on_off = [("On", true.into()), ("Off", false.into())];
        let paste = config.settings.term_allowbracketedpaste.unwrap_or(true);
        let paste = if paste { "Default (On)" } else { "Default (Off)" };
        let pastes = [(paste, Value::Null), ("On", true.into()), ("Off", false.into())];
        let debugs = [("Off", Value::Null), ("Info", "info".into()), ("Verbose", "debug".into())];
        let key = "term:allowbracketedpaste";
        let pastes = choice(key, meta.get::<bool>(key).into(), &pastes);
        let key = "term:conndebug";
        let debugged = meta.get::<String>(key).filter(|level| !level.is_empty());
        let menu = Menu::new()
            .submenu("Allow Bracketed Paste Mode", pastes)
            .item("Force Restart Controller", self.act(cx, |this, _, cx| this.restart(cx)))
            .submenu("Clear Output On Restart", choice("cmd:clearonstart", is_on("cmd:clearonstart"), &on_off))
            .submenu("Run On Startup", choice("cmd:runonstart", is_on("cmd:runonstart"), &on_off))
            .submenu("Debug Connection", choice(key, debugged.into(), &debugs));
        let Some(is_durable) = self.is_durable(config, cx) else { return menu };
        let label = if is_durable { "Standard" } else { "Durable" };
        let restart = self.act(cx, move |this, _, cx| {
            connections::restart_shell(&this.context.meta, Some(!is_durable), cx);
        });
        let durability = Menu::new().item(format!("Restart Session in {label} Mode"), restart);
        menu.submenu("Session Durability", durability)
    }

    /// Whether the shell outlives its connection; none where it has none.
    fn is_durable(&self, config: &FullConfigType, cx: &App) -> Option<bool> {
        let meta = self.context.meta.read(cx);
        if meta.text("controller") != "shell" {
            return None;
        }
        if self.remote_session.as_ref().is_some_and(|session| !session.job_id.is_empty()) {
            return Some(true);
        }
        let connection = meta.text("connection");
        if !is_remote(connection) {
            return None;
        }
        let of_connection = || config.connections.get(connection).and_then(|connection| connection.term_durable);
        Some(meta.get("term:durable").or_else(of_connection).or(config.settings.term_durable).unwrap_or(true))
    }

    /// Everything the terminal has, into a file.
    fn save_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let terminal = std::sync::Arc::clone(&self.terminal);
        let home = std::env::home_dir().unwrap_or_default();
        cx.spawn_in(window, async move |_, cx| {
            let contents = blocking::unblock(move || terminal.contents()).await;
            let problem = if contents.trim().is_empty() {
                "No scrollback content to save.".into()
            } else {
                let chosen = cx.update(|_, cx| cx.prompt_for_new_path(&home, Some("session.log")))?;
                let Some(path) = chosen.await?? else { return anyhow::Ok(()) };
                match blocking::unblock(move || std::fs::write(path, contents)).await {
                    Ok(()) => return Ok(()),
                    Err(error) => format!("Failed to save session scrollback: {error}"),
                }
            };
            cx.prompt(PromptLevel::Warning, &problem, None, &["OK"]).await?;
            Ok(())
        })
        .detach_and_log_err(cx);
    }
}

/// The sessions there are, and the one that is used although it is gone, so
/// that it can be left.
fn with_current(sessions: &[String], current: &str) -> Vec<String> {
    let gone = (!current.is_empty() && !sessions.iter().any(|session| session == current)).then(|| current.into());
    gone.into_iter().chain(sessions.iter().cloned()).collect()
}

/// By their place, with the name to show.
fn ordered<T>(themes: &BTreeMap<String, T>, look: impl Fn(&T) -> (f64, &String)) -> Vec<(&String, String)> {
    let mut themes: Vec<_> = themes.iter().map(|(name, theme)| (name, look(theme))).collect();
    themes.sort_by(|(_, (one, _)), (_, (other, _))| one.total_cmp(other));
    let shown = |name: &String, shown: &String| if shown.is_empty() { name.clone() } else { shown.clone() };
    themes.into_iter().map(|(name, (_, title))| (name, shown(name, title))).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{ordered, with_current};

    #[test]
    fn a_tmux_session_that_is_gone_can_still_be_left() {
        let sessions = ["one".to_string(), "two".to_string()];
        assert_eq!(with_current(&sessions, ""), ["one", "two"]);
        assert_eq!(with_current(&sessions, "two"), ["one", "two"]);
        assert_eq!(with_current(&sessions, "old"), ["old", "one", "two"]);
        assert!(with_current(&[], "").is_empty());
    }

    #[test]
    fn themes_have_their_order_and_a_name() {
        let theme = |order: f64, shown: &str| (order, shown.to_string());
        let themes = [("a", theme(3.0, "Third")), ("b", theme(1.0, "")), ("c", theme(1.0, "Second"))];
        let themes: BTreeMap<_, _> = themes.map(|(name, theme)| (name.to_string(), theme)).into();
        let shown: Vec<_> = ordered(&themes, |theme| (theme.0, &theme.1)).into_iter().map(|(_, shown)| shown).collect();
        assert_eq!(shown, ["b", "Second", "Third"]);
    }
}
