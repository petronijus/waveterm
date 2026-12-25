//! The application's shortcuts while a page has the keyboard. The page is a
//! native view, so GPUI never sees its keys: each system hands them to
//! [`Chords::press`] first, and what that takes goes to GPUI instead of the
//! page. Nothing of this comes from the page itself.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use gpui_kit::*;

use crate::keys::{self, Bound, HostKey, Takes};

/// Editing in a page stays with the page, although GPUI Kit binds these keys
/// for its own inputs in every window.
const EDITING: &[&str] = &["a", "c", "v", "x", "y", "z", "backspace", "delete", "left", "right", "up", "down"];

/// The main key of the system's own shortcuts.
fn is_editing(keystroke: &Keystroke) -> bool {
    let Modifiers { control, alt, shift: _, platform, function: _ } = keystroke.modifiers;
    let is_main = if cfg!(target_os = "macos") { platform && !control && !alt } else { control && !platform && !alt };
    is_main && EDITING.contains(&keystroke.key.as_str())
}

/// A key as the system reports it.
#[derive(Debug, Default, Clone)]
pub struct Pressed {
    pub modifiers: Modifiers,
    /// What the key gives without modifiers, in GPUI's names.
    pub key: String,
    /// What it gives with Shift.
    pub shifted: String,
    /// Its name on an American keyboard: on a Czech one the keys for digits
    /// give letters, and Wave's shortcuts mean the place.
    pub place: &'static str,
}

impl Pressed {
    fn is(&self, wanted: &Keystroke) -> bool {
        let without_shift = |modifiers: Modifiers| Modifiers { shift: false, function: false, ..modifiers };
        if without_shift(self.modifiers) != without_shift(wanted.modifiers) {
            return false;
        }
        let same_shift = self.modifiers.shift == wanted.modifiers.shift;
        let is_letter = matches!(self.key.as_bytes(), [byte] if byte.is_ascii_alphanumeric());
        same_shift && (self.key == wanted.key || (!is_letter && self.place == wanted.key))
            // "cmd-{" is typed as Command, Shift and "[".
            || self.modifiers.shift && self.shifted == wanted.key && self.shifted != self.key.to_uppercase()
    }

    fn keystroke(&self) -> Keystroke {
        Keystroke { modifiers: self.modifiers, key: self.key.clone(), key_char: None }
    }

    fn digit(&self) -> Option<u8> {
        self.place.parse().ok()
    }
}

#[derive(Default)]
pub struct Chords {
    /// Wave's own bindings, which GPUI's keymap does not have.
    bound: RefCell<Bound>,
    /// When the first key of one with two keys was pressed.
    began: Cell<Option<Instant>>,
    taken: RefCell<Vec<Vec<Keystroke>>>,
    /// The first keys of a longer shortcut that is being typed.
    typed: RefCell<Vec<Keystroke>>,
    /// Whether Escape closes something of the app's.
    escape: Cell<bool>,
}

impl Chords {
    /// Takes what is bound where the page is, now that it has the focus.
    pub fn update(&self, window: &Window, cx: &App) {
        *self.bound.borrow_mut() = keys::bound(cx);
        self.began.set(None);
        let contexts = window.context_stack();
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let here = keymap.bindings().filter(|binding| {
            !binding.action().partial_eq(&NoAction {})
                && binding.predicate().is_none_or(|predicate| predicate.eval(&contexts))
        });
        self.set(here.map(|binding| binding.keystrokes().iter().map(|key| key.inner().clone()).collect()));
    }

    fn set(&self, chords: impl Iterator<Item = Vec<Keystroke>>) {
        *self.taken.borrow_mut() = chords.filter(|chord| chord.first().is_some_and(is_for_app)).collect();
        self.typed.borrow_mut().clear();
    }

    pub fn take_escape(&self, take: bool) {
        self.escape.set(take);
    }

    /// The key for GPUI; none when it is the page's.
    pub fn press(&self, pressed: &Pressed) -> Option<HostKey> {
        let digit = pressed.digit();
        let keystroke = match self.takes(pressed, digit) {
            true => pressed.keystroke(),
            false => self.press_other(pressed)?,
        };
        Some(HostKey { keystroke, digit })
    }

    /// Whether Wave has something bound to the key.
    fn takes(&self, pressed: &Pressed, digit: Option<u8>) -> bool {
        if self.began.take().is_some_and(|began| began.elapsed() < keys::CHORD) {
            return true;
        }
        let keystroke = pressed.keystroke();
        // The page keeps its plain keys, Escape among them.
        if !has_main_key(&keystroke) {
            return false;
        }
        let takes = self.bound.borrow().takes(&keystroke, digit);
        if takes == Takes::First {
            self.began.set(Some(Instant::now()));
        }
        takes != Takes::Nothing
    }

    fn press_other(&self, pressed: &Pressed) -> Option<Keystroke> {
        if self.escape.get() && pressed.key == "escape" && !pressed.modifiers.modified() {
            return Some(pressed.keystroke());
        }
        let mut typed = self.typed.borrow_mut();
        let taken = self.taken.borrow();
        let next = |chord: &&Vec<Keystroke>| {
            chord.starts_with(&typed) && chord.get(typed.len()).is_some_and(|key| pressed.is(key))
        };
        let Some(chord) = taken.iter().filter(next).max_by_key(|chord| chord.len()) else {
            // The key after the start of a shortcut never was for the page.
            let was_typing = !std::mem::take(&mut *typed).is_empty();
            return was_typing.then(|| pressed.keystroke());
        };
        let keystroke = chord[typed.len()].clone();
        if chord.len() > typed.len() + 1 {
            typed.push(keystroke.clone());
        } else {
            typed.clear();
        }
        Some(keystroke)
    }
}

/// Plain typing and the keys of a page are not.
fn is_for_app(keystroke: &Keystroke) -> bool {
    has_main_key(keystroke) && !is_editing(keystroke)
}

fn has_main_key(keystroke: &Keystroke) -> bool {
    let Modifiers { control, alt, platform, .. } = keystroke.modifiers;
    let is_function_key = keystroke.key.strip_prefix('f').is_some_and(|number| number.parse::<u8>().is_ok());
    control || alt || platform || is_function_key
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Keystroke, Modifiers};

    use super::{Chords, Pressed};

    fn chords(bound: &[&str]) -> Chords {
        let parse = |text: &str| Keystroke::parse(Box::leak(text.to_string().into_boxed_str())).unwrap();
        let chords = Chords::default();
        chords.set(bound.iter().map(|chord| chord.split(' ').map(parse).collect()));
        chords
    }

    fn pressed(modifiers: &str, key: &str, shifted: &str, place: &'static str) -> Pressed {
        let has = |name| modifiers.contains(name);
        let modifiers = Modifiers {
            control: has("ctrl"),
            alt: has("alt"),
            shift: has("shift"),
            platform: has("cmd"),
            function: false,
        };
        Pressed { modifiers, key: key.into(), shifted: shifted.into(), place }
    }

    fn taken(chords: &Chords, pressed: Pressed) -> Option<String> {
        chords.press(&pressed).map(|key| key.keystroke.key)
    }

    #[test]
    fn only_bound_keys_are_taken() {
        let chords = chords(&["alt-cmd-d", "ctrl-shift-home", "f2", "tab", "enter"]);
        assert_eq!(taken(&chords, pressed("alt cmd", "d", "D", "d")).as_deref(), Some("d"));
        assert_eq!(taken(&chords, pressed("ctrl shift", "home", "", "")).as_deref(), Some("home"));
        assert_eq!(taken(&chords, pressed("", "f2", "", "")).as_deref(), Some("f2"));
        for (modifiers, key) in [("", "d"), ("shift", "d"), ("alt cmd shift", "d"), ("", "tab"), ("", "enter")] {
            assert_eq!(taken(&chords, pressed(modifiers, key, "", "")), None, "{modifiers} {key}");
        }
    }

    #[test]
    fn editing_stays_with_the_page() {
        let main = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        let bound: Vec<String> = ["c", "v", "shift-z", "l"].iter().map(|key| format!("{main}-{key}")).collect();
        let chords = chords(&bound.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(taken(&chords, pressed(main, "c", "C", "c")), None);
        assert_eq!(taken(&chords, pressed(main, "v", "V", "v")), None);
        assert_eq!(taken(&chords, pressed(&format!("{main} shift"), "z", "Z", "z")), None);
        assert_eq!(taken(&chords, pressed(main, "l", "L", "l")).as_deref(), Some("l"));
    }

    #[test]
    fn keys_are_found_on_other_keyboards() {
        let chords = chords(&["ctrl-shift-1", "alt-cmd-{", "alt-cmd-y"]);
        // The first digit on a Czech keyboard.
        assert_eq!(taken(&chords, pressed("ctrl shift", "+", "1", "1")).as_deref(), Some("1"));
        assert_eq!(taken(&chords, pressed("alt cmd shift", "[", "{", "[")).as_deref(), Some("{"));
        // Z and Y changed places: what the key gives counts.
        assert_eq!(taken(&chords, pressed("alt cmd", "z", "Z", "y")), None);
        assert_eq!(taken(&chords, pressed("alt cmd", "y", "Y", "z")).as_deref(), Some("y"));
    }

    #[test]
    fn after_the_first_key_of_a_shortcut_the_next_one_is_taken() {
        let chords = chords(&["ctrl-shift-s up", "ctrl-shift-s down"]);
        assert_eq!(taken(&chords, pressed("", "up", "", "")), None);
        assert_eq!(taken(&chords, pressed("ctrl shift", "s", "S", "s")).as_deref(), Some("s"));
        assert_eq!(taken(&chords, pressed("", "down", "", "")).as_deref(), Some("down"));
        assert_eq!(taken(&chords, pressed("", "down", "", "")), None);
        assert_eq!(taken(&chords, pressed("ctrl shift", "s", "S", "s")).as_deref(), Some("s"));
        assert_eq!(taken(&chords, pressed("", "x", "X", "x")).as_deref(), Some("x"), "it ends the shortcut");
        assert_eq!(taken(&chords, pressed("", "x", "X", "x")), None);
    }

    #[test]
    fn escape_is_the_pages_unless_something_is_open() {
        let chords = chords(&[]);
        assert_eq!(taken(&chords, pressed("", "escape", "", "")), None);
        chords.take_escape(true);
        assert_eq!(taken(&chords, pressed("", "escape", "", "")).as_deref(), Some("escape"));
    }
}
