//! The key of the setting `app:globalhotkey`, which works while another
//! application has the keyboard: it shows and hides one window, see
//! [`windows::toggle`].

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui_kit::*;

use crate::state::{AppEvent, AppState};
use crate::windows;

#[derive(Default)]
struct Registered {
    /// Made only when there is a key: on Linux it is a thread and a connection.
    manager: Option<GlobalHotKeyManager>,
    setting: String,
    key: Option<HotKey>,
}

impl Global for Registered {}

/// Once the configuration is known.
pub fn start(cx: &mut App) {
    if cx.has_global::<Registered>() {
        return;
    }
    cx.set_global(Registered::default());
    let (sender, mut presses) = unbounded();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state == HotKeyState::Pressed {
            let _ = sender.unbounded_send(());
        }
    }));
    cx.spawn(async move |cx| {
        while presses.next().await.is_some() {
            cx.update(windows::toggle);
        }
    })
    .detach();
    cx.subscribe(&AppState::entity(cx), |_, event, cx| {
        if matches!(event, AppEvent::Config) {
            register(cx);
        }
    })
    .detach();
    register(cx);
}

fn register(cx: &mut App) {
    let setting = AppState::config(cx).settings.app_globalhotkey.clone();
    let registered = cx.global_mut::<Registered>();
    if registered.setting == setting {
        return;
    }
    if let (Some(manager), Some(old)) = (&registered.manager, registered.key.take()) {
        let _ = manager.unregister(old);
    }
    registered.setting.clone_from(&setting);
    if setting.is_empty() {
        return;
    }
    let Some(key) = parse(&setting) else {
        return tracing::warn!(setting, "app:globalhotkey is not a key");
    };
    if registered.manager.is_none() {
        match GlobalHotKeyManager::new() {
            Ok(manager) => registered.manager = Some(manager),
            Err(error) => return tracing::warn!(%error, "no global hotkey on this system"),
        }
    }
    match registered.manager.as_ref().map(|manager| manager.register(key)) {
        Some(Err(error)) => tracing::warn!(%error, setting, "the global hotkey is not free"),
        _ => registered.key = Some(key),
    }
}

/// `Ctrl:Shift:c{Digit1}` and the like, as Wave writes keys.
fn parse(setting: &str) -> Option<HotKey> {
    let (mut modifiers, mut key) = (Vec::new(), None);
    for part in setting.split(':') {
        match part {
            "Cmd" | "Command" | "Meta" | "Super" => modifiers.push("super"),
            "Ctrl" | "Control" => modifiers.push("control"),
            "Alt" | "Option" => modifiers.push("alt"),
            "Shift" => modifiers.push("shift"),
            _ if key.is_some() => return None,
            " " => key = Some("Space"),
            "Decimal" => key = Some("NumpadDecimal"),
            "Add" => key = Some("NumpadAdd"),
            "Subtract" => key = Some("NumpadSubtract"),
            "Multiply" => key = Some("NumpadMultiply"),
            "Divide" => key = Some("NumpadDivide"),
            "Soft1" => key = Some("F21"),
            "Soft2" => key = Some("F22"),
            "Soft3" => key = Some("F23"),
            "Soft4" => key = Some("F24"),
            code => key = Some(code.strip_prefix("c{").and_then(|code| code.strip_suffix('}')).unwrap_or(code)),
        }
    }
    modifiers.push(key?);
    modifiers.join("+").parse().ok()
}

#[cfg(test)]
mod tests {
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};

    use super::parse;

    #[test]
    fn waves_way_to_write_keys_is_understood() {
        let key = |modifiers, code| Some(HotKey::new(Some(modifiers), code));
        assert_eq!(parse("Ctrl:Shift:a"), key(Modifiers::CONTROL | Modifiers::SHIFT, Code::KeyA));
        assert_eq!(parse("Cmd:c{Digit1}"), key(Modifiers::META, Code::Digit1));
        assert_eq!(parse("Option: "), key(Modifiers::ALT, Code::Space));
        assert_eq!(parse("Alt:ArrowUp"), key(Modifiers::ALT, Code::ArrowUp));
        assert_eq!(parse("F12"), Some(HotKey::new(None, Code::F12)));
        for nothing in ["", "Ctrl", "Ctrl:a:b", "Ctrl:nonsense"] {
            assert_eq!(parse(nothing), None, "{nothing}");
        }
    }
}
