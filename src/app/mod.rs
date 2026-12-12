//! GTK application: main window with tabbed/split terminal workspace.
//!
//! Workspace layout (Phase 4 v1): a `GtkNotebook` of tabs; each tab is a
//! single terminal or one `GtkPaned` split (side-by-side or stacked,
//! one level). Layout (tab count + split orientations) persists to
//! `workspace.toml` — layout only, never process state.

pub mod command_blocks;
pub mod keys;
pub mod lua_actions;
pub mod terminal_widget;

use crate::config::Config;
use gtk4::glib;
use gtk4::glib::subclass::prelude::*;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use terminal_widget::TerminalWidget;

const APP_ID: &str = "org.pibble.Pibble";

pub fn run() -> ExitCode {
    let config = Config::load();
    let app = gtk4::Application::new(Some(APP_ID), gtk4::gio::ApplicationFlags::empty());
    let exit_config = config.clone();
    app.connect_activate(move |app| {
        build_window(app, &exit_config);
    });
    app.run_with_args::<&str>(&[]).into()
}

struct TabPage {
    number: usize,
    primary: TerminalWidget,
    second: Option<TerminalWidget>,
    split: Option<gtk4::Orientation>,
    paned: Option<gtk4::Paned>,
    label: gtk4::Label,
    label_box: gtk4::Box,
}

/// Unparent a widget from whatever container currently holds it
/// (padded box or paned), so it can be re-wrapped/reinserted cleanly.
fn detach_widget(w: &gtk4::Widget) {
    w.unparent();
}

/// Wrap a terminal in a padded card box (visual breathing room; the
/// widget's CSS class clips it to rounded corners).
fn padded(term: &TerminalWidget) -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    b.set_margin_start(6);
    b.set_margin_end(6);
    b.set_margin_top(6);
    b.set_margin_bottom(6);
    b.append(term);
    // Clicks on the card margin focus the terminal inside (the widget's
    // own click gesture only fires inside its allocation).
    let click = gtk4::GestureClick::new();
    let weak = term.downgrade();
    click.connect_pressed(move |_, _, _, _| {
        if let Some(t) = weak.upgrade() {
            t.grab_focus();
        }
    });
    b.add_controller(click);
    b
}

/// Focus a terminal once layout settles: `grab_focus()` on a widget that
/// was just (re)inserted but not yet realized silently does nothing,
/// leaving keyboard input with no target after split/unsplit.
fn focus_deferred(term: &TerminalWidget) {
    let weak = term.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(t) = weak.upgrade() {
            t.grab_focus();
        }
    });
}

#[derive(Clone)]
enum PaletteAction {
    Builtin(usize),
    Lua(String),
}

struct Workspace {
    config: Config,
    window: gtk4::ApplicationWindow,
    notebook: gtk4::Notebook,
    tabs: RefCell<Vec<TabPage>>,
    tab_counter: RefCell<usize>,
    search_bar: gtk4::Box,
    search_entry: gtk4::SearchEntry,
    palette: gtk4::Popover,
    palette_list: gtk4::ListBox,
    palette_actions: RefCell<Vec<PaletteAction>>,
    self_ref: RefCell<Option<std::rc::Weak<Workspace>>>,
    lua: RefCell<Option<lua_actions::LuaActions>>,
}

impl Workspace {
    fn make_terminal(&self) -> TerminalWidget {
        let term: TerminalWidget = glib::Object::new();
        term.configure(self.config.clone());
        term.set_layout_manager(Some(gtk4::BinLayout::new()));
        term.set_hexpand(true);
        term.set_vexpand(true);
        term
    }

    fn tab_label_widget(&self, number: usize) -> (gtk4::Box, gtk4::Label) {
        let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let label = gtk4::Label::new(Some(&format!("Shell {number}")));
        let close = gtk4::Button::from_icon_name("window-close-symbolic");
        close.set_tooltip_text(Some("Close tab"));
        close.update_property(&[gtk4::accessible::Property::Label("Close terminal tab")]);
        close.add_css_class("flat");
        b.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Terminal tab {number}"
        ))]);
        b.append(&label);
        b.append(&close);
        let weak = self.self_ref.borrow().clone();
        close.connect_clicked(move |_| {
            if let Some(ws) = weak.as_ref().and_then(|w| w.upgrade()) {
                ws.close_tab_by_number(number);
            }
        });
        (b, label)
    }

    fn close_tab_by_number(&self, number: usize) {
        let idx = self.tabs.borrow().iter().position(|t| t.number == number);
        let Some(idx) = idx else { return };
        if self.tabs.borrow().len() <= 1 {
            self.window.close();
            return;
        }
        self.notebook.remove_page(Some(idx as u32));
        let tab = self.tabs.borrow_mut().remove(idx);
        tab.primary.terminate();
        if let Some(second) = &tab.second {
            second.terminate();
        }
        self.save_workspace();
    }

    fn new_tab(&self, split: Option<gtk4::Orientation>) {
        let number = {
            let mut c = self.tab_counter.borrow_mut();
            *c += 1;
            *c
        };
        let primary = self.make_terminal();
        let (root, second, paned_widget) = match split {
            Some(orientation) => {
                let second = self.make_terminal();
                let paned = gtk4::Paned::new(orientation);
                paned.set_hexpand(true);
                paned.set_vexpand(true);
                paned.set_start_child(Some(&padded(&primary)));
                paned.set_end_child(Some(&padded(&second)));
                paned.set_position(300);
                (
                    paned.clone().upcast::<gtk4::Widget>(),
                    Some(second),
                    Some(paned),
                )
            }
            None => (padded(&primary).upcast::<gtk4::Widget>(), None, None),
        };
        let (label_box, label) = self.tab_label_widget(number);
        let page = self.notebook.append_page(&root, Some(&label_box));
        self.tabs.borrow_mut().push(TabPage {
            number,
            primary: primary.clone(),
            second,
            split,
            paned: paned_widget,
            label,
            label_box,
        });
        if let Some(second) = &self.tabs.borrow().last().unwrap().second {
            second.start();
        }
        primary.start();
        self.notebook.set_current_page(Some(page));
        focus_deferred(&primary);
        self.save_workspace();
    }

    fn current_index(&self) -> usize {
        self.notebook
            .current_page()
            .map(|p| p as usize)
            .unwrap_or(0)
    }

    fn close_current_tab(&self) {
        let idx = self.current_index();
        if let Some(tab) = self.tabs.borrow().get(idx) {
            let n = tab.number;
            self.close_tab_by_number(n);
        }
    }

    fn toggle_split(&self, orientation: gtk4::Orientation) {
        let idx = self.current_index();
        let (number, primary, existing_second, existing_split, existing_paned) = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.get(idx) else { return };
            (
                tab.number,
                tab.primary.clone(),
                tab.second.clone(),
                tab.split,
                tab.paned.clone(),
            )
        };
        // Detach both panes from any existing paned FIRST: GTK refuses
        // to reparent a widget that still has a parent (crash cause).
        if let Some(paned) = &existing_paned {
            paned.set_start_child(None::<&gtk4::Widget>);
            paned.set_end_child(None::<&gtk4::Widget>);
        }
        if let Some(second) = &existing_second {
            second.terminate();
        }
        self.notebook.remove_page(Some(idx as u32));
        // The primary may still be inside its old padded box (page root
        // was the box, not the terminal) — detach before re-wrapping.
        detach_widget(&primary.clone().upcast::<gtk4::Widget>());
        if existing_split == Some(orientation) {
            let (label_box, label) = self.tab_label_widget(number);
            self.notebook.insert_page(
                &padded(&primary).upcast::<gtk4::Widget>(),
                Some(&label_box),
                Some(idx as u32),
            );
            self.notebook.set_current_page(Some(idx as u32));
            if let Some(tab) = self.tabs.borrow_mut().get_mut(idx) {
                tab.second = None;
                tab.split = None;
                tab.paned = None;
                tab.label = label;
                tab.label_box = label_box;
            }
            focus_deferred(&primary);
        } else {
            let second = self.make_terminal();
            let paned = gtk4::Paned::new(orientation);
            paned.set_hexpand(true);
            paned.set_vexpand(true);
            paned.set_start_child(Some(&padded(&primary)));
            paned.set_end_child(Some(&padded(&second)));
            paned.set_position(300);
            let (label_box, label) = self.tab_label_widget(number);
            self.notebook.insert_page(
                &paned.clone().upcast::<gtk4::Widget>(),
                Some(&label_box),
                Some(idx as u32),
            );
            self.notebook.set_current_page(Some(idx as u32));
            if let Some(tab) = self.tabs.borrow_mut().get_mut(idx) {
                tab.second = Some(second.clone());
                tab.split = Some(orientation);
                tab.paned = Some(paned);
                tab.label = label;
                tab.label_box = label_box;
            }
            second.start();
            focus_deferred(&primary);
        }
        self.save_workspace();
    }

    /// Refresh tab labels from each pane's foreground process / OSC title.
    fn refresh_tab_titles(&self) {
        for tab in self.tabs.borrow().iter() {
            let term = match &tab.second {
                Some(second) if second.has_focus() => second,
                _ => &tab.primary,
            };
            let text = term
                .imp()
                .tab_title_text()
                .unwrap_or_else(|| format!("Shell {}", tab.number));
            tab.label.set_text(&text);
            tab.label_box
                .update_property(&[gtk4::accessible::Property::Label(&text)]);
        }
    }

    /// Announce a tab switch (title + position) via the focused terminal.
    fn announce_tab(&self, idx: usize) {
        self.refresh_tab_titles();
        let tabs = self.tabs.borrow();
        let Some(tab) = tabs.get(idx) else { return };
        let text = tab.label.text().to_string();
        let total = tabs.len();
        drop(tabs);
        if let Some(term) = self.focused_terminal() {
            let msg = format!("{text}, tab {} of {total}", idx + 1);
            // Standard AT-SPI path: move focus to the tab's terminal and
            // give it that label, so Orca/Linda speak it as the focused
            // object. The explicit announcement covers readers that
            // honour gtk_accessible_announce.
            term.imp().set_accessible_label(&msg);
            focus_deferred(&term);
            term.imp().announce_text(&msg);
            let title = term.imp().current_title();
            self.window.set_title(title.as_deref().or(Some("Pibble")));
        }
    }

    /// Ctrl+Arrow pane navigation within the current tab's split.
    /// Returns true when focus actually moved (else keys fall through
    /// to the terminal, e.g. Ctrl+Left word movement in the shell).
    fn focus_pane(&self, key: gtk4::gdk::Key) -> bool {
        use gtk4::gdk::Key;
        let idx = self.current_index();
        let (primary, second, split) = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.get(idx) else {
                return false;
            };
            (tab.primary.clone(), tab.second.clone(), tab.split)
        };
        let Some(second) = second else { return false };
        let focused = self.focused_terminal();
        let in_second = focused.as_ref() == Some(&second);
        let horiz = split == Some(gtk4::Orientation::Horizontal);
        let vert = split == Some(gtk4::Orientation::Vertical);
        let target = match (key, horiz, vert, in_second) {
            (Key::Left, true, _, true) => Some(&primary),
            (Key::Right, true, _, false) => Some(&second),
            (Key::Up, _, true, true) => Some(&primary),
            (Key::Down, _, true, false) => Some(&second),
            _ => None,
        };
        match target {
            Some(t) => {
                t.grab_focus();
                true
            }
            None => false,
        }
    }

    fn focused_terminal(&self) -> Option<TerminalWidget> {
        let mut widget =
            gtk4::prelude::GtkWindowExt::focus(self.window.upcast_ref::<gtk4::Window>());
        while let Some(w) = widget {
            if let Ok(term) = w.clone().dynamic_cast::<TerminalWidget>() {
                return Some(term);
            }
            widget = w.parent();
        }
        self.tabs
            .borrow()
            .get(self.current_index())
            .map(|t| t.primary.clone())
    }

    fn show_search(&self, show: bool) {
        self.search_bar.set_visible(show);
        if show {
            self.search_entry.grab_focus();
        } else if let Some(term) = self.focused_terminal() {
            term.grab_focus();
        }
    }

    fn find(&self, backwards: bool) {
        let needle = self.search_entry.text().to_string();
        if let Some(term) = self.focused_terminal() {
            term.imp().find_next(&needle, backwards);
        }
    }

    fn goto_command(&self, backwards: bool) -> bool {
        match self.focused_terminal() {
            Some(term) => term.imp().goto_command(backwards),
            None => false,
        }
    }

    fn copy_focused(&self) {
        if let Some(term) = self.focused_terminal() {
            term.imp().copy_selection();
        }
    }

    fn save_workspace(&self) {
        let Some(path) = Config::workspace_path() else {
            return;
        };
        let mut content = String::new();
        for (i, tab) in self.tabs.borrow().iter().enumerate() {
            let split = match tab.split {
                None => "none",
                Some(gtk4::Orientation::Horizontal) => "horizontal",
                Some(gtk4::Orientation::Vertical) => "vertical",
                _ => "none",
            };
            content.push_str(&format!("tab{i}={split}\n"));
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&path, content) {
            eprintln!("[pibble] failed to save workspace: {e}");
        }
    }

    fn load_workspace_splits() -> Vec<Option<gtk4::Orientation>> {
        let Some(path) = Config::workspace_path() else {
            return vec![None];
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return vec![None];
        };
        let mut tabs: Vec<(usize, Option<gtk4::Orientation>)> = Vec::new();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let Some(idx) = key
                .trim()
                .strip_prefix("tab")
                .and_then(|n| n.parse::<usize>().ok())
            else {
                continue;
            };
            let split = match value.trim() {
                "horizontal" => Some(gtk4::Orientation::Horizontal),
                "vertical" => Some(gtk4::Orientation::Vertical),
                _ => None,
            };
            tabs.push((idx, split));
        }
        if tabs.is_empty() {
            return vec![None];
        }
        tabs.sort_by_key(|(i, _)| *i);
        tabs.into_iter().map(|(_, s)| s).collect()
    }

    fn terminate_all(&self) {
        for tab in self.tabs.borrow().iter() {
            tab.primary.terminate();
            if let Some(second) = &tab.second {
                second.terminate();
            }
        }
    }
}

fn build_window(app: &gtk4::Application, config: &Config) {
    if let Some(win) = app.active_window() {
        win.present();
        return;
    }

    let window = gtk4::ApplicationWindow::new(app);
    window.set_title(Some("Pibble"));

    window.add_css_class("pibble");
    window.set_icon_name(Some(APP_ID));
    let css = gtk4::CssProvider::new();
    css.load_from_string(include_str!("theme.css"));
    gtk4::style_context_add_provider_for_display(
        &gtk4::prelude::WidgetExt::display(&window),
        &css,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let header = gtk4::HeaderBar::new();
    let brand = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    brand.add_css_class("brand");
    let icon_bytes = glib::Bytes::from_static(include_bytes!("../../assets/org.pibble.Pibble.png"));
    if let Ok(icon) = gtk4::gdk::Texture::from_bytes(&icon_bytes) {
        let image = gtk4::Image::from_paintable(Some(&icon));
        image.set_pixel_size(40);
        image.set_accessible_role(gtk4::AccessibleRole::Presentation);
        brand.append(&image);
    }
    brand.append(&gtk4::Label::new(Some("Pibble")));
    header.set_title_widget(Some(&brand));
    window.set_titlebar(Some(&header));

    let new_btn = gtk4::Button::with_label("+ Tab");
    let split_btn = gtk4::Button::with_label("Split");
    let search_btn = gtk4::Button::with_label("Search");
    let palette_btn = gtk4::Button::with_label("Commands");
    header.pack_start(&new_btn);
    header.pack_start(&split_btn);
    header.pack_start(&search_btn);
    header.pack_start(&palette_btn);

    let notebook = gtk4::Notebook::new();
    notebook.set_show_border(false);
    notebook.set_hexpand(true);
    notebook.set_vexpand(true);

    // Search bar (hidden until Ctrl+Shift+F / Search button).
    let search_entry = gtk4::SearchEntry::new();
    search_entry.set_hexpand(true);
    let prev_btn = gtk4::Button::with_label("Previous");
    let next_btn = gtk4::Button::with_label("Next");
    let close_btn = gtk4::Button::with_label("Close");
    let search_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    search_bar.add_css_class("terminal-search");
    search_bar.append(&search_entry);
    search_bar.append(&prev_btn);
    search_bar.append(&next_btn);
    search_bar.append(&close_btn);
    search_bar.set_visible(false);

    let root_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root_box.append(&notebook);
    root_box.append(&search_bar);
    window.set_child(Some(&root_box));
    window.set_default_size(900, 540);

    // Command palette popover.
    let palette = gtk4::Popover::new();
    palette.set_parent(&palette_btn);
    let list = gtk4::ListBox::new();
    for label in [
        "New Tab (Ctrl+Shift+T)",
        "Close Tab (Ctrl+Shift+W)",
        "Split Side by Side (Ctrl+Shift+S)",
        "Split Stacked (Ctrl+Shift+H)",
        "Search (Ctrl+Shift+F)",
        "Previous Command (Alt+Up)",
        "Next Command (Alt+Down)",
        "Copy Selection (Ctrl+Shift+C)",
    ] {
        let row = gtk4::ListBoxRow::new();
        row.set_child(Some(&gtk4::Label::new(Some(label))));
        list.append(&row);
    }
    palette.set_child(Some(&list));

    let state = Rc::new(Workspace {
        config: config.clone(),
        window: window.clone(),
        notebook: notebook.clone(),
        tabs: RefCell::new(Vec::new()),
        tab_counter: RefCell::new(0),
        search_bar: search_bar.clone(),
        search_entry: search_entry.clone(),
        palette: palette.clone(),
        palette_list: list.clone(),
        palette_actions: RefCell::new((0..8).map(PaletteAction::Builtin).collect()),
        lua: RefCell::new(None),
        self_ref: RefCell::new(None),
    });
    *state.self_ref.borrow_mut() = Some(Rc::downgrade(&state));
    state.load_lua();
    {
        let st = Rc::clone(&state);
        notebook.connect_switch_page(move |_, _, idx| {
            st.announce_tab(idx as usize);
        });
    }
    {
        let weak = Rc::downgrade(&state);
        glib::timeout_add_local(std::time::Duration::from_secs(1), move || {
            match weak.upgrade() {
                Some(st) => {
                    st.refresh_tab_titles();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
    }

    // Header button wiring.
    {
        let st = Rc::clone(&state);
        new_btn.connect_clicked(move |_| st.new_tab(None));
    }
    {
        let st = Rc::clone(&state);
        split_btn.connect_clicked(move |_| st.toggle_split(gtk4::Orientation::Horizontal));
    }
    {
        let st = Rc::clone(&state);
        search_btn.connect_clicked(move |_| {
            let next = !st.search_bar.is_visible();
            st.show_search(next);
        });
    }
    {
        let st = Rc::clone(&state);
        palette_btn.connect_clicked(move |_| {
            let _ = &st;
            // popdown/popup toggle handled below via palette ref clone
        });
    }
    {
        let pal = palette.clone();
        palette_btn.connect_clicked(move |_| {
            if pal.is_visible() {
                pal.popdown();
            } else {
                pal.popup();
            }
        });
    }
    {
        let st = Rc::clone(&state);
        list.connect_row_activated(move |_, row| {
            st.palette.popdown();
            let action = st
                .palette_actions
                .borrow()
                .get(row.index().max(0) as usize)
                .cloned();
            match action {
                Some(PaletteAction::Builtin(0)) => st.new_tab(None),
                Some(PaletteAction::Builtin(1)) => st.close_current_tab(),
                Some(PaletteAction::Builtin(2)) => st.toggle_split(gtk4::Orientation::Horizontal),
                Some(PaletteAction::Builtin(3)) => st.toggle_split(gtk4::Orientation::Vertical),
                Some(PaletteAction::Builtin(4)) => st.show_search(true),
                Some(PaletteAction::Builtin(5)) => {
                    st.goto_command(true);
                }
                Some(PaletteAction::Builtin(6)) => {
                    st.goto_command(false);
                }
                Some(PaletteAction::Builtin(7)) => st.copy_focused(),
                Some(PaletteAction::Lua(name)) => {
                    if let Some(lua) = st.lua.borrow().as_ref() {
                        if let Err(e) = lua.call(&name) {
                            eprintln!("[pibble] {e}");
                        }
                    }
                }
                _ => {}
            }
        });
    }
    {
        let st = Rc::clone(&state);
        search_entry.connect_activate(move |_| st.find(false));
    }
    {
        let st = Rc::clone(&state);
        search_entry.connect_search_changed(move |entry| {
            let needle = entry.text().to_string();
            if !needle.is_empty() {
                if let Some(term) = st.focused_terminal() {
                    term.imp().find_next(&needle, false);
                }
            }
        });
    }
    {
        let st = Rc::clone(&state);
        prev_btn.connect_clicked(move |_| st.find(true));
    }
    {
        let st = Rc::clone(&state);
        next_btn.connect_clicked(move |_| st.find(false));
    }
    {
        let st = Rc::clone(&state);
        close_btn.connect_clicked(move |_| st.show_search(false));
    }
    {
        // Escape in the search entry closes the bar.
        let st = Rc::clone(&state);
        let esc = gtk4::EventControllerKey::new();
        esc.connect_key_pressed(move |_, key, _, _| {
            if key == gtk4::gdk::Key::Escape {
                st.show_search(false);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        search_entry.add_controller(esc);
    }

    // Window-level shortcuts (capture phase, before the terminal widget).
    {
        let st = Rc::clone(&state);
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, mods| {
            use gtk4::gdk::Key;
            use gtk4::gdk::ModifierType;
            let ctrl = mods.contains(ModifierType::CONTROL_MASK);
            let shift = mods.contains(ModifierType::SHIFT_MASK);
            let alt = mods.contains(ModifierType::ALT_MASK);
            let handled = match (ctrl, shift, alt, key) {
                (true, true, _, Key::t) | (true, true, _, Key::T) => {
                    st.new_tab(None);
                    true
                }
                (true, true, _, Key::w) | (true, true, _, Key::W) => {
                    st.close_current_tab();
                    true
                }
                (true, true, _, Key::s) | (true, true, _, Key::S) => {
                    st.toggle_split(gtk4::Orientation::Horizontal);
                    true
                }
                (true, true, _, Key::h) | (true, true, _, Key::H) => {
                    st.toggle_split(gtk4::Orientation::Vertical);
                    true
                }
                (true, true, _, Key::f) | (true, true, _, Key::F) => {
                    st.show_search(true);
                    true
                }
                (true, true, _, Key::p) | (true, true, _, Key::P) => {
                    if st.palette.is_visible() {
                        st.palette.popdown();
                    } else {
                        st.palette.popup();
                    }
                    true
                }
                (true, _, _, Key::Tab) => {
                    let next = (st.current_index() + 1) % st.tabs.borrow().len().max(1);
                    st.notebook.set_current_page(Some(next as u32));
                    true
                }
                (true, false, false, Key::Left) => st.focus_pane(Key::Left),
                (true, false, false, Key::Right) => st.focus_pane(Key::Right),
                (true, false, false, Key::Up) => st.focus_pane(Key::Up),
                (true, false, false, Key::Down) => st.focus_pane(Key::Down),
                (_, _, true, Key::Up) => st.goto_command(true),
                (_, _, true, Key::Down) => st.goto_command(false),
                _ => false,
            };
            if handled {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);
    }

    // Clean shutdown: terminate every shell child on window close.
    {
        let st = Rc::clone(&state);
        window.connect_close_request(move |_| {
            if terminal_widget::debug_enabled() {
                eprintln!("[pibble] close-request received");
            }
            st.terminate_all();
            glib::Propagation::Proceed
        });
    }

    window.present();

    // Restore workspace layout (tabs/splits), at least one tab.
    for split in Workspace::load_workspace_splits() {
        state.new_tab(split);
    }
    if state.tabs.borrow().is_empty() {
        state.new_tab(None);
    }
}

impl Workspace {
    fn load_lua(self: &Rc<Self>) {
        let Some(path) = self.config.lua_actions.clone() else {
            return;
        };
        match lua_actions::LuaActions::load(&path, self) {
            Ok(lua) => {
                for name in lua.names().to_vec() {
                    let row = gtk4::ListBoxRow::new();
                    row.set_child(Some(&gtk4::Label::new(Some(&format!("Lua: {name}")))));
                    self.palette_list.append(&row);
                    self.palette_actions
                        .borrow_mut()
                        .push(PaletteAction::Lua(name));
                }
                *self.lua.borrow_mut() = Some(lua);
            }
            Err(e) => eprintln!("[pibble] failed to load lua actions: {e}"),
        }
    }
}
