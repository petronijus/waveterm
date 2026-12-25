//! Keys, text from input methods, and the mouse.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_term::{KeyInput, MouseAction, MouseButton as TermButton, MouseInput, SelectionKind};

use super::{Blink, TerminalView, aliases};
use crate::pane::PaneEvent;

/// How often a selection scrolls on while the pointer is beside the pane.
const SCROLL_ON: Duration = Duration::from_millis(50);

const NONE: Modifiers = Modifiers { control: false, alt: false, shift: false, platform: false, function: false };
const SHIFT: Modifiers = Modifiers { shift: true, ..NONE };
const CTRL: Modifiers = Modifiers { control: true, ..NONE };
const CTRL_SHIFT: Modifiers = Modifiers { control: true, shift: true, ..NONE };
const COMMAND: Modifiers = Modifiers { platform: true, ..NONE };
/// Of Wave's own shortcuts.
const MAIN: Modifiers = if cfg!(target_os = "macos") { COMMAND } else { Modifiers { alt: true, ..NONE } };
/// Opens links.
const OPEN: Modifiers = if cfg!(target_os = "macos") { COMMAND } else { CTRL };

/// What the mouse is in the middle of.
#[derive(Default)]
pub struct Pointer {
    dragging: Option<Dragging>,
    /// The button went down on this link, with the key that opens links.
    pressed_link: Option<String>,
    /// Wheel movement not yet worth a whole row.
    wheel: Pixels,
}

struct Dragging {
    kind: SelectionKind,
    from: (usize, usize),
    position: Point<Pixels>,
    has_moved: bool,
    scrolling: Option<Task<()>>,
}

impl TerminalView {
    /// Everything the user types or pastes goes through here.
    pub fn type_in(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.is_empty() || self.is_uploading {
            return;
        }
        self.terminal.clear_selection();
        // The cursor is seen while something is typed.
        self.blink = Blink::default();
        let expanded = (!self.settings.aliases.is_empty() && matches!(*bytes, [b' ' | b'\t']))
            .then(|| {
                let is_paste_marked = self.terminal.takes_bracketed_paste();
                aliases::expand(&bytes, &self.terminal.text_before_cursor(), &self.settings.aliases, is_paste_marked)
            })
            .flatten();
        let typed = |bytes: &[u8]| PaneEvent::Typed(String::from_utf8_lossy(bytes).into_owned().into());
        if let Some(parts) = expanded {
            parts.iter().for_each(|part| cx.emit(typed(part)));
            self.terminal.send_apart(parts);
        } else {
            cx.emit(typed(&bytes));
            self.terminal.send(bytes);
        }
        cx.notify();
    }

    pub fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Keystroke { modifiers, key, key_char } = &event.keystroke;
        if self.marked.is_some() {
            return;
        }
        if self.on_own_key(*modifiers, key, cx) {
            return cx.stop_propagation();
        }
        if modifiers.platform {
            return;
        }
        // Text goes through the input method: dead keys, composition, AltGr
        // and Option characters all end up in `replace_text_in_range`.
        let is_option = cfg!(target_os = "macos") && modifiers.alt;
        let is_meta = is_option && self.settings.option_is_meta;
        let is_text = key_char.as_deref().is_some_and(|text| !text.chars().any(char::is_control));
        let writes = event.prefer_character_input || !modifiers.control && (!modifiers.alt || is_option);
        if is_text && writes && !is_meta {
            return;
        }
        let text = match is_meta && key.chars().count() == 1 {
            // Not what Option makes of it.
            true if modifiers.shift => Some(key.to_uppercase()),
            true => Some(key.clone()),
            false => key_char.clone(),
        };
        let input = KeyInput { key: key.clone(), text, modifiers: term_modifiers(*modifiers), repeat: event.is_held };
        let bytes = self.terminal.key_bytes(&input);
        if !bytes.is_empty() {
            self.type_in(bytes, cx);
            cx.stop_propagation();
        }
    }

    /// Keys that mean something here and nothing to the program.
    fn on_own_key(&mut self, modifiers: Modifiers, key: &str, cx: &mut Context<Self>) -> bool {
        let is_mac = cfg!(target_os = "macos");
        let screen = &self.grid.screen;
        let page = screen.rows.len();
        match key {
            "end" if modifiers == SHIFT || is_mac && modifiers == COMMAND => self.terminal.scroll_to(screen.total),
            "home" if modifiers == SHIFT || is_mac && modifiers == COMMAND => self.terminal.scroll_to(0),
            "pagedown" if modifiers == SHIFT => self.terminal.scroll_to(screen.top + page),
            "pageup" if modifiers == SHIFT => self.terminal.scroll_to(screen.top.saturating_sub(page)),
            "left" if is_mac && modifiers == COMMAND => self.type_in(b"\x01".to_vec(), cx),
            "right" if is_mac && modifiers == COMMAND => self.type_in(b"\x05".to_vec(), cx),
            "enter" if modifiers == SHIFT && self.settings.shift_enter_is_newline => {
                self.type_in(b"\n".to_vec(), cx);
            }
            "v" if modifiers == CTRL_SHIFT || modifiers == CTRL && self.settings.ctrl_v_pastes => {
                self.paste_clipboard(cx);
            }
            "c" if modifiers == CTRL_SHIFT => self.copy(cx),
            "k" if modifiers == MAIN => self.terminal.clear(),
            "enter" if modifiers == NONE && self.waits_for_start(cx) => self.restart(cx),
            _ => return false,
        }
        true
    }

    /// Whether nothing runs until the user says so.
    fn waits_for_start(&self, cx: &App) -> bool {
        match self.program_state() {
            "done" => true,
            // A shell starts by itself, and what is typed until then is for it.
            "init" => self.status.is_some() && self.is_command(cx),
            _ => false,
        }
    }

    fn send_mouse(
        &self,
        action: MouseAction,
        button: Option<TermButton>,
        position: Point<Pixels>,
        modifiers: Modifiers,
    ) -> bool {
        // Shift is how to select text in a program that takes the mouse.
        if modifiers.shift {
            return false;
        }
        let offset = (position - self.grid.bounds.origin) * self.grid.scale();
        self.terminal.mouse(&MouseInput {
            action,
            button,
            modifiers: term_modifiers(modifiers),
            x: offset.x.as_f32(),
            y: offset.y.as_f32(),
        })
    }

    pub fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let (row, column) = self.grid.cell_under(event.position);
        if event.button == MouseButton::Left && event.modifiers == OPEN {
            self.pointer.pressed_link = self.terminal.link_at(row, column).map(|link| link.address);
            if self.pointer.pressed_link.is_some() {
                return;
            }
        }
        let is_taken = self.send_mouse(MouseAction::Press, term_button(event.button), event.position, event.modifiers);
        match event.button {
            MouseButton::Right => {
                if is_taken {
                    // The menu gets the release.
                    self.send_mouse(MouseAction::Release, Some(TermButton::Right), event.position, event.modifiers);
                } else if cfg!(target_os = "macos") && !self.is_selected(row, column) {
                    self.terminal.start_selection(SelectionKind::Word, row, column);
                    self.on_selected(cx);
                }
                self.show_menu(event.position, window, cx);
            }
            MouseButton::Left if !is_taken => {
                let kind = match event.click_count {
                    2 => SelectionKind::Word,
                    3 => SelectionKind::Line,
                    _ if event.modifiers.alt => SelectionKind::Rectangle,
                    _ => SelectionKind::Cell,
                };
                if event.modifiers == SHIFT && self.has_selection() {
                    self.terminal.extend_selection(row, column);
                } else {
                    self.terminal.start_selection(kind, row, column);
                }
                self.pointer.dragging = Some(Dragging {
                    kind,
                    from: (row, column),
                    position: event.position,
                    has_moved: false,
                    scrolling: None,
                });
            }
            #[cfg(target_os = "linux")]
            MouseButton::Middle if !is_taken => {
                if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
                    self.type_in(self.terminal.paste_bytes(&text), cx);
                }
            }
            _ => {}
        }
    }

    pub fn on_mouse_move(&mut self, event: &MouseMoveEvent, is_over: bool, cx: &mut Context<Self>) {
        if let Some(dragging) = &mut self.pointer.dragging {
            dragging.position = event.position;
            let cell = self.grid.cell_under(event.position);
            if cell == dragging.from && !dragging.has_moved {
                return;
            }
            dragging.has_moved = true;
            let bounds = self.grid.bounds;
            let is_beside = event.position.y < bounds.top() || event.position.y > bounds.bottom();
            if !is_beside {
                dragging.scrolling = None;
            } else if dragging.scrolling.is_none() {
                dragging.scrolling = Some(Self::scroll_on(cx));
            }
            return self.terminal.extend_selection(cell.0, cell.1);
        }
        self.follow_link(event.position, is_over, cx);
        if is_over {
            let button = event.pressed_button.and_then(term_button);
            self.send_mouse(MouseAction::Move, button, event.position, event.modifiers);
        }
    }

    /// While the selection leads out of the pane, faster the further it does.
    fn scroll_on(cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SCROLL_ON).await;
                let step = this.update(cx, |this, _| {
                    let Some(dragging) = &this.pointer.dragging else { return };
                    let bounds = this.grid.bounds;
                    let above = (bounds.top() - dragging.position.y).max(px(0.0));
                    let below = (dragging.position.y - bounds.bottom()).max(px(0.0));
                    let rows = ((above - below) / this.grid.cell().height).clamp(-10.0, 10.0);
                    this.terminal.scroll(if rows > 0.0 { rows.ceil() } else { rows.floor() } as i32);
                    let (row, column) = this.grid.cell_under(dragging.position);
                    this.terminal.extend_selection(row, column);
                });
                if step.is_err() {
                    return;
                }
            }
        })
    }

    pub fn on_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let (row, column) = self.grid.cell_under(event.position);
        if let Some(pressed) = self.pointer.pressed_link.take() {
            if self.terminal.link_at(row, column).is_some_and(|link| link.address == pressed) {
                self.open_link(&pressed, cx);
            }
            return;
        }
        let Some(dragging) = self.pointer.dragging.take() else {
            if self.grid.bounds.contains(&event.position) {
                self.send_mouse(MouseAction::Release, term_button(event.button), event.position, event.modifiers);
            }
            return;
        };
        let is_click = !dragging.has_moved && event.click_count == 1;
        if is_click && dragging.kind == SelectionKind::Rectangle {
            self.terminal.clear_selection();
            self.move_cursor_to(row, column, cx);
        } else if !is_click {
            self.on_selected(cx);
        }
    }

    /// With the arrow keys, which is all a program understands.
    fn move_cursor_to(&mut self, row: usize, column: usize, cx: &mut Context<Self>) {
        let screen = &self.grid.screen;
        let Some(cursor) = screen.cursor.filter(|_| screen.scrolled_back() == 0) else { return };
        let bytes: Vec<u8> = steps((cursor.row, cursor.column), (row, column))
            .into_iter()
            .flat_map(|(key, count)| {
                self.terminal.key_bytes(&KeyInput { key: key.into(), ..Default::default() }).repeat(count)
            })
            .collect();
        self.type_in(bytes, cx);
    }

    fn is_selected(&self, row: usize, column: usize) -> bool {
        let row = self.grid.screen.rows.get(row);
        row.and_then(|row| row.selected).is_some_and(|(first, last)| (first..=last).contains(&column))
    }

    pub fn has_selection(&self) -> bool {
        self.terminal.selected_text().is_some_and(|text| !text.is_empty())
    }

    pub fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, _: &mut Context<Self>) {
        let height = self.grid.cell().height;
        self.pointer.wheel += event.delta.pixel_delta(height).y;
        let rows = (self.pointer.wheel / height).trunc() as i32;
        if rows == 0 {
            return;
        }
        self.pointer.wheel -= height * rows as f32;
        let button = if rows > 0 { TermButton::WheelUp } else { TermButton::WheelDown };
        for _ in 0..rows.unsigned_abs() {
            if !self.send_mouse(MouseAction::Press, Some(button), event.position, event.modifiers) {
                return self.terminal.scroll(rows);
            }
        }
    }
}

/// Between the terminal and the interface of the program in it.
pub fn switches_app(event: &KeyDownEvent) -> bool {
    event.keystroke.key == "escape" && event.keystroke.modifiers == MAIN
}

/// Which arrows lead from one cell to another, and how often.
fn steps(from: (usize, usize), to: (usize, usize)) -> Vec<(&'static str, usize)> {
    let way = |from: usize, to: usize, back, forth| (if to < from { back } else { forth }, from.abs_diff(to));
    let ways = [way(from.0, to.0, "up", "down"), way(from.1, to.1, "left", "right")];
    ways.into_iter().filter(|(_, count)| *count > 0).collect()
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        // An empty selection tells the system there is a place to type.
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        self.type_in(text.as_bytes().to_vec(), cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Where the input method puts its candidates.
        let cursor = self.grid.screen.cursor?;
        Some(Bounds::new(self.grid.origin_of(cursor.row, cursor.column), self.grid.cell()))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

fn term_modifiers(m: Modifiers) -> wave_term::Modifiers {
    wave_term::Modifiers { shift: m.shift, alt: m.alt, ctrl: m.control, platform: m.platform }
}

fn term_button(button: MouseButton) -> Option<TermButton> {
    match button {
        MouseButton::Left => Some(TermButton::Left),
        MouseButton::Middle => Some(TermButton::Middle),
        MouseButton::Right => Some(TermButton::Right),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::steps;

    #[test]
    fn arrows_lead_to_a_clicked_cell() {
        assert_eq!(steps((3, 10), (3, 4)), [("left", 6)]);
        assert_eq!(steps((3, 10), (1, 12)), [("up", 2), ("right", 2)]);
        assert!(steps((3, 10), (3, 10)).is_empty());
    }
}
