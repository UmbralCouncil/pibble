//! GTK application: main window with tabbed/split terminal workspace.
//!
//! Workspace layout (Phase 4 v1): a `GtkNotebook` of tabs; each tab is a
//! single terminal or one `GtkPaned` split (side-by-side or stacked,
//! one level). Layout (tab count + split orientations) persists to
//! `workspace.toml`; named tmux workspaces also save pane session names.

pub mod command_blocks;
pub mod keys;
pub mod lua_actions;
pub mod terminal_widget;

use crate::config::Config;
use gtk4::glib;
use gtk4::glib::subclass::prelude::*;
use gtk4::prelude::*;
use std::cell::Cell;
use std::cell::RefCell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use terminal_widget::TerminalWidget;

const APP_ID: &str = "org.pibble.Pibble";

pub fn run() -> ExitCode {
    configure_renderer_environment();
    let config = Config::load();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!("Usage: pibble [--new-window] [--session NAME] [--] [COMMAND [ARGS...]]");
        println!("  --new-window     start an independent window/process");
        println!("  --session NAME   attach panes to named tmux sessions (persistent)");
        println!("  --version        print version and exit");
        return ExitCode::SUCCESS;
    }
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("pibble {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let new_window = args.first().map(String::as_str) == Some("--new-window");
    if new_window {
        args.remove(0);
    }
    let session_name = (args.first().map(String::as_str) == Some("--session"))
        .then(|| args.get(1).cloned())
        .flatten();
    let command = match launch_command(args) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    // Command/session invocations own a separate process and window.
    // A bare launch stays single-instance so two windows never race to
    // save the same unnamed workspace file.
    let flags = if new_window || session_name.is_some() || !command.is_empty() {
        gtk4::gio::ApplicationFlags::NON_UNIQUE
    } else {
        gtk4::gio::ApplicationFlags::empty()
    };
    let app = gtk4::Application::new(Some(APP_ID), flags);
    let exit_config = config.clone();
    app.connect_activate(move |app| {
        build_window(app, &exit_config, &command, session_name.as_deref());
    });
    app.run_with_args::<&str>(&[]).into()
}

/// Apply renderer selection before GTK initializes its display and GSK
/// renderer.  The software backend deliberately remains the ordinary GTK
/// snapshot painter: terminal state is rendered through Pango/GSK nodes, and
/// GSK's Cairo renderer performs the final rasterization.  Respect an
/// explicitly supplied `GSK_RENDERER` so diagnostics can choose another
/// backend without Pibble silently overriding it.
fn configure_renderer_environment() {
    if std::env::var_os("PIBBLE_RENDERER").is_some_and(|v| v == "software")
        && std::env::var_os("GSK_RENDERER").is_none()
    {
        // SAFETY: this runs at process startup, before GTK/GSK initialization
        // and before any threads are created by the application.
        unsafe { std::env::set_var("GSK_RENDERER", "cairo") };
    }
}

fn launch_command(mut args: Vec<String>) -> Result<Vec<String>, String> {
    if args.first().is_some_and(|arg| arg == "--session") {
        if args.len() != 2 || !valid_session_name(&args[1]) {
            return Err("usage: pibble --session NAME (letters, digits, _ and - only)".into());
        }
        return Ok(vec![
            "tmux".into(),
            "new-session".into(),
            "-A".into(),
            "-s".into(),
            args.remove(1),
        ]);
    }
    if args.first().is_some_and(|arg| arg == "--") {
        args.remove(0);
    } else if args.first().is_some_and(|arg| arg.starts_with('-')) {
        return Err(format!(
                "unknown option: {}\nusage: pibble [--new-window] [--session NAME] [--] [COMMAND [ARGS...]]",
            args[0]
        ));
    }
    Ok(args)
}

fn valid_session_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_shell_command(name: &str) -> bool {
    matches!(
        name.rsplit('/').next().unwrap_or(name),
        "bash" | "zsh" | "fish" | "sh" | "dash" | "-bash" | "-zsh" | "-fish"
    )
}

fn tmux_command(name: &str) -> Vec<String> {
    vec![
        "tmux".into(),
        "new-session".into(),
        "-A".into(),
        "-s".into(),
        name.into(),
    ]
}

/// `tmux display-message` for a session's foreground command, bounded so a
/// wedged tmux server can never stall the UI thread on a close check.
fn tmux_display_message(name: &str) -> Option<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = std::process::Command::new("tmux")
        .args([
            "display-message",
            "-p",
            "-t",
            name,
            "#{pane_current_command}",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    loop {
        match child.try_wait().ok()? {
            Some(status) => {
                let mut stdout = Vec::new();
                let _ = child.stdout.take()?.read_to_end(&mut stdout);
                return Some(std::process::Output {
                    status,
                    stdout,
                    stderr: Vec::new(),
                });
            }
            None => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
}

fn new_pane_name(base: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{}-{}-{now:x}-{n}",
        &base[..base.len().min(20)],
        std::process::id()
    )
}

#[cfg(test)]
mod launch_tests {
    use super::launch_command;

    #[test]
    fn accepts_command_and_named_persistent_session() {
        assert_eq!(launch_command(vec!["zsh".into()]).unwrap(), ["zsh"]);
        assert_eq!(
            launch_command(vec!["--session".into(), "work".into()]).unwrap(),
            ["tmux", "new-session", "-A", "-s", "work"]
        );
        assert!(launch_command(vec!["--session".into()]).is_err());
    }

    #[test]
    fn rejects_unknown_options_but_allows_dashdash_command() {
        assert!(launch_command(vec!["--bogus".into()]).is_err());
        assert!(launch_command(vec!["-x".into()]).is_err());
        assert_eq!(
            launch_command(vec!["--".into(), "-weird".into()]).unwrap(),
            ["-weird"]
        );
    }
}

/// One terminal pane: terminal widget plus its scrollbar/adjustment.
#[derive(Clone)]
#[allow(dead_code)] // kept alive for widget lifetime; GTK reads them
struct Leaf {
    term: TerminalWidget,
    session_name: Option<String>,
    scrollbar: gtk4::Scrollbar,
    adjustment: gtk4::Adjustment,
}

impl Leaf {
    fn clone_leaf(&self) -> Self {
        self.clone()
    }
}

struct TabPage {
    number: usize,
    /// Root widget of the pane tree (padded leaf box or nested paneds).
    root: gtk4::Widget,
    leaves: Vec<Leaf>,
    label: gtk4::Label,
    label_box: gtk4::Box,
}

/// Max nesting depth of paneds above a leaf (root split = depth 1).
const MAX_PANE_DEPTH: usize = 2;
/// Max panes per tab.
const MAX_PANES_PER_TAB: usize = 3;

fn set_paned_child(paned: &gtk4::Paned, is_start: bool, child: Option<&gtk4::Widget>) {
    if is_start {
        paned.set_start_child(child);
    } else {
        paned.set_end_child(child);
    }
}

/// The child of `paned` that is not `child` (by widget identity).
fn other_child(paned: &gtk4::Paned, child: &gtk4::Widget) -> Option<gtk4::Widget> {
    if paned.start_child().as_ref() == Some(child) {
        paned.end_child()
    } else {
        paned.start_child()
    }
}

/// True when the sibling of `child` in `paned` is a leaf padded box
/// (i.e. the paned is a simple two-leaf split, safe to collapse).
fn sibling_is_leaf(paned: &gtk4::Paned, child: &gtk4::Widget) -> bool {
    match other_child(paned, child) {
        Some(sib) => sib.downcast::<gtk4::Box>().is_ok(),
        None => false,
    }
}

/// Number of ancestor paneds above a leaf's padded box (root leaf = 0,
/// leaf in a root split = 1, nested split leaf = 2).
fn leaf_depth(box_widget: &gtk4::Widget) -> usize {
    let mut depth = 0;
    let mut cur = box_widget.parent();
    while let Some(w) = cur {
        if w.clone().downcast::<gtk4::Paned>().is_ok() {
            depth += 1;
        }
        cur = w.parent();
    }
    depth
}

/// All terminal widgets in a subtree rooted at `w`.
fn collect_terminals(w: &gtk4::Widget) -> Vec<TerminalWidget> {
    let mut out = Vec::new();
    if let Ok(term) = w.clone().dynamic_cast::<TerminalWidget>() {
        out.push(term);
        return out;
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        out.extend(collect_terminals(&c));
        child = c.next_sibling();
    }
    out
}

/// First (or last, when `last`) terminal in a subtree.
fn edge_terminal(w: &gtk4::Widget, last: bool) -> Option<TerminalWidget> {
    if let Ok(term) = w.clone().dynamic_cast::<TerminalWidget>() {
        return Some(term);
    }
    if let Ok(paned) = w.clone().downcast::<gtk4::Paned>() {
        let child = if last {
            paned.end_child()
        } else {
            paned.start_child()
        };
        return child.and_then(|c| edge_terminal(&c, last));
    }
    // Padded leaf box: first child is the terminal.
    w.first_child().and_then(|c| edge_terminal(&c, last))
}

/// Serialize a pane subtree: `L` leaf, `H(a,b)` side-by-side,
/// `V(a,b)` stacked. Padded leaf boxes descend to their terminal.
fn serialize_pane(w: &gtk4::Widget) -> String {
    if w.clone().dynamic_cast::<TerminalWidget>().is_ok() {
        return "L".to_string();
    }
    if let Ok(paned) = w.clone().downcast::<gtk4::Paned>() {
        if terminal_widget::debug_enabled() {
            eprintln!(
                "[pibble] serialize paned orientation={:?}",
                paned.orientation()
            );
        }
        let tag = if paned.orientation() == gtk4::Orientation::Horizontal {
            'H'
        } else {
            'V'
        };
        let a = paned
            .start_child()
            .map(|c| serialize_pane(&c))
            .unwrap_or_else(|| "L".into());
        let b = paned
            .end_child()
            .map(|c| serialize_pane(&c))
            .unwrap_or_else(|| "L".into());
        return format!("{tag}({a},{b})");
    }
    match w.first_child() {
        Some(child) => serialize_pane(&child),
        None => "L".to_string(),
    }
}

/// Detach a pane child through GtkPaned so its child pointers stay in sync.
fn detach_widget(w: &gtk4::Widget) {
    if let Some(parent) = w.parent() {
        if let Ok(paned) = parent.downcast::<gtk4::Paned>() {
            let is_start = paned.start_child().as_ref() == Some(w);
            set_paned_child(&paned, is_start, None);
        }
    }
}

/// Wrap a terminal in a padded card box (visual breathing room; the
/// widget's CSS class clips it to rounded corners).
fn padded(term: &TerminalWidget, scrollbar: &gtk4::Scrollbar) -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    b.set_margin_start(6);
    b.set_margin_end(6);
    b.set_margin_top(6);
    b.set_margin_bottom(6);
    b.append(term);
    b.append(scrollbar);
    // NOTE: no gesture controller on the card box: a parent-box
    // GestureClick was observed claiming pointer sequences ahead of
    // the terminal's own click/motion controllers (dead clicks in
    // Xvfb smokes). Margin clicks are rare (6px); the terminal's own
    // gesture handles the area that matters.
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
    initial_command: RefCell<Option<Vec<String>>>,
    session_name: Option<String>,
    restoring: Cell<bool>,
    close_confirmed: Cell<bool>,
    confirm_pending: Cell<bool>,
    detached: RefCell<Vec<String>>,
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
    fn task_for_leaf(leaf: &Leaf) -> Option<String> {
        if let Some(name) = &leaf.session_name {
            let output = tmux_display_message(name)?;
            if !output.status.success() {
                return None;
            }
            let command = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if command.is_empty() || is_shell_command(&command) {
                None
            } else {
                Some(command)
            }
        } else {
            leaf.term.active_task_name()
        }
    }

    fn confirm_tasks(&self, tasks: Vec<String>, action: impl FnOnce() + 'static) {
        if tasks.is_empty() {
            action();
            return;
        }
        // One confirmation at a time: repeated close requests while a
        // dialog is up must not stack further dialogs (or actions).
        if self.confirm_pending.get() {
            return;
        }
        self.confirm_pending.set(true);
        let names = tasks.into_iter().take(3).collect::<Vec<_>>().join(", ");
        let dialog = gtk4::AlertDialog::builder()
            .message("Close running terminal task?")
            .detail(format!("The following task may stop: {names}"))
            .buttons(["Cancel", "Close"])
            .cancel_button(0)
            .default_button(0)
            .modal(true)
            .build();
        let window = self.window.clone();
        let pending = self.self_ref.borrow().clone();
        glib::spawn_future_local(async move {
            let response = dialog.choose_future(Some(&window)).await;
            if let Some(ws) = pending.as_ref().and_then(std::rc::Weak::upgrade) {
                ws.confirm_pending.set(false);
            }
            if response == Ok(1) {
                action();
            }
        });
    }

    fn announce_focused(&self, message: &str) {
        if let Some(term) = self.focused_terminal() {
            term.imp().set_focus_announce(message.to_string());
        }
    }

    fn tasks_in_tab(&self, idx: usize) -> Vec<String> {
        self.tabs
            .borrow()
            .get(idx)
            .map(|tab| tab.leaves.iter().filter_map(Self::task_for_leaf).collect())
            .unwrap_or_default()
    }

    fn start_new_leaf(&self, leaf: &mut Leaf) {
        if let Some(base) = &self.session_name {
            let name = new_pane_name(base);
            leaf.term.start_with_command(Some(&tmux_command(&name)));
            leaf.session_name = Some(name);
        } else {
            leaf.term.start();
        }
    }

    fn make_terminal(&self) -> TerminalWidget {
        let term: TerminalWidget = glib::Object::new();
        term.configure(self.config.clone());
        term.set_layout_manager(Some(gtk4::BinLayout::new()));
        term.set_hexpand(true);
        term.set_vexpand(true);
        term
    }

    /// Create a terminal + scrollbar leaf and its padded card box.
    fn make_leaf(&self) -> (Leaf, gtk4::Box) {
        let term = self.make_terminal();
        let adjustment = gtk4::Adjustment::new(0.0, 0.0, 100.0, 1.0, 10.0, 24.0);
        let scrollbar = gtk4::Scrollbar::new(gtk4::Orientation::Vertical, Some(&adjustment));
        scrollbar.set_hexpand(false);
        term.imp().attach_scrollbar(adjustment.clone());
        {
            let weak = term.downgrade();
            adjustment.connect_value_changed(move |adj| {
                if let Some(t) = weak.upgrade() {
                    t.imp().set_scroll_from_top(adj.value() as usize);
                }
            });
        }
        let b = padded(&term, &scrollbar);
        (
            Leaf {
                term,
                session_name: None,
                scrollbar,
                adjustment,
            },
            b,
        )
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
        let tasks = self.tasks_in_tab(idx);
        let weak = self.self_ref.borrow().clone();
        self.confirm_tasks(tasks, move || {
            if let Some(ws) = weak.as_ref().and_then(std::rc::Weak::upgrade) {
                ws.close_tab_by_number_force(number, true);
            }
        });
    }

    fn close_tab_by_number_force(&self, number: usize, kill_session: bool) {
        let idx = self.tabs.borrow().iter().position(|t| t.number == number);
        let Some(idx) = idx else { return };
        if self.tabs.borrow().len() <= 1 {
            self.close_confirmed.set(true);
            self.window.close();
            return;
        }
        self.notebook.remove_page(Some(idx as u32));
        let tab = self.tabs.borrow_mut().remove(idx);
        for leaf in &tab.leaves {
            self.close_leaf(leaf, kill_session);
        }
        self.sync_pane_labels();
        self.save_workspace();
    }

    fn close_leaf(&self, leaf: &Leaf, kill_session: bool) {
        leaf.term.terminate();
        if kill_session {
            if let Some(name) = &leaf.session_name {
                let _ = std::process::Command::new("tmux")
                    .args(["kill-session", "-t", name])
                    .status();
            }
        }
    }

    fn detach_pane(&self) {
        let idx = self.current_index();
        let Some(focused) = self.focused_terminal() else {
            return;
        };
        let (name, number, single_leaf) = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.get(idx) else {
                return;
            };
            let Some(name) = tab
                .leaves
                .iter()
                .find(|leaf| leaf.term == focused)
                .and_then(|leaf| leaf.session_name.clone())
            else {
                drop(tabs);
                self.announce_focused(
                    "Detach is only available in a named session. Relaunch with pibble --session NAME.",
                );
                return;
            };
            (name, tab.number, tab.leaves.len() == 1)
        };
        self.detached.borrow_mut().push(name);
        if single_leaf {
            if self.tabs.borrow().len() == 1 {
                self.new_tab(None);
            }
            self.close_tab_by_number_force(number, false);
        } else {
            self.close_pane_force(false);
        }
        self.save_workspace();
    }

    fn reattach_pane(&self) {
        let Some(name) = self.detached.borrow_mut().pop() else {
            self.announce_focused("No detached panes to reattach.");
            return;
        };
        self.new_tab_expr_with_sessions("L", &[name]);
    }

    fn new_tab(&self, split: Option<gtk4::Orientation>) {
        let expr = match split {
            None => "L",
            Some(gtk4::Orientation::Horizontal) => "H(L,L)",
            Some(gtk4::Orientation::Vertical) => "V(L,L)",
            _ => "L",
        };
        self.new_tab_expr(expr);
    }

    fn new_tab_expr(&self, expr: &str) {
        self.new_tab_expr_with_sessions(expr, &[]);
    }

    fn new_tab_expr_with_sessions(&self, expr: &str, restored: &[String]) {
        let number = {
            let mut c = self.tab_counter.borrow_mut();
            *c += 1;
            *c
        };
        let (root, mut leaves) = self.build_pane_expr(expr);
        let (label_box, label) = self.tab_label_widget(number);
        let page = self.notebook.append_page(&root, Some(&label_box));
        for (index, leaf) in leaves.iter_mut().enumerate() {
            if let Some(base) = &self.session_name {
                let name = restored
                    .get(index)
                    .filter(|n| valid_session_name(n))
                    .cloned()
                    .unwrap_or_else(|| {
                        if index == 0 && self.initial_command.borrow().is_some() {
                            base.clone()
                        } else {
                            new_pane_name(base)
                        }
                    });
                self.initial_command.borrow_mut().take();
                leaf.term.start_with_command(Some(&tmux_command(&name)));
                leaf.session_name = Some(name);
            } else if index == 0 && !self.restoring.get() {
                let command = self.initial_command.borrow_mut().take();
                leaf.term.start_with_command(command.as_deref());
            } else {
                leaf.term.start();
            }
        }
        self.tabs.borrow_mut().push(TabPage {
            number,
            root,
            leaves,
            label,
            label_box,
        });
        self.sync_pane_labels();
        self.notebook.set_current_page(Some(page));
        if let Some(first) = self.tabs.borrow().last().and_then(|t| t.leaves.first()) {
            focus_deferred(&first.term);
        }
        if !self.restoring.get() {
            self.save_workspace();
        }
    }

    /// Build a pane tree from a serialized expression:
    /// `L` leaf, `H(a,b)` side-by-side paned, `V(a,b)` stacked paned.
    fn build_pane_expr(&self, expr: &str) -> (gtk4::Widget, Vec<Leaf>) {
        fn parse(ws: &Workspace, chars: &[char], pos: &mut usize) -> (gtk4::Widget, Vec<Leaf>) {
            match chars.get(*pos) {
                Some('H') | Some('V') => {
                    let orient = if chars[*pos] == 'H' {
                        gtk4::Orientation::Horizontal
                    } else {
                        gtk4::Orientation::Vertical
                    };
                    *pos += 1;
                    if chars.get(*pos) == Some(&'(') {
                        *pos += 1;
                    }
                    let (w1, mut l1) = parse(ws, chars, pos);
                    if chars.get(*pos) == Some(&',') {
                        *pos += 1;
                    }
                    let (w2, mut l2) = parse(ws, chars, pos);
                    if chars.get(*pos) == Some(&')') {
                        *pos += 1;
                    }
                    let paned = gtk4::Paned::new(orient);
                    paned.set_hexpand(true);
                    paned.set_vexpand(true);
                    paned.set_start_child(Some(&w1));
                    paned.set_end_child(Some(&w2));
                    paned.set_position(300);
                    l1.append(&mut l2);
                    (paned.upcast::<gtk4::Widget>(), l1)
                }
                _ => {
                    *pos += 1; // consume 'L' (or a malformed char)
                    let (leaf, b) = ws.make_leaf();
                    (b.upcast::<gtk4::Widget>(), vec![leaf])
                }
            }
        }
        let chars: Vec<char> = expr.chars().collect();
        let mut pos = 0usize;
        parse(self, &chars, &mut pos)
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

    /// Split the focused pane (or collapse it back if it is already in a
    /// paned of the requested orientation whose sibling is a leaf).
    /// Nesting depth is capped at MAX_PANE_DEPTH, panes/tab at
    /// MAX_PANES_PER_TAB (refusals are silent no-ops).
    fn toggle_split(&self, orientation: gtk4::Orientation) {
        let idx = self.current_index();
        let Some(focused) = self.focused_terminal() else {
            return;
        };
        let Some(box_widget) = focused.parent() else {
            return;
        };
        let parent = box_widget.parent();
        let paned = parent
            .clone()
            .and_then(|w| w.downcast::<gtk4::Paned>().ok());
        match paned {
            Some(paned)
                if paned.orientation() == orientation && sibling_is_leaf(&paned, &box_widget) =>
            {
                let tasks = other_child(&paned, &box_widget)
                    .map(|sibling| {
                        collect_terminals(&sibling)
                            .iter()
                            .filter_map(|term| {
                                self.tabs
                                    .borrow()
                                    .get(idx)?
                                    .leaves
                                    .iter()
                                    .find(|l| l.term == *term)
                                    .and_then(Self::task_for_leaf)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let weak = self.self_ref.borrow().clone();
                let paned = paned.clone();
                let box_widget = box_widget.clone();
                self.confirm_tasks(tasks, move || {
                    if let Some(ws) = weak.as_ref().and_then(std::rc::Weak::upgrade) {
                        ws.collapse_paned(idx, &paned, &box_widget);
                    }
                });
            }
            Some(paned) => {
                // Nest a new split inside the focused leaf.
                if leaf_depth(&box_widget) >= MAX_PANE_DEPTH
                    || self.tabs.borrow()[idx].leaves.len() >= MAX_PANES_PER_TAB
                {
                    return;
                }
                let (mut new_leaf, new_box) = self.make_leaf();
                self.start_new_leaf(&mut new_leaf);
                let new_paned = gtk4::Paned::new(orientation);
                new_paned.set_hexpand(true);
                new_paned.set_vexpand(true);
                let is_start = paned.start_child().as_ref() == Some(&box_widget);
                set_paned_child(&paned, is_start, None);
                new_paned.set_start_child(Some(&box_widget));
                new_paned.set_end_child(Some(&new_box.upcast::<gtk4::Widget>()));
                new_paned.set_position(300);
                set_paned_child(
                    &paned,
                    is_start,
                    Some(&new_paned.clone().upcast::<gtk4::Widget>()),
                );
                if let Some(tab) = self.tabs.borrow_mut().get_mut(idx) {
                    // Root is unchanged: the new paned is nested inside
                    // the existing parent paned, which may itself be root.
                    tab.leaves.push(new_leaf.clone_leaf());
                }
                focus_deferred(&focused);
            }
            None => {
                // Root leaf: wrap the whole page in a paned.
                if self.tabs.borrow()[idx].leaves.len() >= MAX_PANES_PER_TAB {
                    return;
                }
                let tab_number = self.tabs.borrow()[idx].number;
                self.notebook.remove_page(Some(idx as u32));
                detach_widget(&box_widget);
                let (mut new_leaf, new_box) = self.make_leaf();
                self.start_new_leaf(&mut new_leaf);
                let paned = gtk4::Paned::new(orientation);
                paned.set_hexpand(true);
                paned.set_vexpand(true);
                paned.set_start_child(Some(&box_widget));
                paned.set_end_child(Some(&new_box.upcast::<gtk4::Widget>()));
                paned.set_position(300);
                let (label_box, label) = self.tab_label_widget(tab_number);
                self.notebook.insert_page(
                    &paned.clone().upcast::<gtk4::Widget>(),
                    Some(&label_box),
                    Some(idx as u32),
                );
                self.notebook.set_current_page(Some(idx as u32));
                if let Some(tab) = self.tabs.borrow_mut().get_mut(idx) {
                    tab.root = paned.upcast::<gtk4::Widget>();
                    tab.label = label;
                    tab.label_box = label_box;
                    tab.leaves.push(new_leaf.clone_leaf());
                }
                focus_deferred(&focused);
            }
        }
        self.sync_pane_labels();
        self.save_workspace();
    }

    /// Collapse `paned` keeping `keep_box`; terminate the sibling subtree.
    fn collapse_paned(&self, idx: usize, paned: &gtk4::Paned, keep_box: &gtk4::Widget) {
        let sibling = other_child(paned, keep_box);
        let grandparent = paned.parent();
        let mut doomed: Vec<TerminalWidget> = Vec::new();
        if let Some(sib) = &sibling {
            doomed = collect_terminals(sib);
        }
        detach_widget(keep_box);
        match grandparent
            .clone()
            .and_then(|w| w.downcast::<gtk4::Paned>().ok())
        {
            Some(gp) => {
                let is_start =
                    gp.start_child().as_ref() == Some(&paned.clone().upcast::<gtk4::Widget>());
                set_paned_child(&gp, is_start, Some(keep_box));
            }
            None => {
                // Paned was the page root: swap the page to keep_box.
                let (label_box, label) = {
                    let tabs = self.tabs.borrow();
                    (tabs[idx].label_box.clone(), tabs[idx].label.clone())
                };
                self.notebook.remove_page(Some(idx as u32));
                detach_widget(keep_box);
                self.notebook
                    .insert_page(keep_box, Some(&label_box), Some(idx as u32));
                self.notebook.set_current_page(Some(idx as u32));
                if let Some(tab) = self.tabs.borrow_mut().get_mut(idx) {
                    tab.root = keep_box.clone();
                    tab.label = label;
                    tab.label_box = label_box;
                }
            }
        }
        for t in &doomed {
            if let Some(leaf) = self
                .tabs
                .borrow()
                .get(idx)
                .and_then(|tab| tab.leaves.iter().find(|leaf| leaf.term == *t).cloned())
            {
                self.close_leaf(&leaf, true);
            }
        }
        if let Some(tab) = self.tabs.borrow_mut().get_mut(idx) {
            tab.leaves.retain(|l| !doomed.iter().any(|t| t == &l.term));
            let _ = keep_box;
        }
        if let Some(first) = collect_terminals(keep_box).into_iter().next() {
            focus_deferred(&first);
        }
        self.sync_pane_labels();
        self.save_workspace();
    }

    /// Close the focused pane (promoting its sibling subtree), or the
    /// whole tab if it is the only pane.
    fn close_pane(&self) {
        let Some(focused) = self.focused_terminal() else {
            return;
        };
        let idx = self.current_index();
        let tasks = self
            .tabs
            .borrow()
            .get(idx)
            .into_iter()
            .flat_map(|tab| tab.leaves.iter())
            .find(|leaf| leaf.term == focused)
            .and_then(Self::task_for_leaf)
            .into_iter()
            .collect();
        let weak = self.self_ref.borrow().clone();
        self.confirm_tasks(tasks, move || {
            if let Some(ws) = weak.as_ref().and_then(std::rc::Weak::upgrade) {
                ws.close_pane_force(true);
            }
        });
    }

    fn close_pane_force(&self, kill_session: bool) {
        let idx = self.current_index();
        let Some(focused) = self.focused_terminal() else {
            return;
        };
        let Some(box_widget) = focused.parent() else {
            return;
        };
        let paned = box_widget
            .parent()
            .and_then(|w| w.downcast::<gtk4::Paned>().ok());
        let Some(paned) = paned else {
            if let Some(number) = self.tabs.borrow().get(idx).map(|t| t.number) {
                self.close_tab_by_number_force(number, kill_session);
            }
            return;
        };
        let Some(sibling) = other_child(&paned, &box_widget) else {
            if let Some(number) = self.tabs.borrow().get(idx).map(|t| t.number) {
                self.close_tab_by_number_force(number, kill_session);
            }
            return;
        };
        if let Some(leaf) = self
            .tabs
            .borrow()
            .get(idx)
            .and_then(|tab| tab.leaves.iter().find(|leaf| leaf.term == focused).cloned())
        {
            self.close_leaf(&leaf, kill_session);
        }
        if let Some(tab) = self.tabs.borrow_mut().get_mut(idx) {
            tab.leaves.retain(|l| l.term != focused);
        }
        set_paned_child(
            &paned,
            paned.start_child().as_ref() == Some(&box_widget),
            None,
        );
        // Detach the sibling before reparenting it into the grandparent
        // (GTK asserts when adopting a still-parented widget).
        detach_widget(&sibling);
        let grandparent = paned.parent();
        match grandparent.and_then(|w| w.downcast::<gtk4::Paned>().ok()) {
            Some(gp) => {
                let is_start =
                    gp.start_child().as_ref() == Some(&paned.clone().upcast::<gtk4::Widget>());
                set_paned_child(&gp, is_start, Some(&sibling));
            }
            None => {
                let (label_box, _label) = {
                    let tabs = self.tabs.borrow();
                    (tabs[idx].label_box.clone(), tabs[idx].label.clone())
                };
                self.notebook.remove_page(Some(idx as u32));
                detach_widget(&sibling);
                self.notebook
                    .insert_page(&sibling, Some(&label_box), Some(idx as u32));
                self.notebook.set_current_page(Some(idx as u32));
                if let Some(tab) = self.tabs.borrow_mut().get_mut(idx) {
                    tab.root = sibling.clone();
                }
            }
        }
        if let Some(first) = collect_terminals(&sibling).into_iter().next() {
            focus_deferred(&first);
        }
        self.sync_pane_labels();
        self.save_workspace();
    }

    /// Give every terminal a stable, distinct AT-SPI name that matches its
    /// current tab and pane position. GTK emits focus events for the widget.
    fn sync_pane_labels(&self) {
        let tabs = self.tabs.borrow();
        for (tab_index, tab) in tabs.iter().enumerate() {
            for (pane_index, leaf) in tab.leaves.iter().enumerate() {
                leaf.term.imp().set_accessible_label(&format!(
                    "Terminal pane {} of {}, tab {} of {}",
                    pane_index + 1,
                    tab.leaves.len(),
                    tab_index + 1,
                    tabs.len(),
                ));
            }
        }
    }

    /// Refresh tab labels from each pane's foreground process / OSC title.
    fn refresh_tab_titles(&self) {
        for tab in self.tabs.borrow().iter() {
            for leaf in &tab.leaves {
                leaf.term.imp().sync_scrollbar();
            }
            let Some(first) = tab.leaves.first() else {
                continue;
            };
            let focused = self.focused_terminal();
            let term = tab
                .leaves
                .iter()
                .find(|l| focused.as_ref() == Some(&l.term))
                .unwrap_or(first);
            let text = term
                .term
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
        let target = tab.leaves.first().map(|leaf| leaf.term.clone());
        let pane_count = tab.leaves.len();
        let total = tabs.len();
        drop(tabs);
        if let Some(term) = target {
            let msg = format!("{text}, tab {} of {total}, pane 1 of {pane_count}", idx + 1);
            // Move AT-SPI focus to the selected tab's terminal. Its stable
            // accessible name identifies the pane; the one-shot announcement
            // adds the tab title for screen readers that support it.
            term.imp().set_focus_announce(msg);
            let weak_state = self.self_ref.borrow().clone();
            let weak_term = term.downgrade();
            glib::idle_add_local_once(move || {
                if let (Some(state), Some(term)) = (
                    weak_state.as_ref().and_then(std::rc::Weak::upgrade),
                    weak_term.upgrade(),
                ) {
                    if state.notebook.current_page() == Some(idx as u32) {
                        term.grab_focus();
                    }
                }
            });
            let title = term.imp().current_title();
            self.window.set_title(title.as_deref().or(Some("Pibble")));
        }
    }

    /// Ctrl+Arrow pane navigation: climb from the focused pane to the
    /// nearest ancestor paned oriented along the arrow axis and jump to
    /// the sibling subtree's edge leaf. Falls through (returns false)
    /// at edges/without splits so shell word-keys keep working.
    fn focus_pane(&self, key: gtk4::gdk::Key) -> bool {
        use gtk4::gdk::Key;
        let Some(focused) = self.focused_terminal() else {
            return false;
        };
        let (horizontal_dir, forward) = match key {
            Key::Left => (true, false),
            Key::Right => (true, true),
            Key::Up => (false, false),
            Key::Down => (false, true),
            _ => return false,
        };
        let mut cur = focused.clone().upcast::<gtk4::Widget>();
        loop {
            let Some(parent) = cur.parent() else {
                return false;
            };
            if let Ok(paned) = parent.clone().downcast::<gtk4::Paned>() {
                let axis_ok = (horizontal_dir
                    && paned.orientation() == gtk4::Orientation::Horizontal)
                    || (!horizontal_dir && paned.orientation() == gtk4::Orientation::Vertical);
                if axis_ok {
                    let in_start = paned.start_child().as_ref() == Some(&cur);
                    if (forward && in_start) || (!forward && !in_start) {
                        let sibling = if in_start {
                            paned.end_child()
                        } else {
                            paned.start_child()
                        };
                        if let Some(sib) = sibling {
                            if let Some(target) = edge_terminal(&sib, !forward) {
                                focus_deferred(&target);
                                return true;
                            }
                        }
                    }
                }
            }
            cur = parent;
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
            .and_then(|t| t.leaves.first())
            .map(|l| l.term.clone())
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
        let Some(path) = self.workspace_path() else {
            return;
        };
        let mut content = String::new();
        for (i, tab) in self.tabs.borrow().iter().enumerate() {
            content.push_str(&format!("tab{i}={}\n", serialize_pane(&tab.root)));
            for (j, term) in collect_terminals(&tab.root).iter().enumerate() {
                if let Some(name) = tab
                    .leaves
                    .iter()
                    .find(|leaf| leaf.term == *term)
                    .and_then(|leaf| leaf.session_name.as_deref())
                {
                    content.push_str(&format!("pane{i}_{j}={name}\n"));
                }
            }
        }
        for (i, name) in self.detached.borrow().iter().enumerate() {
            content.push_str(&format!("detached{i}={name}\n"));
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if terminal_widget::debug_enabled() {
            eprintln!("[pibble] save workspace:\n{content}");
        }
        let tmp = path.with_extension("tmp");
        if let Err(e) = std::fs::write(&tmp, content).and_then(|_| std::fs::rename(&tmp, &path)) {
            eprintln!("[pibble] failed to save workspace: {e}");
        }
    }

    fn workspace_path(&self) -> Option<PathBuf> {
        let path = Config::workspace_path()?;
        Some(match &self.session_name {
            Some(name) => path.with_file_name(format!("workspace-{name}.toml")),
            None => path,
        })
    }

    fn load_workspace_exprs(&self) -> Vec<(String, Vec<String>)> {
        let Some(path) = self.workspace_path() else {
            return vec![("L".to_string(), Vec::new())];
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return vec![("L".to_string(), Vec::new())];
        };
        let mut tabs: Vec<(usize, String)> = Vec::new();
        let mut panes = std::collections::HashMap::<(usize, usize), String>::new();
        let mut detached = Vec::<(usize, String)>::new();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if let Some(index) = key
                .trim()
                .strip_prefix("detached")
                .and_then(|n| n.parse::<usize>().ok())
            {
                if valid_session_name(value.trim()) {
                    detached.push((index, value.trim().to_string()));
                }
                continue;
            }
            if let Some(indices) = key.trim().strip_prefix("pane") {
                if let Some((i, j)) = indices.split_once('_') {
                    if let (Ok(i), Ok(j)) = (i.parse(), j.parse()) {
                        if valid_session_name(value.trim()) {
                            panes.insert((i, j), value.trim().to_string());
                        }
                    }
                }
                continue;
            }
            let Some(idx) = key
                .trim()
                .strip_prefix("tab")
                .and_then(|n| n.parse::<usize>().ok())
            else {
                continue;
            };
            // Legacy values (pre-nesting format) map to equivalent trees.
            let expr = match value.trim() {
                "none" => "L".to_string(),
                "horizontal" => "H(L,L)".to_string(),
                "vertical" => "V(L,L)".to_string(),
                other => other.to_string(),
            };
            tabs.push((idx, expr));
        }
        detached.sort_by_key(|(i, _)| *i);
        *self.detached.borrow_mut() = detached.into_iter().map(|(_, name)| name).collect();
        if tabs.is_empty() {
            return vec![("L".to_string(), Vec::new())];
        }
        tabs.sort_by_key(|(i, _)| *i);
        tabs.into_iter()
            .map(|(i, e)| {
                let count = e.chars().filter(|c| *c == 'L').count();
                let names = (0..count)
                    .map(|j| panes.remove(&(i, j)).unwrap_or_default())
                    .collect();
                (e, names)
            })
            .collect()
    }

    fn terminate_all(&self) {
        for tab in self.tabs.borrow().iter() {
            for leaf in &tab.leaves {
                leaf.term.terminate();
            }
        }
    }
}

fn build_window(
    app: &gtk4::Application,
    config: &Config,
    command: &[String],
    session_name: Option<&str>,
) {
    if let Some(win) = app.active_window() {
        win.present();
        return;
    }

    let window = gtk4::ApplicationWindow::new(app);
    window.set_title(Some("Pibble"));

    window.add_css_class("pibble");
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
    brand.append(&gtk4::Label::new(Some("Pibble")));
    header.set_title_widget(Some(&brand));
    window.set_titlebar(Some(&header));

    let new_btn = gtk4::Button::with_label(crate::ui::TopBarAction::NewTab.label());
    let split_btn = gtk4::Button::with_label("Split");
    let search_btn = gtk4::Button::with_label(crate::ui::TopBarAction::Search.label());
    let palette_btn = gtk4::Button::with_label(crate::ui::TopBarAction::Commands.label());
    let ssh_btn = gtk4::Button::with_label(crate::ui::TopBarAction::NewSshSession.label());
    header.pack_start(&new_btn);
    header.pack_start(&split_btn);
    header.pack_start(&search_btn);
    header.pack_start(&palette_btn);
    header.pack_start(&ssh_btn);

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
        "Close Pane (Ctrl+Alt+W)",
        "Detach Pane (Ctrl+Shift+D)",
        "Reattach Last Pane (Ctrl+Shift+R)",
    ] {
        let row = gtk4::ListBoxRow::new();
        row.set_child(Some(&gtk4::Label::new(Some(label))));
        list.append(&row);
    }
    palette.set_child(Some(&list));

    let state = Rc::new(Workspace {
        config: config.clone(),
        initial_command: RefCell::new((!command.is_empty()).then(|| command.to_vec())),
        session_name: session_name.map(str::to_string),
        restoring: Cell::new(false),
        close_confirmed: Cell::new(false),
        confirm_pending: Cell::new(false),
        detached: RefCell::new(Vec::new()),
        window: window.clone(),
        notebook: notebook.clone(),
        tabs: RefCell::new(Vec::new()),
        tab_counter: RefCell::new(0),
        search_bar: search_bar.clone(),
        search_entry: search_entry.clone(),
        palette: palette.clone(),
        palette_list: list.clone(),
        palette_actions: RefCell::new((0..11).map(PaletteAction::Builtin).collect()),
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
        ssh_btn.connect_clicked(move |_| st.new_tab(None));
    }
    {
        let st = Rc::clone(&state);
        search_btn.connect_clicked(move |_| {
            let next = !st.search_bar.is_visible();
            st.show_search(next);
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
                Some(PaletteAction::Builtin(8)) => st.close_pane(),
                Some(PaletteAction::Builtin(9)) => st.detach_pane(),
                Some(PaletteAction::Builtin(10)) => st.reattach_pane(),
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
                (true, true, _, Key::d) | (true, true, _, Key::D) => {
                    st.detach_pane();
                    true
                }
                (true, true, _, Key::r) | (true, true, _, Key::R) => {
                    st.reattach_pane();
                    true
                }
                (true, _, _, Key::Tab) => {
                    let next = (st.current_index() + 1) % st.tabs.borrow().len().max(1);
                    st.notebook.set_current_page(Some(next as u32));
                    true
                }
                (true, false, true, Key::w) | (true, false, true, Key::W) => {
                    st.close_pane();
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

    // Clean shutdown: ask before interrupting foreground tasks.
    {
        let st = Rc::clone(&state);
        window.connect_close_request(move |_| {
            if !st.close_confirmed.get() {
                let tasks: Vec<String> = if st.session_name.is_some() {
                    Vec::new()
                } else {
                    (0..st.tabs.borrow().len())
                        .flat_map(|idx| st.tasks_in_tab(idx))
                        .collect()
                };
                if !tasks.is_empty() {
                    let weak = st.self_ref.borrow().clone();
                    st.confirm_tasks(tasks, move || {
                        if let Some(ws) = weak.as_ref().and_then(std::rc::Weak::upgrade) {
                            ws.close_confirmed.set(true);
                            ws.window.close();
                        }
                    });
                    return glib::Propagation::Stop;
                }
            }
            if terminal_widget::debug_enabled() {
                eprintln!("[pibble] close-request received");
            }
            st.terminate_all();
            glib::Propagation::Proceed
        });
    }

    window.present();

    // Restore workspace layout (tabs/splits), at least one tab. A CLI
    // command must never be consumed by a restored pane: with a saved
    // workspace it opens in its own new tab instead; with no saved
    // workspace the default first tab is the fresh-start tab and takes it.
    let restored = state.load_workspace_exprs();
    let had_workspace = state.workspace_path().is_some_and(|p| p.exists());
    if had_workspace {
        state.restoring.set(true);
    }
    for (expr, names) in restored {
        state.new_tab_expr_with_sessions(&expr, &names);
    }
    state.restoring.set(false);
    if had_workspace && state.session_name.is_none() && state.initial_command.borrow().is_some() {
        state.new_tab(None);
    }
    state.save_workspace();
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
