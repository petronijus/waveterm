//! Context menus with closures. The system draws them (GPUI on Linux), so they
//! may lie over a web page, which nothing GPUI draws on macOS and Windows can.

use std::rc::Rc;

use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::*;

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// Picks an entry of the menu that was shown last.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = menu, no_json)]
struct Pick(usize);

#[derive(Default)]
struct Shown {
    window: Option<AnyWindowHandle>,
    /// Since the last press of a button.
    is_coming: bool,
    entries: Vec<Run>,
}

impl Global for Shown {}

/// A button of the mouse goes down in a window; before any view hears of it.
pub fn on_press(cx: &mut App) {
    cx.global_mut::<Shown>().is_coming = false;
}

/// For a view whose menu needs a moment before [`Menu::show`].
pub fn announce(cx: &mut App) {
    cx.global_mut::<Shown>().is_coming = true;
}

/// Whether a view has a menu for this press.
pub fn is_coming(cx: &App) -> bool {
    cx.global::<Shown>().is_coming
}

enum Item {
    Separator,
    Entry { label: SharedString, checked: bool, disabled: bool, run: Run },
    Submenu(SharedString, Menu),
}

#[derive(Default)]
pub struct Menu(Vec<Item>);

impl Menu {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn item(self, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.entry(label, false, false, run)
    }

    pub fn checked(
        self,
        label: impl Into<SharedString>,
        checked: bool,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.entry(label, checked, false, run)
    }

    pub fn entry(
        mut self,
        label: impl Into<SharedString>,
        checked: bool,
        disabled: bool,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.0.push(Item::Entry { label: label.into(), checked, disabled, run: Rc::new(run) });
        self
    }

    pub fn submenu(mut self, label: impl Into<SharedString>, menu: Self) -> Self {
        self.0.push(Item::Submenu(label.into(), menu));
        self
    }

    /// Not at the start, and never two in a row.
    pub fn separator(mut self) -> Self {
        if !matches!(self.0.last(), None | Some(Item::Separator)) {
            self.0.push(Item::Separator);
        }
        self
    }

    /// Adds the other menu's items below a separator.
    pub fn section(self, other: Self) -> Self {
        if other.0.is_empty() {
            return self;
        }
        let mut whole = self.separator();
        whole.0.extend(other.0);
        whole
    }

    pub fn show(self, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        announce(cx);
        let mut entries = Vec::new();
        let menu = build(self, &mut entries);
        if entries.is_empty() {
            return;
        }
        cx.set_global(Shown { window: Some(window.window_handle()), is_coming: true, entries });
        menu.show(at, window, cx);
    }
}

fn build(menu: Menu, entries: &mut Vec<Run>) -> NativeMenu {
    menu.0.into_iter().fold(NativeMenu::new(), |native, item| match item {
        Item::Separator => native.separator(),
        Item::Submenu(label, menu) => native.submenu(label, build(menu, entries)),
        Item::Entry { label, checked, disabled, run } => {
            let pick = Box::new(Pick(entries.len()));
            entries.push(run);
            match (disabled, checked) {
                (true, _) => native.menu_with_disabled(label, true, pick),
                (false, true) => native.menu_with_check(label, true, pick),
                (false, false) => native.menu(label, pick),
            }
        }
    })
}

pub fn init(cx: &mut App) {
    cx.set_global(Shown::default());
    cx.on_action(|pick: &Pick, cx| {
        let shown = cx.global::<Shown>();
        let (Some(window), Some(run)) = (shown.window, shown.entries.get(pick.0).cloned()) else { return };
        // The window is still busy with the action.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| run(window, cx));
        });
    });
}
