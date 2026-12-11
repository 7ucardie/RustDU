//! The menus as data, and the two places RustDU itself shows them: a row inside the window
//! (Windows and Linux) and the menu bar at the top of the screen (macOS). Inside the Patina suite
//! the host shows them instead.

use eframe::egui;

/// One menu of the app, as data: the same description feeds the macOS menu bar, the menu row
/// inside the window on other systems, and the Patina suite.
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub title: String,
    pub items: Vec<MenuItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuItem {
    Action {
        /// Stable id, handed back to `App::menu_action`. Lowercase, dot separated, e.g. "file.open".
        id: String,
        label: String,
        enabled: bool,
        /// Some for an item that shows a tick.
        checked: Option<bool>,
        shortcut: Option<egui::KeyboardShortcut>,
    },
    Submenu(Menu),
    Separator,
}

impl MenuItem {
    pub fn action(id: &str, label: &str) -> MenuItem {
        MenuItem::Action {
            id: id.to_string(),
            label: label.to_string(),
            enabled: true,
            checked: None,
            shortcut: None,
        }
    }

    pub fn enabled(mut self, on: bool) -> MenuItem {
        if let MenuItem::Action { enabled, .. } = &mut self {
            *enabled = on;
        }
        self
    }

    pub fn checked(mut self, on: bool) -> MenuItem {
        if let MenuItem::Action { checked, .. } = &mut self {
            *checked = Some(on);
        }
        self
    }

    pub fn shortcut(mut self, keys: egui::KeyboardShortcut) -> MenuItem {
        if let MenuItem::Action { shortcut, .. } = &mut self {
            *shortcut = Some(keys);
        }
        self
    }
}

/// Draws the menus as a row inside the window and returns the id of the item clicked this frame.
pub fn show(ui: &mut egui::Ui, menus: &[Menu]) -> Option<String> {
    let mut clicked = None;
    egui::MenuBar::new().ui(ui, |ui| {
        for menu in menus {
            ui.menu_button(&menu.title, |ui| show_items(ui, &menu.items, &mut clicked));
        }
    });
    clicked
}

/// Draws menu items into an open menu, such as a right-click menu, as the menu row draws them:
/// disabled ones disabled, with their shortcut. Returns the id of the item clicked this frame.
pub(crate) fn items(ui: &mut egui::Ui, items: &[MenuItem]) -> Option<String> {
    let mut clicked = None;
    show_items(ui, items, &mut clicked);
    clicked
}

fn show_items(ui: &mut egui::Ui, items: &[MenuItem], clicked: &mut Option<String>) {
    for item in items {
        match item {
            MenuItem::Action {
                id,
                label,
                enabled,
                checked,
                shortcut,
            } => {
                let keys = shortcut.map(|s| ui.ctx().format_shortcut(&s));
                let hit = match *checked {
                    Some(mut on) => {
                        let text = match &keys {
                            Some(k) => format!("{label}   {k}"),
                            None => label.clone(),
                        };
                        // The menu stays open: several ticks are often changed in one visit.
                        ui.add_enabled(*enabled, egui::Checkbox::new(&mut on, text))
                            .clicked()
                    }
                    None => {
                        let mut button = egui::Button::new(label);
                        if let Some(k) = keys {
                            button = button.shortcut_text(k);
                        }
                        let hit = ui.add_enabled(*enabled, button).clicked();
                        if hit {
                            ui.close();
                        }
                        hit
                    }
                };
                if hit {
                    *clicked = Some(id.clone());
                }
            }
            MenuItem::Submenu(sub) => {
                ui.menu_button(&sub.title, |ui| show_items(ui, &sub.items, clicked));
            }
            MenuItem::Separator => {
                ui.separator();
            }
        }
    }
}

/// Whether the macOS menu bar answers this shortcut itself, so the window must not handle the key
/// as well. Only shortcuts with ⌘ go to the menu bar: a bare key there would be taken from
/// whatever has the keyboard focus.
pub(crate) fn native_delivers(shortcut: &egui::KeyboardShortcut) -> bool {
    #[cfg(target_os = "macos")]
    {
        native::accelerator(shortcut).is_some()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = shortcut;
        false
    }
}

/// True when only the enabled state and the ticks differ: the items can then be updated where
/// they are, which does not close a menu the user has open.
#[cfg(any(target_os = "macos", test))]
fn same_shape(a: &[Menu], b: &[Menu]) -> bool {
    fn items(a: &[MenuItem], b: &[MenuItem]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|pair| match pair {
                (
                    MenuItem::Action {
                        id: ia,
                        label: la,
                        checked: ca,
                        shortcut: sa,
                        ..
                    },
                    MenuItem::Action {
                        id: ib,
                        label: lb,
                        checked: cb,
                        shortcut: sb,
                        ..
                    },
                ) => ia == ib && la == lb && ca.is_some() == cb.is_some() && sa == sb,
                (MenuItem::Submenu(x), MenuItem::Submenu(y)) => {
                    x.title == y.title && items(&x.items, &y.items)
                }
                (MenuItem::Separator, MenuItem::Separator) => true,
                _ => false,
            })
    }
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.title == y.title && items(&x.items, &y.items))
}

#[cfg(target_os = "macos")]
pub use native::Native;
#[cfg(target_os = "macos")]
pub(crate) use native::deliver;

#[cfg(target_os = "macos")]
mod native {
    use super::{Menu, MenuItem, same_shape};
    use eframe::egui;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tray_icon::menu as muda;
    use tray_icon::menu::accelerator::{Accelerator, Code, Modifiers};

    /// Menu-bar ids carry this prefix: muda has one event handler for every menu of the process,
    /// and the tray menu's events arrive in the same one.
    const PREFIX: &str = "menu:";

    static CLICKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// For the process-wide muda event handler: takes the event if it is from the menu bar.
    pub(crate) fn deliver(id: &str) -> bool {
        let Some(id) = id.strip_prefix(PREFIX) else {
            return false;
        };
        if let Ok(mut clicked) = CLICKED.lock() {
            clicked.push(id.to_string());
        }
        true
    }

    pub(super) fn accelerator(shortcut: &egui::KeyboardShortcut) -> Option<Accelerator> {
        let m = shortcut.modifiers;
        if !(m.command || m.mac_cmd) {
            return None;
        }
        let mut mods = Modifiers::META;
        mods.set(Modifiers::SHIFT, m.shift);
        mods.set(Modifiers::ALT, m.alt);
        // On macOS egui's `command` is ⌘, so `ctrl` is only ever the real Control key.
        mods.set(Modifiers::CONTROL, m.ctrl);
        Some(Accelerator::new(mods, code(shortcut.logical_key)?))
    }

    fn code(key: egui::Key) -> Option<Code> {
        use egui::Key;
        Some(match key {
            Key::A => Code::KeyA,
            Key::B => Code::KeyB,
            Key::C => Code::KeyC,
            Key::D => Code::KeyD,
            Key::E => Code::KeyE,
            Key::F => Code::KeyF,
            Key::G => Code::KeyG,
            Key::H => Code::KeyH,
            Key::I => Code::KeyI,
            Key::J => Code::KeyJ,
            Key::K => Code::KeyK,
            Key::L => Code::KeyL,
            Key::M => Code::KeyM,
            Key::N => Code::KeyN,
            Key::O => Code::KeyO,
            Key::P => Code::KeyP,
            Key::Q => Code::KeyQ,
            Key::R => Code::KeyR,
            Key::S => Code::KeyS,
            Key::T => Code::KeyT,
            Key::U => Code::KeyU,
            Key::V => Code::KeyV,
            Key::W => Code::KeyW,
            Key::X => Code::KeyX,
            Key::Y => Code::KeyY,
            Key::Z => Code::KeyZ,
            Key::Num0 => Code::Digit0,
            Key::Num1 => Code::Digit1,
            Key::Num2 => Code::Digit2,
            Key::Num3 => Code::Digit3,
            Key::Num4 => Code::Digit4,
            Key::Num5 => Code::Digit5,
            Key::Num6 => Code::Digit6,
            Key::Num7 => Code::Digit7,
            Key::Num8 => Code::Digit8,
            Key::Num9 => Code::Digit9,
            Key::Period => Code::Period,
            Key::Comma => Code::Comma,
            Key::Enter => Code::Enter,
            _ => return None,
        })
    }

    enum Live {
        Plain(muda::MenuItem),
        Check(muda::CheckMenuItem),
    }

    /// The menu bar at the top of the screen. Create and use it on the main thread only.
    pub struct Native {
        app_name: String,
        last: Vec<Menu>,
        /// Kept alive: dropping it would take the menus down with it.
        bar: Option<muda::Menu>,
        live: HashMap<String, Live>,
        /// A click on a ticked item flips its tick natively, whatever the app then decides.
        stale: bool,
    }

    impl Default for Native {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Native {
        pub fn new() -> Self {
            Native {
                app_name: String::new(),
                last: Vec::new(),
                bar: None,
                live: HashMap::new(),
                stale: false,
            }
        }

        /// Builds the menu bar, or brings it up to date; does nothing when `menus` is what is shown.
        pub fn set(&mut self, app_name: &str, menus: &[Menu]) {
            let built = self.bar.is_some() && self.app_name == app_name;
            if built && !self.stale && self.last == menus {
                return;
            }
            if built && same_shape(&self.last, menus) {
                self.update(menus);
            } else {
                self.rebuild(app_name, menus);
            }
            self.app_name = app_name.to_string();
            self.last = menus.to_vec();
            self.stale = false;
        }

        /// Ids clicked since the last call.
        pub fn clicked(&mut self) -> Vec<String> {
            let clicked = CLICKED
                .lock()
                .map(|mut c| std::mem::take(&mut *c))
                .unwrap_or_default();
            self.stale |= !clicked.is_empty();
            clicked
        }

        fn update(&self, menus: &[Menu]) {
            fn walk(live: &HashMap<String, Live>, items: &[MenuItem]) {
                for item in items {
                    match item {
                        MenuItem::Action {
                            id,
                            enabled,
                            checked,
                            ..
                        } => match live.get(id) {
                            Some(Live::Plain(i)) => i.set_enabled(*enabled),
                            Some(Live::Check(i)) => {
                                i.set_enabled(*enabled);
                                i.set_checked(checked.unwrap_or(false));
                            }
                            None => {}
                        },
                        MenuItem::Submenu(sub) => walk(live, &sub.items),
                        MenuItem::Separator => {}
                    }
                }
            }
            for menu in menus {
                walk(&self.live, &menu.items);
            }
        }

        fn rebuild(&mut self, app_name: &str, menus: &[Menu]) {
            self.live.clear();
            let bar = muda::Menu::new();
            // macOS makes the first menu of the bar the application menu, whatever its title.
            let app_menu = muda::Submenu::new(app_name, true);
            let _ = app_menu.append_items(&[
                &muda::PredefinedMenuItem::about(Some(&format!("About {app_name}")), None),
                &muda::PredefinedMenuItem::separator(),
            ]);
            let own = menus.first().filter(|m| m.title == app_name);
            if let Some(own) = own {
                self.append(&app_menu, &own.title, &own.items);
                let _ = app_menu.append(&muda::PredefinedMenuItem::separator());
            }
            let _ = app_menu.append_items(&[
                &muda::PredefinedMenuItem::hide(Some(&format!("Hide {app_name}"))),
                &muda::PredefinedMenuItem::hide_others(None),
                &muda::PredefinedMenuItem::show_all(None),
                &muda::PredefinedMenuItem::separator(),
                &muda::PredefinedMenuItem::quit(Some(&format!("Quit {app_name}"))),
            ]);
            let _ = bar.append(&app_menu);
            for menu in menus.iter().skip(usize::from(own.is_some())) {
                let sub = muda::Submenu::new(&menu.title, true);
                self.append(&sub, &menu.title, &menu.items);
                let _ = bar.append(&sub);
            }
            bar.init_for_nsapp();
            self.bar = Some(bar);
        }

        fn append(&mut self, to: &muda::Submenu, title: &str, items: &[MenuItem]) {
            for item in items {
                let _ = match item {
                    MenuItem::Action {
                        id,
                        label,
                        enabled,
                        checked,
                        shortcut,
                    } => {
                        if let Some(standard) = text_editing(title, id) {
                            to.append(&standard)
                        } else {
                            let native_id = format!("{PREFIX}{id}");
                            let keys = shortcut.as_ref().and_then(accelerator);
                            match checked {
                                Some(on) => {
                                    let i = muda::CheckMenuItem::with_id(
                                        native_id, label, *enabled, *on, keys,
                                    );
                                    let r = to.append(&i);
                                    self.live.insert(id.clone(), Live::Check(i));
                                    r
                                }
                                None => {
                                    let i =
                                        muda::MenuItem::with_id(native_id, label, *enabled, keys);
                                    let r = to.append(&i);
                                    self.live.insert(id.clone(), Live::Plain(i));
                                    r
                                }
                            }
                        }
                    }
                    MenuItem::Submenu(sub) => {
                        let child = muda::Submenu::new(&sub.title, true);
                        self.append(&child, &sub.title, &sub.items);
                        to.append(&child)
                    }
                    MenuItem::Separator => to.append(&muda::PredefinedMenuItem::separator()),
                };
            }
        }
    }

    /// The standard items of an Edit menu go to whatever has the keyboard focus, which only the
    /// system's own items do: a text field in a system dialog needs them too.
    fn text_editing(menu: &str, id: &str) -> Option<muda::PredefinedMenuItem> {
        if menu != "Edit" {
            return None;
        }
        Some(match id {
            "edit.undo" => muda::PredefinedMenuItem::undo(None),
            "edit.redo" => muda::PredefinedMenuItem::redo(None),
            "edit.cut" => muda::PredefinedMenuItem::cut(None),
            "edit.copy" => muda::PredefinedMenuItem::copy(None),
            "edit.paste" => muda::PredefinedMenuItem::paste(None),
            "edit.select_all" => muda::PredefinedMenuItem::select_all(None),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(id: &str, enabled: bool, checked: Option<bool>) -> MenuItem {
        MenuItem::Action {
            id: id.into(),
            label: id.to_uppercase(),
            enabled,
            checked,
            shortcut: None,
        }
    }

    fn menu(items: Vec<MenuItem>) -> Vec<Menu> {
        vec![Menu {
            title: "File".into(),
            items,
        }]
    }

    #[test]
    fn shape_ignores_enabled_and_ticks_only() {
        let base = menu(vec![
            action("a", true, None),
            MenuItem::Separator,
            MenuItem::Submenu(Menu {
                title: "Sub".into(),
                items: vec![action("b", true, Some(false))],
            }),
        ]);
        let toggled = menu(vec![
            action("a", false, None),
            MenuItem::Separator,
            MenuItem::Submenu(Menu {
                title: "Sub".into(),
                items: vec![action("b", true, Some(true))],
            }),
        ]);
        assert!(same_shape(&base, &toggled));
        let shorter = menu(vec![action("a", true, None)]);
        assert!(!same_shape(&base, &shorter));
        let renamed = menu(vec![
            action("c", true, None),
            MenuItem::Separator,
            MenuItem::Submenu(Menu {
                title: "Sub".into(),
                items: vec![action("b", true, Some(false))],
            }),
        ]);
        assert!(!same_shape(&base, &renamed));
        // A tick appearing means another kind of native item.
        assert!(!same_shape(
            &menu(vec![action("a", true, None)]),
            &menu(vec![action("a", true, Some(true))])
        ));
    }

    #[test]
    fn only_command_shortcuts_go_to_the_menu_bar() {
        let open = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
        let bare = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Backspace);
        assert_eq!(native_delivers(&open), cfg!(target_os = "macos"));
        assert!(!native_delivers(&bare));
    }
}
