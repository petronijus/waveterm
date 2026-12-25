//! Wave's key bindings, from `keybindings.json` with the user's own merged in
//! by `wavesrv`. They come before everything else a key could do: before the
//! terminal, before inputs and before GPUI Kit's bindings.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::*;
use wave_backend::rpc::KeybindingConfigType;

use crate::layout::Direction;
use crate::state::{AppEvent, AppState};

/// What a key can be bound to, as Wave's `keymodel.ts` names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NextTab,
    PreviousTab,
    NewTab,
    CloseTab,
    /// Open the tab again that was closed last.
    ReopenTab,
    /// Counted from 1.
    SwitchTab(usize),
    NewBlock,
    CloseBlock,
    SplitRight,
    SplitDown,
    Magnify,
    /// Give the active pane the keyboard again.
    Refocus,
    Focus(Direction),
    /// Counted from 1, as the overlay shows them.
    FocusNumber(usize),
    /// Wave has it for the block and renames the tab.
    Rename,
    ReplaceWithLauncher,
    Connection,
    Search,
    Escape,
    ToggleAi,
    FocusAi,
    /// The same on a key of its own for Windows.
    FocusAiWindows,
    MultiInput,
    /// A new block on this side of the active one.
    Split(Direction),
}

impl Command {
    fn parse(name: &str, argument: &str) -> Option<Self> {
        let direction = || match argument {
            "up" => Some(Direction::Up),
            "down" => Some(Direction::Down),
            "left" => Some(Direction::Left),
            "right" => Some(Direction::Right),
            _ => None,
        };
        let number = || argument.parse().ok().filter(|number| *number > 0);
        Some(match name {
            "tab:next" => Self::NextTab,
            "tab:prev" => Self::PreviousTab,
            "tab:new" => Self::NewTab,
            "tab:close" => Self::CloseTab,
            "tab:undo-close" => Self::ReopenTab,
            "tab:switch-num" => Self::SwitchTab(number()?),
            "block:new" => Self::NewBlock,
            "block:close" => Self::CloseBlock,
            "block:split-right" => Self::SplitRight,
            "block:split-down" => Self::SplitDown,
            "block:magnify" => Self::Magnify,
            "block:refocus" => Self::Refocus,
            "block:focus" => Self::Focus(direction()?),
            "block:focus-num" => Self::FocusNumber(number()?),
            "block:rename" => Self::Rename,
            "block:replace-launcher" => Self::ReplaceWithLauncher,
            "block:connection" => Self::Connection,
            "block:search" => Self::Search,
            "generic:escape" => Self::Escape,
            "ai:toggle" => Self::ToggleAi,
            "ai:focus" => Self::FocusAi,
            "ai:focus-windows" => Self::FocusAiWindows,
            "term:multi-input" => Self::MultiInput,
            "block:split-chord" => Self::Split(direction()?),
            _ => return None,
        })
    }
}

/// A command on its way from a key or a menu to the view that does it. Whoever
/// has nothing to do for it calls `cx.propagate()`; if nobody does, the key
/// goes on to the pane.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = keys, no_json)]
pub struct RunCommand(pub Command);

/// A key as Wave's bindings write it, such as `Ctrl:Shift:c{Digit1}`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    control: bool,
    alt: bool,
    shift: bool,
    /// Command on macOS, the Windows key elsewhere.
    platform: bool,
    name: Name,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Name {
    /// What the key says, as GPUI names it.
    Said(String),
    /// The digit printed on the key in the United States, whatever it types
    /// here: on a Czech keyboard the 1 is `+`.
    Digit(u8),
}

/// GPUI's names for the keys that have none of their own in Wave.
const NAMES: &[(&str, &str)] =
    &[("ArrowUp", "up"), ("ArrowDown", "down"), ("ArrowLeft", "left"), ("ArrowRight", "right"), (" ", "space")];

/// The unshifted and the shifted sign on the keys of an American keyboard.
/// GPUI reports the shifted one, where Wave's bindings say `Shift` and the
/// other.
const SHIFTED: &[(char, char)] = &[
    ('`', '~'),
    ('1', '!'),
    ('2', '@'),
    ('3', '#'),
    ('4', '$'),
    ('5', '%'),
    ('6', '^'),
    ('7', '&'),
    ('8', '*'),
    ('9', '('),
    ('0', ')'),
    ('-', '_'),
    ('=', '+'),
    ('[', '{'),
    (']', '}'),
    ('\\', '|'),
    (';', ':'),
    ('\'', '"'),
    (',', '<'),
    ('.', '>'),
    ('/', '?'),
];

impl Key {
    /// `keyutil.ts`, `parseKeyDescription`.
    fn parse(text: &str) -> Option<Self> {
        const IS_MAC: bool = cfg!(target_os = "macos");
        let text = text.replace(['(', ')'], "");
        let mut key =
            Self { control: false, alt: false, shift: false, platform: false, name: Name::Said(String::new()) };
        for part in text.split(':') {
            match part {
                "Cmd" if IS_MAC => key.platform = true,
                "Cmd" => key.alt = true,
                "Option" if IS_MAC => key.alt = true,
                "Option" | "Meta" => key.platform = true,
                "Alt" => key.alt = true,
                "Ctrl" => key.control = true,
                "Shift" => key.shift = true,
                name => {
                    if let Some(code) = name.strip_prefix("c{").and_then(|name| name.strip_suffix('}')) {
                        key.name = Self::physical(code)?;
                        continue;
                    }
                    key.shift |= name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase();
                    let known = NAMES.iter().find(|(wave, _)| *wave == name).map(|(_, own)| (*own).to_string());
                    key.name = Name::Said(known.unwrap_or_else(|| name.to_lowercase()));
                }
            }
        }
        (key.name != Name::Said(String::new())).then_some(key)
    }

    /// A key by its place, named as browsers do.
    fn physical(code: &str) -> Option<Name> {
        if let Some(digit) = code.strip_prefix("Digit").or_else(|| code.strip_prefix("Numpad")) {
            return digit.parse().ok().filter(|digit| *digit < 10).map(Name::Digit);
        }
        let name = code.strip_prefix("Key").unwrap_or(code);
        let sign = match name {
            "Backquote" => "`",
            "Minus" => "-",
            "Equal" => "=",
            "BracketLeft" => "[",
            "BracketRight" => "]",
            "Backslash" => "\\",
            "Semicolon" => ";",
            "Quote" => "'",
            "Comma" => ",",
            "Period" => ".",
            "Slash" => "/",
            name => NAMES.iter().find(|(wave, _)| *wave == name).map_or(name, |(_, own)| own),
        };
        Some(Name::Said(sign.to_lowercase()))
    }

    fn matches(&self, press: &Press) -> bool {
        let held = press.modifiers;
        if (self.control, self.alt, self.shift, self.platform) != (held.control, held.alt, held.shift, held.platform) {
            return false;
        }
        match &self.name {
            Name::Digit(digit) => press.digit == Some(*digit),
            Name::Said(name) => {
                let mut signs = name.chars();
                let shifted = signs.next().filter(|_| held.shift && signs.next().is_none());
                let shifted = shifted.and_then(|sign| SHIFTED.iter().find(|(plain, _)| *plain == sign));
                *name == press.key || shifted.is_some_and(|(_, shifted)| press.key.chars().eq([*shifted]))
            }
        }
    }
}

/// A key that was pressed.
struct Press {
    modifiers: Modifiers,
    key: String,
    /// Which digit is printed on the key in the United States, if one is.
    digit: Option<u8>,
}

impl Press {
    /// `held` are the modifiers as the keyboard has them: GPUI leaves Shift out
    /// when it is part of the sign.
    fn new(keystroke: &Keystroke, held: Modifiers, layout: &str) -> Self {
        let mut modifiers = keystroke.modifiers;
        let key = keystroke.key.clone();
        modifiers.shift |= held.shift;
        let mut signs = key.chars();
        let sign = signs.next().filter(|_| signs.next().is_none());
        let digit = sign.and_then(|sign| match sign.to_digit(10) {
            Some(digit) => Some(digit as u8),
            None => digit_key().or_else(|| digit_of(sign, layout)),
        });
        Self { modifiers, key, digit }
    }
}

/// The digit whose key types `sign`. For where the system does not tell which
/// key it was; a layout may use a sign for another digit than the others do.
fn digit_of(sign: char, layout: &str) -> Option<u8> {
    const AMERICAN: &str = ")!@#$%^&*(";
    /// German, and much of Europe with it.
    const EUROPEAN: &str = "=!\"§$%&/()";
    const CZECH: &str = "é+ěščřžýáí";
    const FRENCH: &str = "à&é\"'(-è_ç";
    let layout = layout.to_lowercase();
    let is_one_of = |names: &[&str]| names.iter().any(|name| layout.contains(name));
    let rows: &[&str] = if is_one_of(&["czech", "slovak"]) {
        &[CZECH, AMERICAN]
    } else if is_one_of(&["french", "belgian"]) {
        &[FRENCH]
    } else if is_one_of(&[
        "german",
        "austria",
        "swiss",
        "spanish",
        "italian",
        "portuguese",
        "swedish",
        "finnish",
        "norwegian",
        "danish",
    ]) {
        &[EUROPEAN]
    } else {
        &[AMERICAN, CZECH]
    };
    rows.iter().find_map(|row| row.chars().position(|own| own == sign)).map(|digit| digit as u8)
}

/// Which digit's key the event is about that AppKit handles right now.
#[cfg(target_os = "macos")]
fn digit_key() -> Option<u8> {
    use objc2_app_kit::{NSApplication, NSEventType};
    let app = NSApplication::sharedApplication(objc2::MainThreadMarker::new()?);
    let event = app.currentEvent().filter(|event| event.r#type() == NSEventType::KeyDown)?;
    // kVK_ANSI_0 to kVK_ANSI_9.
    const CODES: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    let code = event.keyCode();
    CODES.iter().position(|own| *own == code).map(|digit| digit as u8)
}

#[cfg(not(target_os = "macos"))]
fn digit_key() -> Option<u8> {
    None
}

/// The bindings, in the order of their precedence: the last one of a key wins.
#[derive(Default)]
struct Table {
    single: Vec<(Key, Command)>,
    chords: Vec<(Key, Key, Command)>,
}

impl Table {
    fn new(bindings: &[KeybindingConfigType]) -> Self {
        let mut table = Self::default();
        for binding in bindings {
            let Some(command) = Command::parse(&binding.command, &binding.command_str) else {
                tracing::warn!(command = binding.command, argument = binding.command_str, "unknown command for a key");
                continue;
            };
            for text in &binding.keys {
                // A space between two keys makes a chord, but it is also one.
                let parts: Vec<_> = text.split_whitespace().collect();
                let bound = match parts.as_slice() {
                    [] if !text.is_empty() => Key::parse(" ").map(|key| table.single.push((key, command))),
                    [key] => Key::parse(key).map(|key| table.single.push((key, command))),
                    [first, second] => Key::parse(first)
                        .zip(Key::parse(second))
                        .map(|(first, second)| table.chords.push((first, second, command))),
                    _ => None,
                };
                if bound.is_none() {
                    tracing::warn!(key = text, command = binding.command, "a key binding that cannot be read");
                }
            }
        }
        table.single.reverse();
        table.chords.reverse();
        table
    }
}

/// Wave's `CHORD_TIMEOUT`.
pub const CHORD: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Keys {
    table: Rc<Table>,
    /// The digit of a [`HostKey`] that is being pressed.
    digit: Option<u8>,
    /// The first key of a chord that waits for the second.
    pending: Option<Key>,
    forget: Option<Task<()>>,
    /// The modifiers of the last key that ran a command.
    modifiers: Modifiers,
    /// Nobody took the command that is being run.
    declined: bool,
    /// Who gets the commands of a window while nothing in it has the focus.
    homes: HashMap<WindowId, WeakFocusHandle>,
    is_disabled: bool,
}

impl Global for Keys {}

enum Found {
    Nothing,
    /// The first key of a chord, or the wrong second one.
    Consumed,
    Command(Command),
}

impl Keys {
    fn find(&mut self, press: &Press) -> Found {
        if let Some(first) = self.pending.take() {
            self.forget = None;
            let chord = self.table.chords.iter().find(|(own, second, _)| *own == first && second.matches(press));
            return chord.map_or(Found::Consumed, |(.., command)| Found::Command(*command));
        }
        if let Some((first, ..)) = self.table.chords.iter().find(|(first, ..)| first.matches(press)) {
            self.pending = Some(first.clone());
            return Found::Consumed;
        }
        let single = self.table.single.iter().find(|(key, _)| key.matches(press));
        single.map_or(Found::Nothing, |(_, command)| Found::Command(*command))
    }
}

/// Once, after the state of the app is there.
pub fn init(cx: &mut App) {
    cx.set_global(Keys::default());
    cx.subscribe(&AppState::entity(cx), |_, event, cx| {
        if matches!(event, AppEvent::Config) {
            let table = Rc::new(Table::new(&AppState::config(cx).keybindings));
            cx.global_mut::<Keys>().table = table;
        }
    })
    .detach();
    // Reached when no view did it.
    cx.on_action(|_: &RunCommand, cx| cx.global_mut::<Keys>().declined = true);
    cx.intercept_keystrokes(|event, window, cx| {
        if press(&event.keystroke, window, cx) {
            cx.stop_propagation();
        } else {
            // An action that ran for nothing has stopped the key as well.
            cx.propagate();
        }
    })
    .detach();
}

/// A key that GPUI did not see, as a web page had the keyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct HostKey {
    pub keystroke: Keystroke,
    /// See [`Name::Digit`].
    pub digit: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    Nothing,
    /// The key is the first one of a chord.
    First,
    Command,
}

/// Wave's bindings, for whoever sees a key before GPUI does.
#[derive(Clone, Default)]
pub struct Bound(Rc<Table>);

impl Bound {
    pub fn takes(&self, keystroke: &Keystroke, digit: Option<u8>) -> Takes {
        let press = Press { modifiers: keystroke.modifiers, key: keystroke.key.clone(), digit };
        if self.0.chords.iter().any(|(first, ..)| first.matches(&press)) {
            return Takes::First;
        }
        if self.0.single.iter().any(|(key, _)| key.matches(&press)) { Takes::Command } else { Takes::Nothing }
    }
}

pub fn bound(cx: &App) -> Bound {
    let keys = cx.global::<Keys>();
    if keys.is_disabled { Bound::default() } else { Bound(Rc::clone(&keys.table)) }
}

pub fn dispatch(HostKey { keystroke, digit }: HostKey, window: &mut Window, cx: &mut App) {
    cx.global_mut::<Keys>().digit = digit;
    window.dispatch_keystroke(keystroke, cx);
    cx.global_mut::<Keys>().digit = None;
}

/// Runs what is bound to a key, and returns whether the key is used up.
fn press(keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
    if keystroke.is_modifier_key() || cx.global::<Keys>().is_disabled {
        return false;
    }
    let mut press = Press::new(keystroke, window.modifiers(), cx.keyboard_layout().name());
    press.digit = cx.global::<Keys>().digit.or(press.digit);
    let modifiers = press.modifiers;
    let found = cx.global_mut::<Keys>().find(&press);
    match found {
        Found::Nothing => false,
        Found::Consumed => {
            if cx.global::<Keys>().pending.is_some() {
                let forget = cx.spawn(async move |cx| {
                    cx.background_executor().timer(CHORD).await;
                    cx.update(|cx| cx.global_mut::<Keys>().pending = None);
                });
                cx.global_mut::<Keys>().forget = Some(forget);
            }
            true
        }
        Found::Command(command) => {
            cx.global_mut::<Keys>().modifiers = modifiers;
            run(command, window, cx)
        }
    }
}

/// Returns whether anybody did it.
fn run(command: Command, window: &mut Window, cx: &mut App) -> bool {
    let Some(focus) = window.focused(cx).or_else(|| home(window, cx)) else { return false };
    cx.global_mut::<Keys>().declined = false;
    crate::flight::note(&format!("the command {command:?}"));
    focus.dispatch_action(&RunCommand(command), window, cx);
    !cx.global::<Keys>().declined
}

/// Sends the commands of a window to `home` while nothing in it has the focus.
pub fn set_home(home: &FocusHandle, window: &Window, cx: &mut App) {
    cx.global_mut::<Keys>().homes.insert(window.window_handle().window_id(), home.downgrade());
}

fn home(window: &Window, cx: &App) -> Option<FocusHandle> {
    cx.global::<Keys>().homes.get(&window.window_handle().window_id())?.upgrade()
}

/// Sends an action to the panes of a window, and what is around them, wherever
/// the focus is.
pub fn tell_panes(action: &dyn Action, window: &mut Window, cx: &mut App) {
    let action = action.boxed_clone();
    // Whoever says it may be asked by who hears it.
    window.defer(cx, move |window, cx| {
        if let Some(home) = home(window, cx) {
            home.dispatch_action(&*action, window, cx);
        }
    });
}

/// Wave's bindings do nothing while a dialog explains them.
pub fn set_enabled(is_enabled: bool, cx: &mut App) {
    cx.global_mut::<Keys>().is_disabled = !is_enabled;
}

/// Whether the settings leave Control-Shift with an arrow, which ran the
/// current command, to the program in the pane.
pub fn leaves_arrows(cx: &App) -> bool {
    let held = modifiers(cx);
    held.control && held.shift && AppState::config(cx).settings.app_disablectrlshiftarrows
}

/// The modifiers of the key that ran the current command.
pub fn modifiers(cx: &App) -> Modifiers {
    cx.global::<Keys>().modifiers
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use gpui_kit::{Keystroke, Modifiers, OperatingSystem};
    use wave_backend::rpc::KeybindingConfigType;

    use super::{Bound, Command, Found, Key, Keys, Press, Table, Takes, digit_of};
    use crate::layout::Direction;

    fn stroke(keys: &str) -> Keystroke {
        Keystroke::parse_with_os(keys, OperatingSystem::Mac).unwrap()
    }

    fn press(keys: &str) -> Press {
        Press::new(&stroke(keys), Modifiers::default(), "U.S.")
    }

    /// The table with one binding per key, and what each key says.
    fn table(bindings: &[(&str, &str, &str)]) -> Keys {
        let bindings: Vec<_> = bindings
            .iter()
            .map(|(key, command, argument)| KeybindingConfigType {
                command: (*command).into(),
                keys: vec![(*key).into()],
                command_str: (*argument).into(),
            })
            .collect();
        Keys { table: Rc::new(Table::new(&bindings)), ..Default::default() }
    }

    fn command(keys: &mut Keys, pressed: &str) -> Option<Command> {
        match keys.find(&press(pressed)) {
            Found::Command(command) => Some(command),
            _ => None,
        }
    }

    #[test]
    fn waves_keys_are_understood() {
        let main = if cfg!(target_os = "macos") { "cmd" } else { "alt" };
        for (wave, pressed) in [
            ("Cmd:d", format!("{main}-d")),
            ("Shift:Cmd:d", format!("{main}-shift-d")),
            ("Cmd:D", format!("{main}-shift-d")),
            ("Cmd:]", format!("{main}-]")),
            ("Ctrl:Shift:ArrowUp", "ctrl-shift-up".into()),
            ("F2", "f2".into()),
            ("Escape", "escape".into()),
            ("Ctrl:( )", "ctrl-space".into()),
            ("Ctrl:Space", "ctrl-space".into()),
            ("Ctrl:Shift:c{Digit1}", "ctrl-shift-1".into()),
            ("Ctrl:Shift:c{Numpad1}", "ctrl-shift-1".into()),
            ("Ctrl:c{KeyK}", "ctrl-k".into()),
            ("Ctrl:c{BracketLeft}", "ctrl-[".into()),
        ] {
            assert!(Key::parse(wave).is_some_and(|key| key.matches(&press(&pressed))), "{wave} {pressed}");
        }
        assert!(!Key::parse("Ctrl:d").unwrap().matches(&press("ctrl-shift-d")));
        assert_eq!(Key::parse("Ctrl:Shift"), None);
        assert_eq!(Key::parse("c{Digit12}"), None);
    }

    #[test]
    fn shifted_signs_are_the_keys_they_are_on() {
        // As GPUI reports them: the sign, without Shift.
        let shift = Modifiers::shift();
        let pressed = |keys: &str, layout: &str| Press::new(&stroke(keys), shift, layout);
        assert!(Key::parse("Ctrl:Shift:]").unwrap().matches(&pressed("ctrl-}", "U.S.")));
        assert!(!Key::parse("Ctrl:]").unwrap().matches(&pressed("ctrl-}", "U.S.")));
        for (keys, layout, digit) in
            [("ctrl-!", "U.S.", 1), ("ctrl-&", "U.S.", 7), ("ctrl-&", "German", 6), ("ctrl-7", "Czech", 7)]
        {
            let key = Key::parse(&format!("Ctrl:Shift:c{{Digit{digit}}}")).unwrap();
            assert!(key.matches(&pressed(keys, layout)), "{keys} {layout}");
        }
        assert_eq!(digit_of('é', "Czech"), Some(0));
    }

    #[test]
    fn the_last_binding_of_a_key_wins() {
        let mut keys = table(&[("F2", "block:rename", ""), ("F2", "tab:new", ""), ("F3", "no:such", "")]);
        assert_eq!(command(&mut keys, "f2"), Some(Command::NewTab));
        assert_eq!(command(&mut keys, "f3"), None);
    }

    #[test]
    fn commands_have_arguments() {
        for (name, argument, command) in [
            ("tab:switch-num", "3", Some(Command::SwitchTab(3))),
            ("tab:switch-num", "0", None),
            ("tab:switch-num", "", None),
            ("block:focus", "left", Some(Command::Focus(Direction::Left))),
            ("block:split-chord", "sideways", None),
        ] {
            assert_eq!(Command::parse(name, argument), command, "{name} {argument}");
        }
    }

    #[test]
    fn a_chord_takes_two_keys() {
        let mut keys = table(&[
            ("Ctrl:Shift:s ArrowUp", "block:split-chord", "up"),
            ("ArrowDown", "tab:new", ""),
            ("a b c", "tab:new", ""),
        ]);
        assert!(matches!(keys.find(&press("ctrl-shift-s")), Found::Consumed));
        assert_eq!(command(&mut keys, "up"), Some(Command::Split(Direction::Up)));
        assert!(matches!(keys.find(&press("up")), Found::Nothing));
        // A wrong second key does nothing, not even what it does alone.
        assert!(matches!(keys.find(&press("ctrl-shift-s")), Found::Consumed));
        assert!(matches!(keys.find(&press("down")), Found::Consumed));
        assert_eq!(command(&mut keys, "down"), Some(Command::NewTab));
    }

    #[test]
    fn it_is_known_before_which_keys_are_taken() {
        let keys = table(&[
            ("Cmd:d", "block:split-right", ""),
            ("Ctrl:Shift:c{Digit1}", "block:focus-num", "1"),
            ("Ctrl:Shift:s ArrowUp", "block:split-chord", "up"),
        ]);
        let bound = Bound(Rc::clone(&keys.table));
        let main = if cfg!(target_os = "macos") { "cmd" } else { "alt" };
        assert_eq!(bound.takes(&stroke(&format!("{main}-d")), None), Takes::Command);
        // The first digit on a Czech keyboard.
        assert_eq!(bound.takes(&stroke("ctrl-shift-+"), Some(1)), Takes::Command);
        assert_eq!(bound.takes(&stroke("ctrl-shift-+"), Some(2)), Takes::Nothing);
        assert_eq!(bound.takes(&stroke("ctrl-shift-s"), None), Takes::First);
        assert_eq!(bound.takes(&stroke("up"), None), Takes::Nothing);
    }

    #[test]
    fn every_default_binding_is_known() {
        // Wave's `pkg/wconfig/defaultconfig/keybindings.json`.
        let names = [
            "tab:next",
            "tab:prev",
            "tab:new",
            "tab:close",
            "tab:undo-close",
            "block:new",
            "block:close",
            "block:split-right",
            "block:split-down",
            "block:magnify",
            "block:refocus",
            "block:replace-launcher",
            "block:rename",
            "block:connection",
            "block:search",
            "generic:escape",
            "ai:toggle",
            "ai:focus",
            "ai:focus-windows",
            "term:multi-input",
        ];
        for name in names {
            assert!(Command::parse(name, "").is_some(), "{name}");
        }
    }
}
