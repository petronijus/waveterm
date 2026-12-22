//! Keys and mouse events in the shape a UI toolkit has them, translated to
//! what Ghostty's encoders take.

use libghostty_vt::{Error, key, mouse};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    /// Command on macOS, the Windows key elsewhere.
    pub platform: bool,
}

impl Modifiers {
    fn to_mods(self) -> key::Mods {
        let mut mods = key::Mods::empty();
        mods.set(key::Mods::SHIFT, self.shift);
        mods.set(key::Mods::ALT, self.alt);
        mods.set(key::Mods::CTRL, self.ctrl);
        mods.set(key::Mods::SUPER, self.platform);
        mods
    }
}

/// A key press.
#[derive(Debug, Clone, Default)]
pub struct KeyInput {
    /// The key's name: `a`, `enter`, `left`, `f5`.
    pub key: String,
    /// The text it types, if any.
    pub text: Option<String>,
    pub modifiers: Modifiers,
    pub repeat: bool,
}

impl KeyInput {
    pub(crate) fn to_event(&self) -> Result<key::Event<'static>, Error> {
        let mut event = key::Event::new()?;
        event
            .set_action(if self.repeat { key::Action::Repeat } else { key::Action::Press })
            .set_key(named_key(&self.key))
            .set_mods(self.modifiers.to_mods());
        if let Some(c) = single_char(&self.key) {
            event.set_unshifted_codepoint(c);
        }
        // Control characters are the encoder's to derive from the key.
        if let Some(text) = self.text.as_deref().filter(|t| !t.is_empty() && !t.chars().any(char::is_control)) {
            // Shift was spent on producing this text; Alt still means Alt.
            let spent = Modifiers { shift: self.modifiers.shift, ..Default::default() };
            event.set_consumed_mods(spent.to_mods()).set_utf8(Some(text));
        }
        Ok(event)
    }
}

fn single_char(name: &str) -> Option<char> {
    if name == "space" {
        return Some(' ');
    }
    let mut chars = name.chars();
    chars.next().filter(|_| chars.next().is_none())
}

fn named_key(name: &str) -> key::Key {
    use key::Key as K;
    const LETTERS: [K; 26] = [
        K::A,
        K::B,
        K::C,
        K::D,
        K::E,
        K::F,
        K::G,
        K::H,
        K::I,
        K::J,
        K::K,
        K::L,
        K::M,
        K::N,
        K::O,
        K::P,
        K::Q,
        K::R,
        K::S,
        K::T,
        K::U,
        K::V,
        K::W,
        K::X,
        K::Y,
        K::Z,
    ];
    const DIGITS: [K; 10] =
        [K::Digit0, K::Digit1, K::Digit2, K::Digit3, K::Digit4, K::Digit5, K::Digit6, K::Digit7, K::Digit8, K::Digit9];
    const FUNCTION: [K; 20] = [
        K::F1,
        K::F2,
        K::F3,
        K::F4,
        K::F5,
        K::F6,
        K::F7,
        K::F8,
        K::F9,
        K::F10,
        K::F11,
        K::F12,
        K::F13,
        K::F14,
        K::F15,
        K::F16,
        K::F17,
        K::F18,
        K::F19,
        K::F20,
    ];
    if let [byte] = name.as_bytes() {
        match byte {
            b'a'..=b'z' => return LETTERS[usize::from(byte - b'a')],
            b'A'..=b'Z' => return LETTERS[usize::from(byte - b'A')],
            b'0'..=b'9' => return DIGITS[usize::from(byte - b'0')],
            _ => {}
        }
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<usize>().ok())
        && let Some(key) = n.checked_sub(1).and_then(|i| FUNCTION.get(i))
    {
        return *key;
    }
    match name {
        "enter" => K::Enter,
        "tab" => K::Tab,
        "backspace" => K::Backspace,
        "escape" => K::Escape,
        "space" | " " => K::Space,
        "delete" => K::Delete,
        "insert" => K::Insert,
        "home" => K::Home,
        "end" => K::End,
        "pageup" => K::PageUp,
        "pagedown" => K::PageDown,
        "up" => K::ArrowUp,
        "down" => K::ArrowDown,
        "left" => K::ArrowLeft,
        "right" => K::ArrowRight,
        "-" => K::Minus,
        "=" => K::Equal,
        "[" => K::BracketLeft,
        "]" => K::BracketRight,
        "\\" => K::Backslash,
        ";" => K::Semicolon,
        "'" => K::Quote,
        "`" => K::Backquote,
        "," => K::Comma,
        "." => K::Period,
        "/" => K::Slash,
        _ => K::Unidentified,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy)]
pub struct MouseInput {
    pub action: MouseAction,
    /// The button pressed, released, or held while moving.
    pub button: Option<MouseButton>,
    pub modifiers: Modifiers,
    /// In the units of [`crate::Size`]'s cells, from the grid's top left.
    pub x: f32,
    pub y: f32,
}

impl MouseInput {
    pub(crate) fn to_event(self) -> Result<mouse::Event<'static>, Error> {
        let mut event = mouse::Event::new()?;
        event
            .set_action(match self.action {
                MouseAction::Press => mouse::Action::Press,
                MouseAction::Release => mouse::Action::Release,
                MouseAction::Move => mouse::Action::Motion,
            })
            .set_button(self.button.map(|button| match button {
                MouseButton::Left => mouse::Button::Left,
                MouseButton::Middle => mouse::Button::Middle,
                MouseButton::Right => mouse::Button::Right,
                MouseButton::WheelUp => mouse::Button::Four,
                MouseButton::WheelDown => mouse::Button::Five,
            }))
            .set_mods(self.modifiers.to_mods())
            .set_position(mouse::Position { x: self.x, y: self.y });
        Ok(event)
    }
}
