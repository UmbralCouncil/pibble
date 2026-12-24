mod latency;
mod lua;
mod renderer;
mod settings;

use std::{
    error::Error,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use accesskit::{
    Action, Node, NodeId, Rect, Role, TextDirection, TextPosition, TextSelection, Tree, TreeId,
    TreeUpdate,
};
use accesskit_winit::{Adapter, Event, WindowEvent as AccessEvent};
use arboard::{Clipboard, GetExtLinux, LinuxClipboardKind, SetExtLinux};
use fontdue::{Font, FontSettings};
use pibble::{
    config::Config,
    pty::{Session, SessionEvent},
    terminal::{
        mouse_report, new_engine, resolve_color, CellSnap, ClipboardKind, CursorPos, EngineEvent,
        Rgb, Snapshot, TerminalEngine, TextAreaSize, DEFAULT_BG, DEFAULT_FG,
    },
};
use renderer::Renderer;
use vte::ansi::Color;
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalPosition},
    event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{Window, WindowId},
};

const TITLE: &str = "Pibble";
const ROOT: NodeId = NodeId(0);
const TAB_LIST: NodeId = NodeId(10_000);
const NEW_TAB: NodeId = NodeId(10_001);
const BTN_SPLIT: NodeId = NodeId(91_001);
const BTN_SEARCH: NodeId = NodeId(91_002);
const BTN_COMMANDS: NodeId = NodeId(91_003);
const BTN_SSH: NodeId = NodeId(91_004);
const BTN_SESSIONS: NodeId = NodeId(91_005);
const MODE_BOX: NodeId = NodeId(92_001);
const PALETTE_LIST: NodeId = NodeId(92_002);
const PALETTE_BASE: u64 = 92_100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarButton {
    NewTab,
    Split,
    Search,
    Commands,
    Ssh,
    Sessions,
}

#[derive(Clone)]
enum PromptKind {
    SshHost,
}

#[derive(Clone)]
enum TopMode {
    Prompt {
        kind: PromptKind,
        text: String,
    },
    Search {
        query: String,
        matches: Vec<usize>,
        current: usize,
    },
    Palette {
        selected: usize,
    },
}

const PALETTE_ITEMS: &[&str] = &[
    "New Tab",
    "Close Tab",
    "Split Side-by-Side",
    "Split Stacked",
    "Close Pane",
    "Focus Left",
    "Focus Right",
    "Focus Up",
    "Focus Down",
    "Search",
    "SSH...",
    "Copy",
    "Paste",
];
const BRAND_CELLS: usize = 3;
const TAB_CELLS: usize = 6;
const SMOKE_MARKER: &str = "Pibble Vulkan PTY round trip";

fn main() -> Result<(), Box<dyn Error>> {
    let mut command: Vec<_> = std::env::args().skip(1).collect();
    if command.as_slice() == ["--latency-echo"] {
        return Ok(latency::echo()?);
    }
    let bench_latency = command.as_slice() == ["--bench-latency"];
    if bench_latency {
        command.clear();
    }
    if command.as_slice() == ["config"] {
        use std::io::IsTerminal;
        if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
            return Ok(settings::edit()?);
        }
        // Desktop launchers and command runners have no interactive PTY.
        // Host the same editor inside a Pibble pane in that case.
        command.insert(
            0,
            std::env::current_exe()?
                .into_os_string()
                .into_string()
                .map_err(|_| "Pibble executable path is not valid UTF-8")?,
        );
    }
    if command.as_slice() == ["--ssh-picker"] {
        return Ok(settings::connect()?);
    }
    if command.as_slice() == ["--sessions"] {
        return Ok(settings::sessions()?);
    }
    let smoke_test = command.as_slice() == ["--smoke-test"];
    if smoke_test || command.first().is_some_and(|arg| arg == "--") {
        command.remove(0);
    }

    if command.first().is_some_and(|arg| arg == "--session") {
        if command.len() != 2
            || command[1].is_empty()
            || command[1].len() > 64
            || !command[1]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("usage: pibble --session NAME (letters, digits, _ and - only)".into());
        }
        let name = command.remove(1);
        command = ["tmux", "-T", "extkeys,sixel", "new-session", "-A", "-s"]
            .into_iter()
            .map(String::from)
            .collect();
        command.push(name);
    }

    let config = Config::load();
    let path = match std::env::var_os("PIBBLE_PREVIEW_FONT") {
        Some(path) => PathBuf::from(path),
        None => configured_font(&config.font)?,
    };
    let font_bytes = std::fs::read(path)?;
    let face =
        rustybuzz::Face::from_slice(&font_bytes, 0).ok_or("could not open font for shaping")?;
    let font = Font::from_bytes(font_bytes.as_slice(), FontSettings::default())?;
    let event_loop = EventLoop::<Event>::with_user_event().build()?;
    let lua = config
        .lua_actions
        .as_deref()
        .filter(|_| !bench_latency)
        .and_then(|path| match lua::Actions::load(path) {
            Ok(actions) => Some(actions),
            Err(e) => {
                eprintln!("pibble: Lua actions {path}: {e}");
                None
            }
        });
    let mut palette: Vec<String> = PALETTE_ITEMS.iter().map(|s| s.to_string()).collect();
    if let Some(actions) = &lua {
        palette.extend(actions.names.iter().map(|n| format!("Lua: {n}")));
    }
    let mut app = App {
        lua,
        palette,
        font,
        face,
        tabs: Vec::new(),
        active: 0,
        next_tab_id: 1,
        next_pane_id: 1,
        next_session: 1,
        restoring: false,
        mode: None,
        link_targets: std::collections::HashMap::new(),
        config,
        config_text: Config::config_path().and_then(|p| std::fs::read_to_string(p).ok()),
        last_config_check: Instant::now(),
        command,
        renderer: None,
        error: None,
        smoke_test,
        latency: bench_latency.then(latency::Benchmark::new),
        smoke_deadline: Instant::now() + Duration::from_secs(10),
        dirty: true,
        modifiers: ModifiersState::empty(),
        ime_composing: false,
        access: None,
        proxy: event_loop.create_proxy(),
        clipboard: Clipboard::new().ok(),
        pointer: None,
        divider_drag: None,
        dragging: false,
        reported_button: None,
        scrollbar_drag: None,
    };
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

/// Accept a family name or the existing config form "Family Name 12".
fn configured_font(description: &str) -> Result<PathBuf, Box<dyn Error>> {
    let description = description.trim();
    let family = description
        .rsplit_once(char::is_whitespace)
        .filter(|(_, suffix)| suffix.parse::<f32>().is_ok())
        .map_or(description, |(family, _)| family.trim_end());
    let output = Command::new("fc-match")
        .args(["-f", "%{file}", "--", family])
        .output()?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err("fc-match could not resolve the configured font".into());
    }
    Ok(PathBuf::from(String::from_utf8(output.stdout)?))
}

struct App<'font> {
    lua: Option<lua::Actions>,
    palette: Vec<String>,
    font: Font,
    face: rustybuzz::Face<'font>,
    config: Config,
    config_text: Option<String>,
    last_config_check: Instant,
    command: Vec<String>,
    tabs: Vec<Tab>,
    active: usize,
    next_tab_id: u32,
    next_pane_id: u64,
    next_session: u64,
    restoring: bool,
    mode: Option<TopMode>,
    link_targets: std::collections::HashMap<u64, String>,
    renderer: Option<Renderer>,
    error: Option<Box<dyn Error>>,
    smoke_test: bool,
    latency: Option<latency::Benchmark>,
    smoke_deadline: Instant,
    dirty: bool,
    modifiers: ModifiersState,
    ime_composing: bool,
    access: Option<Adapter>,
    proxy: EventLoopProxy<Event>,
    clipboard: Option<Clipboard>,
    pointer: Option<PhysicalPosition<f64>>,
    divider_drag: Option<(Divider, f32)>,
    dragging: bool,
    reported_button: Option<u32>,
    scrollbar_drag: Option<(usize, f64)>,
}

/// One live terminal pane: its own engine + PTY session. A tab owns up
/// to MAX_PANES_PER_TAB of these in a split tree (mirrors the GSK app's
/// limits in src/app/mod.rs: depth <= 2, panes <= 3).
struct Pane {
    blocks: pibble::command_blocks::CommandBlocks,
    id: u64,
    engine: Box<dyn TerminalEngine>,
    session: Session,
    scroll_offset: usize,
    selection: Option<(usize, usize)>,
    /// Cached tmux history state (tmux panes keep scrollback in the tmux
    /// server; the engine sees only the alternate-screen viewport).
    tmux_hist: usize,
    tmux_scroll: usize,
    tmux_in_mode: bool,
    tmux_last_query: std::time::Instant,
}

#[derive(Clone, Debug)]
enum PaneTree {
    Leaf(usize),
    /// `horizontal` = side-by-side panes (vertical divider).
    Split {
        horizontal: bool,
        ratio: f32,
        first: Box<PaneTree>,
        second: Box<PaneTree>,
    },
}

const MAX_PANE_DEPTH: usize = 3;
const MAX_PANES_PER_TAB: usize = 4;
const DIVIDER_PX: f32 = 6.0;

struct Divider {
    rect: (f32, f32, f32, f32),
    path: Vec<bool>,
    horizontal: bool,
    origin: f32,
    span: f32,
}

impl Divider {
    fn coordinate(&self, pos: PhysicalPosition<f64>) -> f32 {
        if self.horizontal {
            pos.x as f32
        } else {
            pos.y as f32
        }
    }
}

struct Tab {
    id: u32,
    title: String,
    panes: Vec<Pane>,
    tree: PaneTree,
    focused: usize,
}

impl Tab {
    fn node_id(&self) -> NodeId {
        NodeId(u64::from(self.id) + NEW_TAB.0)
    }

    fn focused_pane(&self) -> &Pane {
        &self.panes[self.focused]
    }

    fn focused_pane_mut(&mut self) -> &mut Pane {
        &mut self.panes[self.focused]
    }

    fn leaves(&self) -> Vec<usize> {
        fn walk(tree: &PaneTree, out: &mut Vec<usize>) {
            match tree {
                PaneTree::Leaf(i) => out.push(*i),
                PaneTree::Split { first, second, .. } => {
                    walk(first, out);
                    walk(second, out);
                }
            }
        }
        let mut leaves = Vec::new();
        walk(&self.tree, &mut leaves);
        leaves
    }

    /// Paned depth above the given leaf (root split = depth 1), matching
    /// the GSK app's leaf_depth accounting.
    fn leaf_depth(&self, pane: usize) -> usize {
        fn find(tree: &PaneTree, pane: usize, depth: usize) -> Option<usize> {
            match tree {
                PaneTree::Leaf(i) if *i == pane => Some(depth),
                PaneTree::Leaf(_) => None,
                PaneTree::Split { first, second, .. } => {
                    find(first, pane, depth + 1).or_else(|| find(second, pane, depth + 1))
                }
            }
        }
        find(&self.tree, pane, 0).unwrap_or(0)
    }

    /// If `pane` sits in a split whose other side is a single leaf,
    /// return (split_is_horizontal, sibling_leaf_index).
    fn sibling_leaf(&self, pane: usize) -> Option<(bool, usize)> {
        fn find(tree: &PaneTree, pane: usize) -> Option<(bool, usize)> {
            match tree {
                PaneTree::Leaf(_) => None,
                PaneTree::Split {
                    horizontal,
                    first,
                    second,
                    ..
                } => {
                    if matches!(**first, PaneTree::Leaf(i) if i == pane) {
                        return match &**second {
                            PaneTree::Leaf(sib) => Some((*horizontal, *sib)),
                            _ => None,
                        };
                    }
                    if matches!(**second, PaneTree::Leaf(i) if i == pane) {
                        return match &**first {
                            PaneTree::Leaf(sib) => Some((*horizontal, *sib)),
                            _ => None,
                        };
                    }
                    find(first, pane).or_else(|| find(second, pane))
                }
            }
        }
        find(&self.tree, pane)
    }

    /// Replace leaf `pane` with a split of it and `new_pane`.
    fn split_leaf(&mut self, pane: usize, new_pane: usize, horizontal: bool) {
        fn replace(tree: &mut PaneTree, pane: usize, horizontal: bool, new_pane: usize) {
            match tree {
                PaneTree::Leaf(i) if *i == pane => {
                    *tree = PaneTree::Split {
                        horizontal,
                        ratio: 0.5,
                        first: Box::new(PaneTree::Leaf(pane)),
                        second: Box::new(PaneTree::Leaf(new_pane)),
                    };
                }
                PaneTree::Split { first, second, .. } => {
                    replace(first, pane, horizontal, new_pane);
                    replace(second, pane, horizontal, new_pane);
                }
                PaneTree::Leaf(_) => {}
            }
        }
        replace(&mut self.tree, pane, horizontal, new_pane);
    }

    /// Remove a leaf, promoting its sibling subtree. Returns false when
    /// the leaf was the tree root (caller closes the tab instead).
    fn remove_leaf(&mut self, pane: usize) -> bool {
        if matches!(self.tree, PaneTree::Leaf(i) if i == pane) {
            return false;
        }
        // None = pane not in this subtree; Some(None) = subtree emptied;
        // Some(Some(tree)) = subtree rebuilt without the pane.
        fn remove(tree: &PaneTree, pane: usize) -> Option<Option<Box<PaneTree>>> {
            match tree {
                PaneTree::Leaf(i) => {
                    if *i == pane {
                        Some(None)
                    } else {
                        None
                    }
                }
                PaneTree::Split {
                    horizontal,
                    ratio,
                    first,
                    second,
                } => match remove(first, pane) {
                    Some(None) => Some(Some(second.clone())),
                    Some(Some(new_first)) => Some(Some(Box::new(PaneTree::Split {
                        horizontal: *horizontal,
                        ratio: *ratio,
                        first: new_first,
                        second: second.clone(),
                    }))),
                    None => match remove(second, pane) {
                        Some(None) => Some(Some(first.clone())),
                        Some(Some(new_second)) => Some(Some(Box::new(PaneTree::Split {
                            horizontal: *horizontal,
                            ratio: *ratio,
                            first: first.clone(),
                            second: new_second,
                        }))),
                        None => None,
                    },
                },
            }
        }
        match remove(&self.tree, pane) {
            Some(Some(new_tree)) => {
                self.tree = *new_tree;
                true
            }
            _ => false,
        }
    }
}

impl App<'_> {
    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
        let (w, h) = renderer::cell_size(&self.font, 1.0);
        let size = LogicalSize::new(
            w * f32::from(self.config.columns) + 36.0,
            h * (f32::from(self.config.rows) + 1.0) + 36.0,
        );
        let window = Arc::new(
            event_loop.create_window(
                Window::default_attributes()
                    .with_title(TITLE)
                    .with_inner_size(size)
                    .with_visible(false),
            )?,
        );
        self.access = Some(Adapter::with_event_loop_proxy(
            event_loop,
            &window,
            self.proxy.clone(),
        ));
        window.set_ime_allowed(true);
        window.set_visible(true);
        self.renderer = Some(pollster::block_on(Renderer::new(window))?);
        let size = self.grid_size();
        if !self.smoke_test && self.latency.is_none() && self.command.is_empty() {
            self.load_saved_workspace(None, size);
            if !self.tabs.is_empty() {
                return Ok(());
            }
        }
        let session = if self.latency.is_some() {
            Session::spawn_with(
                &std::env::current_exe()?,
                &["--latency-echo"],
                size.cols,
                size.rows,
            )?
        } else if self.smoke_test {
            Session::spawn_with(
                Path::new("sh"),
                &["-c", "IFS= read -r line && printf '%s\\n' \"$line\""],
                size.cols,
                size.rows,
            )?
        } else if let Some((program, args)) = self.command.split_first() {
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            Session::spawn_with(Path::new(program), &args, size.cols, size.rows)?
        } else {
            self.spawn_shell(size)?
        };
        if self.latency.is_some() {
            self.push_tab(session, size);
        } else if self.smoke_test {
            session.write(format!("{SMOKE_MARKER}\r").as_bytes());
            self.push_tab(session, size);
        } else {
            // Returns Some(session) when there was nothing usable saved
            // (session unconsumed -> fresh single tab), None when a saved
            // workspace was restored (session consumed by its first pane).
            match self.load_saved_workspace(Some(session), size) {
                Some(session) => self.push_tab(session, size),
                None if self.tabs.is_empty() => {
                    if let Ok(session) = self.spawn_shell(size) {
                        self.push_tab(session, size);
                    }
                }
                None => {}
            }
        }
        Ok(())
    }

    fn spawn_shell(&mut self, size: TextAreaSize) -> std::io::Result<Session> {
        let shell = pibble::pty::resolve_shell(self.config.shell.as_deref());
        if let Some(host) = self.config.ssh_host.clone() {
            self.spawn_persistent(Path::new("ssh"), &["--", &host], size, None)
        } else {
            self.spawn_persistent(&shell, &[], size, None)
        }
    }

    fn spawn_persistent(
        &mut self,
        program: &Path,
        args: &[&str],
        size: TextAreaSize,
        saved: Option<&str>,
    ) -> std::io::Result<Session> {
        if !self.config.tmux {
            return Session::spawn_with(program, args, size.cols, size.rows);
        }
        let name = saved.map(str::to_owned).unwrap_or_else(|| {
            self.next_session += 1;
            format!(
                "pibble-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                self.next_session
            )
        });
        // tmux accepts separate command arguments without shell interpolation.
        let mut owned = vec![
            "-T".into(),
            "extkeys,sixel".into(),
            "start-server".into(),
            ";".into(),
            "set-option".into(),
            "-s".into(),
            "extended-keys".into(),
            "on".into(),
            ";".into(),
            "new-session".to_string(),
            "-A".into(),
            "-s".into(),
            name.clone(),
        ];
        // A long-lived tmux server may have been started in another environment.
        // Explicitly set or unset these values for each newly created session.
        owned.push("env".into());
        let keys = ["IN_NIX_SHELL", "XDG_CONFIG_HOME", "PIBBLE_SHELL"];
        for key in keys {
            owned.extend(["-u".into(), key.into()]);
        }
        for key in keys {
            if let Ok(value) = std::env::var(key) {
                owned.push(format!("{key}={value}"));
            }
        }
        owned.push(program.to_string_lossy().into_owned());
        owned.extend(args.iter().map(|s| s.to_string()));
        let refs: Vec<_> = owned.iter().map(String::as_str).collect();
        let mut session = Session::spawn_with_pixels(
            Path::new("tmux"), &refs, size.cols, size.rows,
            size.cols.saturating_mul(size.cell_width_px),
            size.rows.saturating_mul(size.cell_height_px),
        )?;
        session.tmux_name = Some(name);
        Ok(session)
    }

    fn make_pane(&mut self, session: Session, size: TextAreaSize) -> Pane {
        let mut pane = Pane {
            blocks: Default::default(),
            id: self.next_pane_id,
            engine: new_engine(size.cols, size.rows, self.config.scrollback),
            session,
            scroll_offset: 0,
            selection: None,
            tmux_hist: 0,
            tmux_scroll: 0,
            tmux_in_mode: false,
            tmux_last_query: std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(std::time::Instant::now),
        };
        pane.engine.set_cell_size(size.cell_width_px, size.cell_height_px);
        pane.session.resize_with_pixels(
            size.cols, size.rows,
            size.cols.saturating_mul(size.cell_width_px),
            size.rows.saturating_mul(size.cell_height_px),
        );
        self.next_pane_id += 1;
        pane
    }

    fn push_tab(&mut self, session: Session, size: TextAreaSize) {
        let pane = self.make_pane(session, size);
        self.tabs.push(Tab {
            id: self.next_tab_id,
            title: String::new(),
            panes: vec![pane],
            tree: PaneTree::Leaf(0),
            focused: 0,
        });
        self.next_tab_id += 1;
        self.select_tab(self.tabs.len() - 1);
    }

    fn new_tab(&mut self) {
        let size = self.grid_size();
        match self.spawn_shell(size) {
            Ok(session) => self.push_tab(session, size),
            Err(error) => eprintln!("pibble: could not open tab: {error}"),
        }
    }

    fn select_tab(&mut self, index: usize) {
        if index != self.active {
            if let Some(old) = self
                .tabs
                .get(self.active)
                .filter(|tab| tab.focused_pane().engine.focus_reporting())
            {
                old.focused_pane().session.write(b"\x1b[O");
            }
            self.active = index;
            if self.tabs[index].focused_pane().engine.focus_reporting() {
                self.tabs[index].focused_pane().session.write(b"\x1b[I");
            }
        }
        self.dragging = false;
        self.reported_button = None;
        self.update_title();
        self.save_workspace();
        self.refresh();
    }

    fn close_tab(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            event_loop.exit();
            return;
        }
        if index < self.active {
            self.active -= 1;
        } else if index == self.active {
            self.active = index.min(self.tabs.len() - 1);
            if self.tabs[self.active]
                .focused_pane()
                .engine
                .focus_reporting()
            {
                self.tabs[self.active]
                    .focused_pane()
                    .session
                    .write(b"\x1b[I");
            }
        }
        self.dragging = false;
        self.reported_button = None;
        self.update_title();
        self.save_workspace();
        self.refresh();
    }

    fn update_title(&self) {
        let tab = &self.tabs[self.active];
        let title = if tab.title.is_empty() {
            TITLE
        } else {
            &tab.title
        };
        self.renderer
            .as_ref()
            .expect("window initialized")
            .window
            .set_title(&format!(
                "{title} — Tab {} of {}",
                self.active + 1,
                self.tabs.len()
            ));
    }

    fn overlay_rows(&self) -> usize {
        match &self.mode {
            None => 0,
            Some(TopMode::Palette { .. }) => self.palette.len(),
            Some(TopMode::Prompt { .. } | TopMode::Search { .. }) => 1,
        }
    }

    fn grid_size(&self) -> TextAreaSize {
        let window = &self.renderer.as_ref().expect("window initialized").window;
        let size = window.inner_size();
        let scale = window.scale_factor();
        let pad = renderer::font_px(scale) * 2.0;
        let (w, h) = renderer::cell_size(&self.font, scale);
        let full_rows = (((size.height as f32 - pad) / h).floor() as u16).clamp(1, 1000);
        TextAreaSize {
            cols: (((size.width as f32 - pad) / w).floor() as u16).clamp(1, 1000),
            rows: full_rows.saturating_sub(self.overlay_rows() as u16).max(1),
            cell_width_px: w as u16,
            cell_height_px: h as u16,
        }
    }

    fn pane_layout(&self, tab_idx: usize) -> (Vec<(usize, f32, f32, f32, f32)>, Vec<Divider>) {
        let window = &self.renderer.as_ref().expect("window initialized").window;
        let scale = window.scale_factor();
        let pad = renderer::font_px(scale);
        let (cell_w, cell_h) = renderer::cell_size(&self.font, scale);
        let full = self.grid_size();
        let mut panes = Vec::new();
        let mut dividers = Vec::new();
        fn walk(
            tree: &PaneTree,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            panes: &mut Vec<(usize, f32, f32, f32, f32)>,
            dividers: &mut Vec<Divider>,
            path: &mut Vec<bool>,
        ) {
            match tree {
                PaneTree::Leaf(i) => panes.push((*i, x, y, w, h)),
                PaneTree::Split {
                    horizontal,
                    ratio,
                    first,
                    second,
                } => {
                    if *horizontal {
                        let avail = (w - DIVIDER_PX).max(0.0);
                        let fw = avail * ratio;
                        dividers.push(Divider {
                            rect: (x + fw, y, DIVIDER_PX, h),
                            path: path.clone(),
                            horizontal: *horizontal,
                            origin: x,
                            span: avail,
                        });
                        path.push(false);
                        walk(first, x, y, fw, h, panes, dividers, path);
                        path.pop();
                        path.push(true);
                        walk(
                            second,
                            x + fw + DIVIDER_PX,
                            y,
                            avail - fw,
                            h,
                            panes,
                            dividers,
                            path,
                        );
                        path.pop();
                    } else {
                        let avail = (h - DIVIDER_PX).max(0.0);
                        let fh = avail * ratio;
                        dividers.push(Divider {
                            rect: (x, y + fh, w, DIVIDER_PX),
                            path: path.clone(),
                            horizontal: *horizontal,
                            origin: y,
                            span: avail,
                        });
                        path.push(false);
                        walk(first, x, y, w, fh, panes, dividers, path);
                        path.pop();
                        path.push(true);
                        walk(
                            second,
                            x,
                            y + fh + DIVIDER_PX,
                            w,
                            avail - fh,
                            panes,
                            dividers,
                            path,
                        );
                        path.pop();
                    }
                }
            }
        }
        walk(
            &self.tabs[tab_idx].tree,
            pad,
            pad + cell_h * (1.0 + self.overlay_rows() as f32),
            f32::from(full.cols) * cell_w,
            f32::from(full.rows) * cell_h,
            &mut panes,
            &mut dividers,
            &mut Vec::new(),
        );
        (panes, dividers)
    }

    fn divider_at(&self, pos: PhysicalPosition<f64>) -> Option<Divider> {
        let (_, dividers) = self.pane_layout(self.active);
        dividers.into_iter().find(|d| {
            let (x, y, w, h) = d.rect;
            let (px, py) = (pos.x as f32, pos.y as f32);
            d.span > 0.0 && px >= x && px < x + w && py >= y && py < y + h
        })
    }

    fn resize_tab_panes(&mut self, tab_idx: usize) {
        let (rects, _) = self.pane_layout(tab_idx);
        let (cell_w, cell_h) = {
            let scale = self
                .renderer
                .as_ref()
                .expect("window initialized")
                .window
                .scale_factor();
            renderer::cell_size(&self.font, scale)
        };
        for (idx, _x, _y, w, h) in rects {
            let cols = ((w / cell_w).floor() as u16).clamp(1, 1000);
            let rows = ((h / cell_h).floor() as u16).clamp(1, 1000);
            let pane = &mut self.tabs[tab_idx].panes[idx];
            let pixels_changed = pane.engine.cell_size() != (cell_w.ceil() as u16, cell_h.ceil() as u16);
            pane.engine.set_cell_size(cell_w.ceil() as u16, cell_h.ceil() as u16);
            if pane.engine.columns() != usize::from(cols) || pane.engine.rows() != usize::from(rows) || pixels_changed
            {
                pane.engine.resize(cols, rows);
                pane.scroll_offset = pane.scroll_offset.min(pane.engine.history_size());
                pane.selection = None;
                pane.session.resize_with_pixels(
                    cols, rows, cols.saturating_mul(cell_w.ceil() as u16),
                    rows.saturating_mul(cell_h.ceil() as u16),
                );
            }
        }
    }

    fn focus_pane(&mut self, tab_idx: usize, pane_idx: usize) {
        let tab = &mut self.tabs[tab_idx];
        if tab.focused == pane_idx {
            return;
        }
        if tab.panes[tab.focused].engine.focus_reporting() {
            tab.panes[tab.focused].session.write(b"\x1b[O");
        }
        tab.focused = pane_idx;
        if tab.panes[pane_idx].engine.focus_reporting() {
            tab.panes[pane_idx].session.write(b"\x1b[I");
        }
        self.dragging = false;
        self.reported_button = None;
        self.save_workspace();
        self.refresh();
    }

    fn split_focused(&mut self, horizontal: bool) {
        // Toggle: splitting again in the same direction as the parent
        // split (sibling is a single leaf) unsplits — removes the sibling
        // pane, like the GSK app's toggle_split collapse.
        if let Some((parent_horizontal, sibling)) =
            self.tabs[self.active].sibling_leaf(self.tabs[self.active].focused)
        {
            if parent_horizontal == horizontal {
                self.close_pane_at(self.active, sibling);
                return;
            }
        }
        let tab = &self.tabs[self.active];
        if tab.panes.len() >= MAX_PANES_PER_TAB || tab.leaf_depth(tab.focused) >= MAX_PANE_DEPTH {
            return;
        }
        let (rects, _) = self.pane_layout(self.active);
        let focused = tab.focused;
        let Some(&(_, _, _, w, h)) = rects.iter().find(|(i, ..)| *i == focused) else {
            return;
        };
        let scale = self
            .renderer
            .as_ref()
            .expect("window initialized")
            .window
            .scale_factor();
        let (cell_w, cell_h) = renderer::cell_size(&self.font, scale);
        let size = TextAreaSize {
            cols: (((w - DIVIDER_PX) / 2.0 / cell_w).floor() as u16).clamp(1, 1000),
            rows: (((h - DIVIDER_PX) / 2.0 / cell_h).floor() as u16).clamp(1, 1000),
            cell_width_px: cell_w as u16,
            cell_height_px: cell_h as u16,
        };
        let session = match self.spawn_shell(size) {
            Ok(session) => session,
            Err(error) => {
                eprintln!("pibble: could not open split pane: {error}");
                return;
            }
        };
        let pane = self.make_pane(session, size);
        let tab = &mut self.tabs[self.active];
        let new_idx = tab.panes.len();
        tab.panes.push(pane);
        tab.split_leaf(focused, new_idx, horizontal);
        self.focus_pane(self.active, new_idx);
        self.resize_tab_panes(self.active);
        self.save_workspace();
        self.refresh();
    }

    fn close_focused_pane(&mut self, event_loop: &ActiveEventLoop) {
        if self.tabs[self.active].panes.len() == 1 {
            self.close_tab(self.active, event_loop);
            return;
        }
        let focused = self.tabs[self.active].focused;
        self.focus_pane(self.active, focused);
        self.close_pane_at(self.active, focused);
    }

    fn close_pane_at(&mut self, tab_idx: usize, pane_idx: usize) {
        if self.tabs[tab_idx].panes.len() == 1 {
            return;
        }
        // Sibling subtree leaves become the focus candidates.
        fn sibling_leaves(tree: &PaneTree, pane: usize) -> Vec<usize> {
            fn leaves(t: &PaneTree, out: &mut Vec<usize>) {
                match t {
                    PaneTree::Leaf(i) => out.push(*i),
                    PaneTree::Split { first, second, .. } => {
                        leaves(first, out);
                        leaves(second, out);
                    }
                }
            }
            fn contains(t: &PaneTree, p: usize) -> bool {
                match t {
                    PaneTree::Leaf(i) => *i == p,
                    PaneTree::Split { first, second, .. } => {
                        contains(first, p) || contains(second, p)
                    }
                }
            }
            match tree {
                PaneTree::Leaf(_) => Vec::new(),
                PaneTree::Split { first, second, .. } => {
                    let mut v = Vec::new();
                    if contains(first, pane) {
                        leaves(second, &mut v);
                    } else {
                        leaves(first, &mut v);
                    }
                    v
                }
            }
        }
        let siblings = sibling_leaves(&self.tabs[tab_idx].tree, pane_idx);
        if !self.tabs[tab_idx].remove_leaf(pane_idx) {
            return;
        }
        let was_focused = self.tabs[tab_idx].focused == pane_idx;
        let mut removed = self.tabs[tab_idx].panes.remove(pane_idx);
        removed.session.terminate();
        fn remap(tree: &mut PaneTree, removed: usize) {
            match tree {
                PaneTree::Leaf(i) => {
                    if *i > removed {
                        *i -= 1;
                    }
                }
                PaneTree::Split { first, second, .. } => {
                    remap(first, removed);
                    remap(second, removed);
                }
            }
        }
        remap(&mut self.tabs[tab_idx].tree, pane_idx);
        if was_focused {
            let new_focus = siblings
                .iter()
                .map(|&i| if i > pane_idx { i - 1 } else { i })
                .next()
                .unwrap_or(0);
            self.tabs[tab_idx].focused = new_focus;
            if self.tabs[tab_idx].panes[new_focus].engine.focus_reporting() {
                self.tabs[tab_idx].panes[new_focus].session.write(b"\x1b[I");
            }
        } else if self.tabs[tab_idx].focused > pane_idx {
            self.tabs[tab_idx].focused -= 1;
        }
        self.resize_tab_panes(tab_idx);
        self.save_workspace();
        self.refresh();
    }

    fn focus_direction(&mut self, dx: i32, dy: i32) {
        let tab_idx = self.active;
        let focused = self.tabs[tab_idx].focused;
        let (rects, _) = self.pane_layout(tab_idx);
        let Some(&(_, cx, cy, cw, ch)) = rects.iter().find(|(i, ..)| *i == focused) else {
            return;
        };
        let (ccx, ccy) = (cx + cw / 2.0, cy + ch / 2.0);
        let mut best: Option<(usize, f32)> = None;
        for &(idx, x, y, w, h) in &rects {
            if idx == focused {
                continue;
            }
            let (px, py) = (x + w / 2.0, y + h / 2.0);
            let in_dir = if dx > 0 {
                x >= cx + cw - 1.0 && (py - ccy).abs() < (ch + h) / 2.0
            } else if dx < 0 {
                x + w <= cx + 1.0 && (py - ccy).abs() < (ch + h) / 2.0
            } else if dy > 0 {
                y >= cy + ch - 1.0 && (px - ccx).abs() < (cw + w) / 2.0
            } else {
                y + h <= cy + 1.0 && (px - ccx).abs() < (cw + w) / 2.0
            };
            if in_dir {
                let score = (px - ccx).abs() * 1000.0 + (py - ccy).abs();
                if best.is_none_or(|(_, s)| score < s) {
                    best = Some((idx, score));
                }
            }
        }
        if let Some((idx, _)) = best {
            self.focus_pane(tab_idx, idx);
        }
    }

    fn resize_focused(&mut self, dx: i32, dy: i32) {
        // Nearest ancestor split matching the axis; step +-0.05.
        fn find_path(tree: &PaneTree, pane: usize, path: &mut Vec<bool>) -> bool {
            match tree {
                PaneTree::Leaf(i) => *i == pane,
                PaneTree::Split { first, second, .. } => {
                    path.push(false);
                    if find_path(first, pane, path) {
                        return true;
                    }
                    path.pop();
                    path.push(true);
                    if find_path(second, pane, path) {
                        return true;
                    }
                    path.pop();
                    false
                }
            }
        }
        fn ratio_at<'a>(tree: &'a mut PaneTree, path: &[bool]) -> Option<&'a mut f32> {
            match (tree, path.first()) {
                (
                    PaneTree::Split {
                        ratio,
                        first,
                        second: _second,
                        ..
                    },
                    Some(false),
                ) => {
                    if path.len() == 1 {
                        Some(ratio)
                    } else {
                        ratio_at(first, &path[1..])
                    }
                }
                (
                    PaneTree::Split {
                        ratio,
                        first: _first,
                        second,
                        ..
                    },
                    Some(true),
                ) => {
                    if path.len() == 1 {
                        Some(ratio)
                    } else {
                        ratio_at(second, &path[1..])
                    }
                }
                _ => None,
            }
        }
        fn horiz_at(tree: &PaneTree, path: &[bool]) -> Option<bool> {
            match (tree, path.first()) {
                (
                    PaneTree::Split {
                        horizontal,
                        first,
                        second: _second,
                        ..
                    },
                    Some(false),
                ) => {
                    if path.len() == 1 {
                        Some(*horizontal)
                    } else {
                        horiz_at(first, &path[1..])
                    }
                }
                (
                    PaneTree::Split {
                        horizontal,
                        first: _first,
                        second,
                        ..
                    },
                    Some(true),
                ) => {
                    if path.len() == 1 {
                        Some(*horizontal)
                    } else {
                        horiz_at(second, &path[1..])
                    }
                }
                _ => None,
            }
        }
        let tab_idx = self.active;
        let focused = self.tabs[tab_idx].focused;
        let mut full_path = Vec::new();
        let tab = &mut self.tabs[tab_idx];
        if !find_path(&tab.tree, focused, &mut full_path) || full_path.is_empty() {
            return;
        }
        let want_horizontal = dx != 0;
        // Walk from the leaf upward to the nearest matching-axis ancestor.
        for depth in (1..=full_path.len()).rev() {
            let prefix = &full_path[..depth];
            if horiz_at(&tab.tree, prefix) == Some(want_horizontal) {
                if let Some(ratio) = ratio_at(&mut tab.tree, prefix) {
                    let in_first = !full_path[depth - 1];
                    let step = if dx + dy > 0 { 0.05 } else { -0.05 };
                    let delta = if in_first { step } else { -step };
                    *ratio = (*ratio + delta).clamp(0.15, 0.85);
                }
                break;
            }
        }
        self.resize_tab_panes(tab_idx);
        self.refresh();
    }

    fn workspace_file(&self) -> Option<PathBuf> {
        let filename = if self.config.tmux { "vulkan-workspace.toml" } else { "direct-workspace.toml" };
        Config::workspace_path().map(|path| path.with_file_name(filename))
    }

    fn save_workspace(&self) {
        if self.smoke_test || self.latency.is_some() || self.restoring {
            return;
        }
        let Some(path) = self.workspace_file() else {
            return;
        };
        fn serialize(tree: &PaneTree) -> String {
            match tree {
                PaneTree::Leaf(_) => "L".to_string(),
                PaneTree::Split {
                    horizontal,
                    first,
                    second,
                    ..
                } => {
                    format!(
                        "{}({},{})",
                        if *horizontal { "H" } else { "V" },
                        serialize(first),
                        serialize(second)
                    )
                }
            }
        }
        let mut content = format!("active={}\n", self.active);
        for (i, tab) in self.tabs.iter().enumerate() {
            content.push_str(&format!("tab{i}={}\n", serialize(&tab.tree)));
            let leaves = tab.leaves();
            let focus_pos = leaves.iter().position(|&l| l == tab.focused).unwrap_or(0);
            content.push_str(&format!("focus{i}={focus_pos}\n"));
            for (pos, &leaf) in leaves.iter().enumerate() {
                if let Some(name) = &tab.panes[leaf].session.tmux_name {
                    content.push_str(&format!("session{i}_{pos}={name}\n"));
                }
            }
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, content).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    /// Restore the selected direct-shell or tmux workspace. Saved tmux names
    /// reattach while direct panes start fresh processes. Return the initial
    /// session when there is no usable saved layout.
    fn load_saved_workspace(
        &mut self,
        first_session: Option<Session>,
        size: TextAreaSize,
    ) -> Option<Session> {
        fn parse_expr(expr: &str) -> Option<(PaneTree, usize)> {
            let chars: Vec<char> = expr.chars().collect();
            fn node(
                chars: &[char],
                pos: &mut usize,
                next_leaf: &mut usize,
                depth: usize,
            ) -> Option<PaneTree> {
                match chars.get(*pos) {
                    Some('L') => {
                        if *next_leaf >= MAX_PANES_PER_TAB {
                            return None;
                        }
                        *pos += 1;
                        let leaf = *next_leaf;
                        *next_leaf += 1;
                        Some(PaneTree::Leaf(leaf))
                    }
                    Some('H') | Some('V') => {
                        if depth >= MAX_PANE_DEPTH {
                            return None;
                        }
                        let horizontal = chars[*pos] == 'H';
                        *pos += 1;
                        if chars.get(*pos) != Some(&'(') {
                            return None;
                        }
                        *pos += 1;
                        let first = node(chars, pos, next_leaf, depth + 1)?;
                        if chars.get(*pos) != Some(&',') {
                            return None;
                        }
                        *pos += 1;
                        let second = node(chars, pos, next_leaf, depth + 1)?;
                        if chars.get(*pos) != Some(&')') {
                            return None;
                        }
                        *pos += 1;
                        Some(PaneTree::Split {
                            horizontal,
                            ratio: 0.5,
                            first: Box::new(first),
                            second: Box::new(second),
                        })
                    }
                    _ => None,
                }
            }
            let mut pos = 0;
            let mut next_leaf = 0;
            let tree = node(&chars, &mut pos, &mut next_leaf, 0)?;
            (pos == chars.len()).then_some((tree, next_leaf))
        }

        let Some(path) = self.workspace_file() else {
            return first_session;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return first_session;
        };
        let mut saved_active = 0usize;
        let mut saved: Vec<(PaneTree, usize, usize)> = Vec::new();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if key == "active" {
                saved_active = value.trim().parse().unwrap_or(0);
            } else if let Some(idx) = key
                .trim()
                .strip_prefix("tab")
                .and_then(|n| n.parse::<usize>().ok())
            {
                if idx < 64 {
                    if let Some((tree, leaves)) = parse_expr(value.trim()) {
                        while saved.len() <= idx {
                            saved.push((PaneTree::Leaf(0), 0, 0));
                        }
                        saved[idx] = (tree, leaves, 0);
                    }
                }
            } else if let Some(idx) = key
                .trim()
                .strip_prefix("focus")
                .and_then(|n| n.parse::<usize>().ok())
            {
                if let Ok(pos) = value.trim().parse::<usize>() {
                    if idx < saved.len() {
                        saved[idx].2 = pos;
                    }
                }
            }
        }
        if saved.is_empty() {
            return first_session;
        }
        // Spawn every pane shell first; on failure leave state untouched
        // apart from the consumed first session (shell missing = broken
        // config, app is unusable anyway).
        let mut first = first_session;
        let mut built: Vec<Tab> = Vec::new();
        for (tab_index, (tree, leaf_count, focus_pos)) in saved.into_iter().enumerate() {
            let mut panes = Vec::new();
            for leaf in 0..leaf_count {
                let key = format!("session{tab_index}_{leaf}=");
                let saved_name = text
                    .lines()
                    .find_map(|line| line.strip_prefix(&key))
                    .filter(|name| {
                        name.starts_with("pibble-")
                            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    });
                let session = if let Some(name) = saved_name {
                    let shell = pibble::pty::resolve_shell(self.config.shell.as_deref());
                    match self.spawn_persistent(&shell, &[], size, Some(name)) {
                        Ok(session) => session,
                        Err(error) => {
                            eprintln!("pibble: restore {name}: {error}");
                            return first;
                        }
                    }
                } else {
                    match first.take() {
                        Some(session) => session,
                        None => match self.spawn_shell(size) {
                            Ok(session) => session,
                            Err(error) => {
                                eprintln!("pibble: could not restore pane shell: {error}");
                                self.restoring = false;
                                return first;
                            }
                        },
                    }
                };
                panes.push(self.make_pane(session, size));
                let _ = leaf;
            }
            if panes.is_empty() {
                return first;
            }
            built.push(Tab {
                id: self.next_tab_id,
                title: String::new(),
                focused: focus_pos.min(panes.len() - 1),
                panes,
                tree,
            });
            self.next_tab_id += 1;
        }
        drop(first);
        self.restoring = true;
        self.tabs = built;
        self.active = saved_active.min(self.tabs.len() - 1);
        for tab_idx in 0..self.tabs.len() {
            self.resize_tab_panes(tab_idx);
        }
        self.restoring = false;
        if self.tabs[self.active]
            .focused_pane()
            .engine
            .focus_reporting()
        {
            self.tabs[self.active]
                .focused_pane()
                .session
                .write(b"\x1b[I");
        }
        self.update_title();
        self.refresh();
        None
    }

    fn refresh(&mut self) {
        self.dirty = true;
        if let Some(renderer) = &self.renderer {
            renderer.window.request_redraw();
        }
        self.update_accessibility();
    }

    fn visible_tabs(&self) -> Range<usize> {
        let columns = usize::from(self.grid_size().cols);
        let count = ((columns.saturating_sub(self.brand_cells() + 3)) / TAB_CELLS)
            .max(1)
            .min(self.tabs.len());
        let first = self
            .active
            .saturating_sub(count - 1)
            .min(self.tabs.len() - count);
        first..first + count
    }

    fn brand_cells(&self) -> usize {
        if self.config.logo { BRAND_CELLS } else { 0 }
    }

    fn bar_buttons(&self) -> Vec<(BarButton, &'static str, usize)> {
        vec![
            (BarButton::NewTab, " + ", 3),
            (BarButton::Split, " Split ", 7),
            (BarButton::Search, " Search ", 8),
            (BarButton::Commands, " Cmds ", 6),
            (BarButton::Ssh, " SSH ", 5),
            (BarButton::Sessions, " Sessions ", 10),
        ]
    }

    fn text_row_snapshot(
        &self,
        text: &str,
        bg: Rgb,
        cols: usize,
        cursor_col: Option<usize>,
    ) -> Snapshot {
        let mut cells: Vec<CellSnap> = text
            .chars()
            .take(cols)
            .map(|ch| CellSnap {
                text: ch.to_string(),
                fg: self.config.theme.fg,
                bg,
                bold: false,
                italic: false,
                underline: false,
                wide_spacer: false,
                hyperlink: None,
                offset: 0,
            })
            .collect();
        while cells.len() < cols {
            cells.push(CellSnap {
                text: " ".to_string(),
                fg: self.config.theme.fg,
                bg,
                bold: false,
                italic: false,
                underline: false,
                wide_spacer: false,
                hyperlink: None,
                offset: 0,
            });
        }
        Snapshot {
            lines: vec![cells],
            row_ids: vec![0],
            row_gens: vec![0],
            cursor: cursor_col.map(|col| CursorPos {
                col: col.min(cols.saturating_sub(1)),
                row: 0,
            }),
            cols,
            rows: 1,
            history_size: 0,
            scroll_offset: 0,
        }
    }

    fn tab_bar(&self) -> Vec<CellSnap> {
        let columns = usize::from(self.grid_size().cols);
        let mut cells = Vec::with_capacity(columns);
        let mut label = |text: &str, bg| {
            cells.extend(text.chars().map(|ch| CellSnap {
                text: ch.to_string(),
                fg: self.config.theme.fg,
                bg,
                bold: false,
                italic: false,
                underline: false,
                wide_spacer: false,
                hyperlink: None,
                offset: 0,
            }));
        };
        label(&" ".repeat(self.brand_cells()), self.config.theme.bg);
        for index in self.visible_tabs() {
            let bg = if index == self.active {
                self.config.theme.tab_active_bg
            } else {
                self.config.theme.tab_inactive_bg
            };
            let number = self.tabs[index].id;
            let text = if number < 10_000 {
                format!(" {number:>4} ")
            } else {
                "  …   ".into()
            };
            label(&text, bg);
        }
        for (btn, text, _) in self.bar_buttons() {
            let bg = if btn == BarButton::NewTab {
                self.config.theme.tab_inactive_bg
            } else {
                self.config.theme.button_bg
            };
            label(text, bg);
        }
        cells.truncate(columns);
        cells
    }

    fn activate_bar_button(&mut self, btn: BarButton) {
        match btn {
            BarButton::NewTab => self.new_tab(),
            BarButton::Split => self.split_focused(true),
            BarButton::Search => self.open_search(),
            BarButton::Commands => {
                self.mode = Some(TopMode::Palette { selected: 0 });
                self.resize_tab_panes(self.active);
                self.refresh();
            }
            BarButton::Ssh => self.ssh_button(),
            BarButton::Sessions => {
                let size = self.grid_size();
                match std::env::current_exe().and_then(|exe| {
                    Session::spawn_with(&exe, &["--sessions"], size.cols, size.rows)
                }) {
                    Ok(session) => self.push_tab(session, size),
                    Err(error) => eprintln!("pibble: session manager: {error}"),
                }
            }
        }
    }

    fn open_search(&mut self) {
        self.mode = Some(TopMode::Search {
            query: String::new(),
            matches: Vec::new(),
            current: 0,
        });
        self.resize_tab_panes(self.active);
        self.refresh();
    }

    fn ssh_tab(&mut self, host: &str) {
        let size = self.grid_size();
        match self.spawn_persistent(Path::new("ssh"), &["--", host], size, None) {
            Ok(session) => self.push_tab(session, size),
            Err(error) => eprintln!("pibble: could not open SSH tab: {error}"),
        }
    }

    fn ssh_button(&mut self) {
        let config = Config::load();
        if !config.ssh_profiles.is_empty() {
            let size = self.grid_size();
            match std::env::current_exe()
                .and_then(|exe| self.spawn_persistent(&exe, &["--ssh-picker"], size, None))
            {
                Ok(session) => self.push_tab(session, size),
                Err(error) => eprintln!("pibble: could not open SSH picker: {error}"),
            }
        } else if let Some(host) = config.ssh_host {
            self.ssh_tab(&host);
        } else {
            self.mode = Some(TopMode::Prompt {
                kind: PromptKind::SshHost,
                text: String::new(),
            });
            self.resize_tab_panes(self.active);
            self.refresh();
        }
    }

    fn close_mode(&mut self) {
        self.mode = None;
        self.resize_tab_panes(self.active);
        self.refresh();
    }

    fn recompute_search(&mut self) {
        let Some(TopMode::Search {
            query,
            matches,
            current,
        }) = &mut self.mode
        else {
            return;
        };
        if query.is_empty() {
            matches.clear();
            *current = 0;
            return;
        }
        let text: Vec<char> = self.tabs[self.active]
            .focused_pane()
            .engine
            .all_text()
            .chars()
            .collect();
        let needle: Vec<char> = query.chars().collect();
        matches.clear();
        if needle.is_empty() || text.len() < needle.len() {
            return;
        }
        for start in 0..=text.len() - needle.len() {
            if text[start..start + needle.len()] == needle[..] {
                matches.push(start);
            }
        }
        if *current >= matches.len() {
            *current = 0;
        }
        self.jump_to_current();
    }

    fn jump_to_current(&mut self) {
        let Some(TopMode::Search {
            matches, current, ..
        }) = &self.mode
        else {
            return;
        };
        let Some(&offset) = matches.get(*current) else {
            return;
        };
        let tab_idx = self.active;
        let pane = &self.tabs[tab_idx].panes[self.tabs[tab_idx].focused];
        let (line, _) = pane.engine.position_of_offset(offset);
        let rows = pane.engine.rows();
        let total = pane.engine.total_lines();
        let history = pane.engine.history_size();
        let desired_top = line.saturating_sub(rows / 2);
        let scroll = total.saturating_sub(rows + desired_top).min(history);
        self.tabs[tab_idx].focused_pane_mut().scroll_offset = scroll;
    }

    fn search_step(&mut self, forward: bool) {
        let Some(TopMode::Search {
            matches, current, ..
        }) = &mut self.mode
        else {
            return;
        };
        if matches.is_empty() {
            return;
        }
        *current = if forward {
            (*current + 1) % matches.len()
        } else if *current == 0 {
            matches.len() - 1
        } else {
            *current - 1
        };
        self.jump_to_current();
        self.refresh();
    }

    fn activate_palette_item(&mut self, idx: usize, event_loop: &ActiveEventLoop) {
        self.mode = None;
        self.resize_tab_panes(self.active);
        match idx {
            0 => self.new_tab(),
            1 => self.close_tab(self.active, event_loop),
            2 => self.split_focused(true),
            3 => self.split_focused(false),
            4 => self.close_focused_pane(event_loop),
            5 => self.focus_direction(-1, 0),
            6 => self.focus_direction(1, 0),
            7 => self.focus_direction(0, -1),
            8 => self.focus_direction(0, 1),
            9 => self.open_search(),
            10 => self.ssh_button(),
            11 => self.copy(),
            12 => self.paste(),
            _ => {
                if let Some(lua) = &self.lua {
                    if let Some(name) = lua.names.get(idx - PALETTE_ITEMS.len()) {
                        let tab = &self.tabs[self.active];
                        if let Err(e) = lua.call(
                            name,
                            self.active,
                            self.tabs.len(),
                            tab.leaves()
                                .iter()
                                .position(|&i| i == tab.focused)
                                .unwrap_or(0),
                            tab.panes.len(),
                            &tab.title,
                        ) {
                            eprintln!("pibble: Lua action {name}: {e}");
                        }
                        self.apply_lua(event_loop);
                    }
                }
            }
        }
    }

    fn apply_lua(&mut self, event_loop: &ActiveEventLoop) {
        let Some(lua) = &self.lua else { return };
        for action in lua.pending.take() {
            if self.tabs.is_empty() {
                break;
            }
            match action {
                lua::Command::SelectTab(i) => {
                    if i < self.tabs.len() {
                        self.select_tab(i);
                    }
                }
                lua::Command::FocusPane(i) => {
                    if let Some(&pane) = self.tabs[self.active].leaves().get(i) {
                        self.focus_pane(self.active, pane);
                    }
                }
                lua::Command::Tab => self.new_tab(),
                lua::Command::Close => self.close_tab(self.active, event_loop),
                lua::Command::Split(vertical) => self.split_focused(!vertical),
                lua::Command::Type(text) => self.input(text.as_bytes()),
                lua::Command::Find(query) => {
                    self.mode = Some(TopMode::Search {
                        query,
                        matches: vec![],
                        current: 0,
                    });
                    self.resize_tab_panes(self.active);
                    self.recompute_search();
                    self.refresh();
                }
                lua::Command::Goto(back) => {
                    let pane = self.tabs[self.active].focused_pane_mut();
                    let history = pane.engine.history_size();
                    let anchor = if pane.scroll_offset == 0 {
                        pane.engine.caret_offset() as usize
                    } else {
                        pane.engine
                            .char_offset(history.saturating_sub(pane.scroll_offset), 0)
                    };
                    let target = if back {
                        pane.blocks.prev_prompt_before(anchor)
                    } else {
                        pane.blocks.next_prompt_after(anchor)
                    };
                    if let Some(offset) = target {
                        pane.scroll_offset =
                            history.saturating_sub(pane.engine.position_of_offset(offset).0);
                        self.refresh();
                    }
                }
            }
        }
    }

    fn handle_mode_key(&mut self, event: &KeyEvent, event_loop: &ActiveEventLoop) -> bool {
        let Some(mode) = self.mode.clone() else {
            return false;
        };
        match mode {
            TopMode::Prompt { kind: _, text } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.close_mode();
                }
                Key::Named(NamedKey::Enter) => {
                    let host = text.trim().to_string();
                    let valid = !host.is_empty()
                        && host.len() <= 255
                        && !host.starts_with('-')
                        && host.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@')
                        });
                    if valid {
                        self.mode = None;
                        self.resize_tab_panes(self.active);
                        self.ssh_tab(&host);
                    }
                }
                Key::Named(NamedKey::Backspace) => {
                    if let Some(TopMode::Prompt { text, .. }) = &mut self.mode {
                        text.pop();
                    }
                    self.refresh();
                }
                Key::Character(s) if !self.modifiers.control_key() && !self.modifiers.alt_key() => {
                    if let Some(TopMode::Prompt { text, .. }) = &mut self.mode {
                        text.push_str(s);
                    }
                    self.refresh();
                }
                _ => {}
            },
            TopMode::Search { .. } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => self.close_mode(),
                Key::Named(NamedKey::Enter) => {
                    self.search_step(!self.modifiers.shift_key());
                }
                Key::Named(NamedKey::ArrowDown) => self.search_step(true),
                Key::Named(NamedKey::ArrowUp) => self.search_step(false),
                Key::Named(NamedKey::Backspace) => {
                    if let Some(TopMode::Search { query, .. }) = &mut self.mode {
                        query.pop();
                    }
                    self.recompute_search();
                    self.refresh();
                }
                Key::Character(s) if !self.modifiers.control_key() && !self.modifiers.alt_key() => {
                    if let Some(TopMode::Search { query, .. }) = &mut self.mode {
                        query.push_str(s);
                    }
                    self.recompute_search();
                    self.refresh();
                }
                _ => {}
            },
            TopMode::Palette { selected } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => self.close_mode(),
                Key::Named(NamedKey::Enter) => {
                    self.activate_palette_item(selected, event_loop);
                }
                Key::Named(NamedKey::ArrowDown) => {
                    if let Some(TopMode::Palette { selected }) = &mut self.mode {
                        *selected = (*selected + 1) % self.palette.len();
                    }
                    self.refresh();
                }
                Key::Named(NamedKey::ArrowUp) => {
                    if let Some(TopMode::Palette { selected }) = &mut self.mode {
                        *selected = if *selected == 0 {
                            self.palette.len() - 1
                        } else {
                            *selected - 1
                        };
                    }
                    self.refresh();
                }
                Key::Character(s) if !self.modifiers.control_key() && !self.modifiers.alt_key() => {
                    if let Some(first) = s.chars().next() {
                        let lower = first.to_ascii_lowercase();
                        if let Some(pos) = self
                            .palette
                            .iter()
                            .position(|item| item.to_ascii_lowercase().starts_with(lower))
                        {
                            if let Some(TopMode::Palette { selected }) = &mut self.mode {
                                *selected = pos;
                            }
                            self.refresh();
                        }
                    }
                }
                _ => {}
            },
        }
        true
    }

    fn click_tab_bar(&mut self) -> bool {
        let Some(position) = self.pointer else {
            return false;
        };
        let scale = self
            .renderer
            .as_ref()
            .expect("window initialized")
            .window
            .scale_factor();
        let pad = f64::from(renderer::font_px(scale));
        let (w, h) = renderer::cell_size(&self.font, scale);
        if position.y >= pad + f64::from(h) {
            return false;
        }
        if position.x >= pad && position.y >= pad {
            let column = ((position.x - pad) / f64::from(w)).floor() as usize;
            let tabs = self.visible_tabs();
            let Some(column) = column.checked_sub(self.brand_cells()) else {
                return true;
            };
            let slot = column / TAB_CELLS;
            if slot < tabs.len() {
                self.select_tab(tabs.start + slot);
            } else {
                let mut start = tabs.len() * TAB_CELLS;
                for (btn, _, width) in self.bar_buttons() {
                    if column >= start && column < start + width {
                        // Keep pointer and accessibility activation on the same action path.
                        // This prevents a button from being painted and exposed to ATs while
                        // only one input route actually performs its action.
                        self.activate_bar_button(btn);
                        break;
                    }
                    start += width;
                }
            }
        }
        true
    }

    fn update_accessibility(&mut self) {
        let visible = self.visible_tabs();
        let (rects, _) = self.pane_layout(self.active);
        let cols_grid = usize::from(self.grid_size().cols);
        let bar_buttons = self.bar_buttons();
        // Hyperlink runs per pane, built before the adapter borrow so the
        // closure below only reads them. Node ids live in the same base
        // range as the pane's text rows, offset by 0x8000.
        let mut pane_links: Vec<(NodeId, Vec<(NodeId, Node)>)> = Vec::new();
        let mut link_map: std::collections::HashMap<u64, String> = std::collections::HashMap::new();
        {
            let Some(renderer) = self.renderer.as_ref() else {
                return;
            };
            let scale = renderer.window.scale_factor();
            let (cell_w, cell_h) = renderer::cell_size(&self.font, scale);
            for &(pane_idx, rx, ry, _rw, _rh) in &rects {
                let pane = &self.tabs[self.active].panes[pane_idx];
                let snapshot = pane.engine.snapshot(pane.scroll_offset);
                let base = (u64::from(self.tabs[self.active].id) << 32)
                    | ((pane.id & 0xffff) << 12);
                let mut links: Vec<(NodeId, Node)> = Vec::new();
                let mut counter: u64 = 0;
                for (row_idx, row) in snapshot.lines.iter().enumerate() {
                    let mut run_start: Option<(usize, String)> = None;
                    let flush = |links: &mut Vec<(NodeId, Node)>,
                                 counter: &mut u64,
                                 start_col: usize,
                                 end_col: usize,
                                 uri: &str,
                                 row_idx: usize,
                                 row: &[pibble::terminal::CellSnap],
                                 link_map: &mut std::collections::HashMap<u64, String>| {
                        let id = NodeId(base | 0x8000 | (*counter & 0xfff));
                        *counter += 1;
                        let label: String = row[start_col..end_col].iter().map(|c| c.text.as_str()).collect();
                        let mut node = Node::new(Role::Link);
                        node.set_label(label);
                        node.set_bounds(Rect::new(
                            (rx + start_col as f32 * cell_w).into(),
                            (ry + row_idx as f32 * cell_h).into(),
                            (rx + end_col as f32 * cell_w).into(),
                            (ry + (row_idx + 1) as f32 * cell_h).into(),
                        ));
                        node.add_action(Action::Click);
                        link_map.insert(id.0, uri.to_string());
                        links.push((id, node));
                    };
                    for (col, cell) in row.iter().enumerate() {
                        match (&run_start, &cell.hyperlink) {
                            (Some((_, uri)), Some(cell_uri)) if uri == cell_uri => {}
                            (Some((start, uri)), _) => {
                                flush(&mut links, &mut counter, *start, col, uri, row_idx, row, &mut link_map);
                                run_start = cell.hyperlink.clone().map(|u| (col, u));
                            }
                            (None, Some(_)) => {
                                run_start = cell.hyperlink.clone().map(|u| (col, u));
                            }
                            (None, None) => {}
                        }
                    }
                    if let Some((start, uri)) = &run_start {
                        flush(&mut links, &mut counter, *start, row.len(), uri, row_idx, row, &mut link_map);
                    }
                }
                pane_links.push((NodeId(base), links));
            }
        }
        self.link_targets = link_map;
        let brand_cells = self.brand_cells();
        let Some(adapter) = self.access.as_mut() else {
            return;
        };
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let scale = renderer.window.scale_factor();
        let pad = renderer::font_px(scale);
        let (cell_w, cell_h) = renderer::cell_size(&self.font, scale);
        adapter.update_if_active(|| {
            let mut nodes: Vec<(NodeId, Node)> = Vec::new();
            let mut root = Node::new(Role::Window);
            root.set_label(TITLE);
            let mut root_children = vec![TAB_LIST];
            let tab_bounds = |start: usize, width: usize| {
                Rect::new(
                    (pad + start as f32 * cell_w).into(),
                    pad.into(),
                    (pad + (start + width) as f32 * cell_w).into(),
                    (pad + cell_h).into(),
                )
            };
            let mut tab_list = Node::new(Role::TabList);
            let mut tab_children = Vec::new();
            for (index, tab) in self.tabs.iter().enumerate() {
                let mut node = Node::new(Role::Tab);
                let name = if tab.title.is_empty() {
                    format!("Tab {}", tab.id)
                } else {
                    tab.title.clone()
                };
                node.set_label(name);
                node.set_selected(index == self.active);
                node.add_action(Action::Click);
                if visible.contains(&index) {
                    node.set_bounds(tab_bounds(
                        brand_cells + (index - visible.start) * TAB_CELLS,
                        TAB_CELLS,
                    ));
                }
                tab_children.push(tab.node_id());
                nodes.push((tab.node_id(), node));
            }
            let cols = cols_grid;
            let mut btn_start = brand_cells + visible.len() * TAB_CELLS;
            for &(btn, _label, width) in &bar_buttons {
                if btn_start >= cols {
                    break;
                }
                let (id, a11y_label) = match btn {
                    BarButton::NewTab => (NEW_TAB, "New tab"),
                    BarButton::Split => (BTN_SPLIT, "Split pane"),
                    BarButton::Search => (BTN_SEARCH, "Search"),
                    BarButton::Commands => (BTN_COMMANDS, "Command list"),
                    BarButton::Ssh => (BTN_SSH, "SSH"),
                    BarButton::Sessions => (BTN_SESSIONS, "Tmux sessions"),
                };
                let mut node = Node::new(Role::Button);
                node.set_label(a11y_label);
                node.set_bounds(tab_bounds(btn_start, width));
                node.add_action(Action::Click);
                nodes.push((id, node));
                tab_children.push(id);
                btn_start += width;
            }
            tab_list.set_children(tab_children);
            nodes.push((TAB_LIST, tab_list));
            let mut mode_node: Option<NodeId> = None;
            match &self.mode {
                Some(TopMode::Prompt { kind, text }) => {
                    let label = match kind {
                        PromptKind::SshHost => "SSH host",
                    };
                    let mut node = Node::new(Role::TextInput);
                    node.set_label(label);
                    node.set_value(text.clone());
                    node.set_bounds(Rect::new(
                        pad.into(),
                        (pad + cell_h).into(),
                        (pad + cols as f32 * cell_w).into(),
                        (pad + 2.0 * cell_h).into(),
                    ));
                    nodes.push((MODE_BOX, node));
                    root_children.insert(1, MODE_BOX);
                    mode_node = Some(MODE_BOX);
                }
                Some(TopMode::Search { query, .. }) => {
                    let mut node = Node::new(Role::TextInput);
                    node.set_label("Search");
                    node.set_value(query.clone());
                    node.set_bounds(Rect::new(
                        pad.into(),
                        (pad + cell_h).into(),
                        (pad + cols as f32 * cell_w).into(),
                        (pad + 2.0 * cell_h).into(),
                    ));
                    nodes.push((MODE_BOX, node));
                    root_children.insert(1, MODE_BOX);
                    mode_node = Some(MODE_BOX);
                }
                Some(TopMode::Palette { selected }) => {
                    let mut list = Node::new(Role::ListBox);
                    list.set_label("Commands");
                    list.set_bounds(Rect::new(
                        pad.into(),
                        (pad + cell_h).into(),
                        (pad + cols as f32 * cell_w).into(),
                        (pad + cell_h * (1.0 + self.palette.len() as f32)).into(),
                    ));
                    let mut opts = Vec::new();
                    for (i, item) in self.palette.iter().enumerate() {
                        let id = NodeId(PALETTE_BASE + i as u64);
                        let mut opt = Node::new(Role::ListItem);
                        opt.set_label(item.as_str());
                        opt.set_selected(i == *selected);
                        opt.add_action(Action::Click);
                        opt.set_bounds(Rect::new(
                            pad.into(),
                            (pad + cell_h * (1.0 + i as f32)).into(),
                            (pad + cols as f32 * cell_w).into(),
                            (pad + cell_h * (2.0 + i as f32)).into(),
                        ));
                        nodes.push((id, opt));
                        opts.push(id);
                    }
                    list.set_children(opts);
                    nodes.push((PALETTE_LIST, list));
                    root_children.insert(1, PALETTE_LIST);
                    mode_node = Some(PALETTE_LIST);
                }
                None => {}
            }

            // One Terminal node per visible pane, each with its own text
            // runs, selection, caret, and pane-offset bounds — the same
            // AT-SPI surface the GSK app exposes per terminal widget.
            let focused = self.tabs[self.active].focused;
            let mut focus_node = None;
            for (order, &(pane_idx, rx, ry, _rw, _rh)) in rects.iter().enumerate() {
                let pane = &self.tabs[self.active].panes[pane_idx];
                let snapshot = pane.engine.snapshot(pane.scroll_offset);
                let base =
                    (u64::from(self.tabs[self.active].id) << 32) | ((pane.id & 0xffff) << 12);
                let terminal_id = NodeId(base);
                let mut terminal = Node::new(Role::Terminal);
                terminal.set_label(format!(
                    "Terminal pane {} of {}, tab {} of {}",
                    order + 1,
                    rects.len(),
                    self.active + 1,
                    self.tabs.len()
                ));
                let mut children = Vec::with_capacity(snapshot.rows);
                let (mut anchor, mut focus) = (None, None);
                let mut caret = None;
                for (index, &line) in snapshot.row_ids.iter().enumerate() {
                    let id = NodeId(base | (index as u64 + 1));
                    let mut run = Node::new(Role::TextRun);
                    let mut text = pane.engine.line_text(line);
                    if index + 1 < snapshot.rows {
                        text.push('\n');
                    }
                    run.set_character_lengths(
                        text.chars().map(|c| c.len_utf8() as u8).collect::<Vec<_>>(),
                    );
                    let mut in_word = false;
                    let mut word_starts = Vec::new();
                    for (index, ch) in text.chars().enumerate() {
                        let word = !ch.is_whitespace();
                        if word && !in_word {
                            if let Ok(start) = u8::try_from(index) {
                                word_starts.push(start);
                            }
                        }
                        in_word = word;
                    }
                    run.set_word_starts(word_starts);
                    let row_y = ry + index as f32 * cell_h;
                    run.set_text_direction(TextDirection::LeftToRight);
                    run.set_bounds(Rect::new(
                        rx.into(),
                        row_y.into(),
                        (rx + snapshot.cols as f32 * cell_w).into(),
                        (row_y + cell_h).into(),
                    ));
                    let count = text.chars().count();
                    let logical_len = pane.engine.line_char_len(line);
                    let mut positions = Vec::with_capacity(count);
                    let mut widths = Vec::with_capacity(count);
                    for (col, cell) in snapshot.lines[index].iter().enumerate() {
                        let wide = snapshot.lines[index]
                            .get(col + 1)
                            .is_some_and(|next| next.wide_spacer);
                        for (part, _) in cell.text.chars().enumerate() {
                            if positions.len() >= logical_len {
                                break;
                            }
                            positions.push(col as f32 * cell_w);
                            widths.push(if part != 0 {
                                0.0
                            } else if wide {
                                2.0 * cell_w
                            } else {
                                cell_w
                            });
                        }
                    }
                    if positions.len() < count {
                        positions.push(
                            positions
                                .last()
                                .zip(widths.last())
                                .map_or(0.0, |(x, w)| x + w),
                        );
                        widths.push(0.0);
                    }
                    if positions.len() == count {
                        run.set_character_positions(positions);
                        run.set_character_widths(widths);
                    }
                    run.set_value(text);
                    if let (Some((a, b)), Some(first)) =
                        (pane.selection, snapshot.lines[index].first())
                    {
                        let position = |offset: usize| {
                            let character_index = offset.checked_sub(first.offset)?;
                            (character_index <= logical_len).then_some(TextPosition {
                                node: id,
                                character_index,
                            })
                        };
                        anchor = anchor.or_else(|| position(a));
                        focus = focus.or_else(|| position(b));
                    }
                    if let Some(cursor) = snapshot.cursor.filter(|c| c.row == index) {
                        let character_index = snapshot.lines[index]
                            .iter()
                            .take(cursor.col)
                            .map(|cell| cell.text.chars().count())
                            .sum::<usize>()
                            .min(logical_len);
                        caret = Some(TextPosition {
                            node: id,
                            character_index,
                        });
                    }
                    nodes.push((id, run));
                    children.push(id);
                }
                if let (Some(anchor), Some(focus)) = (anchor, focus) {
                    terminal.set_text_selection(TextSelection { anchor, focus });
                } else if let Some(caret) = caret {
                    terminal.set_text_selection(TextSelection {
                        anchor: caret,
                        focus: caret,
                    });
                }
                for (image_index, graphic) in pane.engine.graphics(pane.scroll_offset).into_iter().enumerate() {
                    let image_id = NodeId(base | (2048 + image_index as u64));
                    let mut image = Node::new(Role::Image);
                    image.set_label(format!("Sixel image, {} by {} pixels", graphic.image.width, graphic.image.height));
                    let x = rx + graphic.col as f32 * cell_w;
                    let y = ry + graphic.row as f32 * cell_h;
                    let w = graphic.image.width as f32 * cell_w / f32::from(graphic.cell_width);
                    let h = graphic.image.height as f32 * cell_h / f32::from(graphic.cell_height);
                    let left = x.max(rx);
                    let top = y.max(ry);
                    let right = (x + w).min(rx + snapshot.cols as f32 * cell_w);
                    let bottom = (y + h).min(ry + snapshot.rows as f32 * cell_h);
                    if right > left && bottom > top {
                        image.set_bounds(Rect::new(left.into(), top.into(), right.into(), bottom.into()));
                        nodes.push((image_id, image));
                        children.push(image_id);
                    }
                }
                terminal.set_children(children);
                nodes.push((terminal_id, terminal));
                root_children.push(terminal_id);
                let eff_scroll_info = if pane.session.tmux_name.is_some() {
                    (pane.tmux_hist > 0).then_some((pane.tmux_hist, pane.tmux_scroll))
                } else if snapshot.history_size > 0 {
                    Some((snapshot.history_size, snapshot.scroll_offset))
                } else {
                    None
                };
                if let Some((eh, es)) = eff_scroll_info {
                    let (track, _thumb) = renderer::scrollbar_rects(
                        rx,
                        ry,
                        snapshot.cols,
                        snapshot.rows,
                        eh,
                        es,
                        cell_w,
                        cell_h,
                    );
                    let mut sb = Node::new(Role::ScrollBar);
                    sb.set_bounds(Rect::new(
                        track.0.into(),
                        track.1.into(),
                        (track.0 + track.2).into(),
                        (track.1 + track.3).into(),
                    ));
                    let total = (snapshot.rows + eh) as f64;
                    sb.set_numeric_value((eh - es) as f64 / total * 100.0);
                    sb.set_min_numeric_value(0.0);
                    sb.set_max_numeric_value(100.0);
                    sb.set_orientation(accesskit::Orientation::Vertical);
                    let sb_id = NodeId(base | 0x9000);
                    nodes.push((sb_id, sb));
                    root_children.push(sb_id);
                }
                if pane_idx == focused {
                    focus_node = Some(terminal_id);
                }
            }
            for (_, links) in &pane_links {
                for (link_id, node) in links {
                    nodes.push((*link_id, node.clone()));
                    root_children.push(*link_id);
                }
            }
            let mut status = Node::new(Role::Label);
            status.set_live(accesskit::Live::Polite);
            status.set_live_atomic();
            let tab = &self.tabs[self.active];
            let number = tab
                .leaves()
                .iter()
                .position(|&i| i == tab.focused)
                .unwrap_or(0)
                + 1;
            status.set_label(format!(
                "Pane {number} of {}, tab {} of {}",
                tab.panes.len(),
                self.active + 1,
                self.tabs.len()
            ));
            let status_id = NodeId(99_999);
            nodes.push((status_id, status));
            root_children.push(status_id);
            root.set_children(root_children);
            nodes.push((ROOT, root));
            TreeUpdate {
                nodes,
                tree: Some(Tree::new(ROOT)),
                tree_id: TreeId::ROOT,
                focus: mode_node.or(focus_node).unwrap_or(NEW_TAB),
            }
        });
    }

    fn write(&self, bytes: &[u8]) {
        self.tabs[self.active].focused_pane().session.write(bytes);
    }

    fn input(&mut self, bytes: &[u8]) {
        self.write(bytes);
        if self.tabs[self.active].focused_pane().scroll_offset != 0 {
            self.tabs[self.active].focused_pane_mut().scroll_offset = 0;
            self.refresh();
        }
    }

    fn tmux_query_pane(name: &str) -> Option<(usize, usize, bool)> {
        use std::io::Read;
        use std::process::Stdio;
        let mut child = std::process::Command::new("tmux")
            .args([
                "display-message",
                "-p",
                "-t",
                name,
                "#{history_size} #{scroll_position} #{pane_in_mode}",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        loop {
            match child.try_wait().ok()? {
                Some(_) => break,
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
        let mut out = String::new();
        child.stdout.take()?.read_to_string(&mut out).ok()?;
        let toks: Vec<&str> = out.split_whitespace().collect();
        let hist: usize = toks.first()?.parse().ok()?;
        let (scroll, in_mode) = match toks.as_slice() {
            [_, s, m] => (s.parse().unwrap_or(0), *m == "1"),
            [_, m] => (0, *m == "1"),
            _ => (0, false),
        };
        Some((hist, scroll, in_mode))
    }

    fn tmux_run(args: &[String]) {
        let _ = std::process::Command::new("tmux")
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    /// Scroll a tmux-backed pane to an absolute copy-mode scroll position
    /// (0 = live bottom), entering copy mode when needed and leaving it
    /// again when the target is the bottom.
    fn tmux_scroll_to(&mut self, pane_idx: usize, target: usize) {
        let tab_idx = self.active;
        let (name, in_mode, current) = {
            let pane = &self.tabs[tab_idx].panes[pane_idx];
            let Some(name) = pane.session.tmux_name.clone() else {
                return;
            };
            (name, pane.tmux_in_mode, pane.tmux_scroll)
        };
        let target = target.min(self.tabs[tab_idx].panes[pane_idx].tmux_hist);
        let mut args: Vec<String> = Vec::new();
        if !in_mode {
            args.extend(["copy-mode".to_string(), "-t".to_string(), name.clone(), ";".to_string()]);
        }
        let delta = target as i64 - current as i64;
        let key = if delta > 0 { "scroll-up" } else { "scroll-down" };
        for _ in 0..delta.unsigned_abs().min(500) {
            args.extend([
                "send-keys".to_string(),
                "-t".to_string(),
                name.clone(),
                "-X".to_string(),
                key.to_string(),
                ";".to_string(),
            ]);
        }
        if args.last().is_some_and(|a| a == ";") {
            args.pop();
        }
        if !args.is_empty() {
            Self::tmux_run(&args);
        }
        if target == 0 && delta < 0 {
            Self::tmux_run(&[
                "send-keys".to_string(),
                "-t".to_string(),
                name.clone(),
                "Escape".to_string(),
            ]);
            self.tabs[tab_idx].panes[pane_idx].tmux_in_mode = false;
        } else {
            self.tabs[tab_idx].panes[pane_idx].tmux_in_mode = in_mode || target > 0 || delta != 0;
        }
        self.tabs[tab_idx].panes[pane_idx].tmux_scroll = target;
        self.tabs[tab_idx].panes[pane_idx].tmux_last_query = std::time::Instant::now();
        self.refresh();
    }

    fn tmux_exit_copy_mode(&mut self, pane_idx: usize) {
        let tab_idx = self.active;
        let Some(name) = self.tabs[tab_idx].panes[pane_idx].session.tmux_name.clone() else {
            return;
        };
        if !self.tabs[tab_idx].panes[pane_idx].tmux_in_mode {
            return;
        }
        Self::tmux_run(&[
            "send-keys".to_string(),
            "-t".to_string(),
            name,
            "Escape".to_string(),
        ]);
        self.tabs[tab_idx].panes[pane_idx].tmux_in_mode = false;
        self.tabs[tab_idx].panes[pane_idx].tmux_scroll = 0;
    }

    fn tmux_page_scroll(&mut self, pane_idx: usize, up: bool) {
        let tab_idx = self.active;
        let (name, in_mode) = {
            let pane = &self.tabs[tab_idx].panes[pane_idx];
            let Some(name) = pane.session.tmux_name.clone() else {
                return;
            };
            (name, pane.tmux_in_mode)
        };
        let mut args: Vec<String> = Vec::new();
        if !in_mode {
            args.extend(["copy-mode".to_string(), "-t".to_string(), name.clone(), ";".to_string()]);
        }
        args.extend([
            "send-keys".to_string(),
            "-t".into(),
            name,
            if up { "PageUp".to_string() } else { "PageDown".to_string() },
        ]);
        Self::tmux_run(&args);
        self.tabs[tab_idx].panes[pane_idx].tmux_in_mode = true;
        self.refresh();
    }

    fn scroll(&mut self, delta: isize) {
        let pane_idx = self.tabs[self.active].focused;
        if self.tabs[self.active].panes[pane_idx].session.tmux_name.is_some() {
            let pane = &self.tabs[self.active].panes[pane_idx];
            let target = (pane.tmux_scroll as isize + delta)
                .clamp(0, pane.tmux_hist as isize) as usize;
            self.tmux_scroll_to(pane_idx, target);
            return;
        }
        let next = self.tabs[self.active]
            .focused_pane()
            .scroll_offset
            .saturating_add_signed(delta)
            .min(self.tabs[self.active].focused_pane().engine.history_size());
        if next != self.tabs[self.active].focused_pane().scroll_offset {
            self.tabs[self.active].focused_pane_mut().scroll_offset = next;
            self.refresh();
        }
    }

    fn pane_at(&self, x: f64, y: f64) -> Option<usize> {
        let (rects, _) = self.pane_layout(self.active);
        rects
            .iter()
            .find(|(_, rx, ry, rw, rh)| {
                x >= *rx as f64
                    && x < (*rx + *rw) as f64
                    && y >= *ry as f64
                    && y < (*ry + *rh) as f64
            })
            .map(|(idx, ..)| *idx)
    }

    fn pointer_cell(&self, nearest_edge: bool) -> Option<(usize, usize)> {
        let p = self.pointer?;
        let (rects, _) = self.pane_layout(self.active);
        let focused = self.tabs[self.active].focused;
        let (_, rx, ry, _, _) = *rects.iter().find(|(i, ..)| *i == focused)?;
        let window = &self.renderer.as_ref()?.window;
        let scale = window.scale_factor();
        let (w, h) = renderer::cell_size(&self.font, scale);
        let x = (p.x - f64::from(rx)) / f64::from(w);
        let col = if nearest_edge { x.round() } else { x.floor() } as usize;
        let row = ((p.y - f64::from(ry)) / f64::from(h)).floor() as usize;
        Some((
            col,
            row.min(
                self.tabs[self.active]
                    .focused_pane()
                    .engine
                    .rows()
                    .saturating_sub(1),
            ),
        ))
    }

    fn pointer_offset(&self) -> Option<usize> {
        let (col, row) = self.pointer_cell(true)?;
        let top = self.tabs[self.active]
            .focused_pane()
            .engine
            .total_lines()
            .saturating_sub(
                self.tabs[self.active].focused_pane().engine.rows()
                    + self.tabs[self.active].focused_pane().scroll_offset,
            );
        Some(self.tabs[self.active].focused_pane().engine.char_offset(
            top + row,
            col.min(self.tabs[self.active].focused_pane().engine.columns()),
        ))
    }

    fn report_mouse(&self, button: u32, release: bool) {
        if let Some((col, row)) = self.pointer_cell(false) {
            let col = col.min(
                self.tabs[self.active]
                    .focused_pane()
                    .engine
                    .columns()
                    .saturating_sub(1),
            ) + 1;
            self.write(&mouse_report(
                button,
                col as i32,
                row as i32 + 1,
                self.tabs[self.active].focused_pane().engine.sgr_mouse(),
                release,
            ));
        }
    }

    fn open_hyperlink_at_pointer(&mut self) -> bool {
        let Some((col, row)) = self.pointer_cell(false) else {
            return false;
        };
        let pane = self.tabs[self.active].focused_pane();
        let Some(uri) = pane
            .engine
            .snapshot(pane.scroll_offset)
            .lines
            .get(row)
            .and_then(|line| line.get(col))
            .and_then(|cell| cell.hyperlink.clone())
        else {
            return false;
        };
        open_hyperlink(&uri);
        true
    }

    fn copy(&mut self) {
        let Some((start, end)) = self.tabs[self.active].focused_pane().selection else {
            return;
        };
        let text: String = self.tabs[self.active]
            .focused_pane()
            .engine
            .all_text()
            .chars()
            .skip(start.min(end))
            .take(start.abs_diff(end))
            .collect();
        if !text.is_empty() {
            if let Some(clipboard) = self.clipboard.as_mut() {
                if let Err(error) = clipboard.set_text(text) {
                    eprintln!("pibble: copying to the clipboard failed: {error}");
                }
            }
        }
    }

    fn paste(&mut self) {
        let Some(clipboard) = self.clipboard.as_mut() else {
            return;
        };
        if let Ok(text) = clipboard.get_text() {
            if self.tabs[self.active]
                .focused_pane()
                .engine
                .bracketed_paste()
            {
                // Escape sequences in clipboard data must not end bracketed paste early.
                self.input(format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).as_bytes());
            } else {
                self.input(text.as_bytes());
            }
        }
    }

    fn handle_output(&mut self, tab_idx: usize, pane_idx: usize, bytes: &[u8]) -> bool {
        // Output can evict lines or replace text under an existing selection.
        if tab_idx == self.active && pane_idx == self.tabs[tab_idx].focused {
            self.dragging = false;
        }
        let size = {
            let scale = self
                .renderer
                .as_ref()
                .expect("window initialized")
                .window
                .scale_factor();
            let (cell_w, cell_h) = renderer::cell_size(&self.font, scale);
            let pane = &self.tabs[tab_idx].panes[pane_idx];
            TextAreaSize {
                cols: pane.engine.columns() as u16,
                rows: pane.engine.rows() as u16,
                cell_width_px: cell_w as u16,
                cell_height_px: cell_h as u16,
            }
        };
        let tab = &mut self.tabs[tab_idx];
        let pane = &mut tab.panes[pane_idx];
        let mut title_changed = false;
        let history_before = pane.engine.history_size();
        pane.selection = None;
        for event in pane.engine.feed(bytes) {
            match event {
                EngineEvent::SemanticMarker {
                    kind,
                    exit_code,
                    offset,
                } => pane.blocks.on_marker(kind, exit_code, offset),
                EngineEvent::PtyWrite(bytes) => {
                    pane.session.write(&bytes);
                }
                EngineEvent::ClipboardStore { kind, text } if self.config.clipboard_from_apps => {
                    if let Some(clipboard) = self.clipboard.as_mut() {
                        let _ = clipboard.set().clipboard(clipboard_kind(kind)).text(text);
                    }
                }
                EngineEvent::ClipboardLoad { kind, format } if self.config.clipboard_from_apps => {
                    if let Some(text) = self.clipboard.as_mut().and_then(|clipboard| {
                        clipboard.get().clipboard(clipboard_kind(kind)).text().ok()
                    }) {
                        pane.session.write(format.call(&text).as_bytes());
                    }
                }
                EngineEvent::Title(title) => {
                    tab.title = title;
                    title_changed = true;
                }
                EngineEvent::ResetTitle => {
                    tab.title.clear();
                    title_changed = true;
                }
                EngineEvent::ColorRequest { index, format } => {
                    let rgb = match index {
                        256 => self.config.theme.fg,
                        257 => self.config.theme.bg,
                        258 => self.config.theme.cursor,
                        _ => resolve_color(Color::Indexed(index.min(255) as u8)),
                    };
                    pane.session.write(format.call(rgb).as_bytes());
                }
                EngineEvent::TextAreaSizeRequest { format } => {
                    pane.session.write(format.call(size).as_bytes());
                }
                _ => {}
            }
        }
        if pane.scroll_offset != 0 {
            pane.scroll_offset = pane
                .scroll_offset
                .saturating_add(pane.engine.history_size().saturating_sub(history_before))
                .min(pane.engine.history_size());
        }
        if let Some(benchmark) = &mut self.latency {
            benchmark.observe(&pane.engine.all_text());
        }
        title_changed
    }
}

impl ApplicationHandler<Event> for App<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.renderer.is_none() {
            if let Err(error) = self.start(event_loop) {
                self.error = Some(error);
                event_loop.exit();
            } else {
                self.apply_lua(event_loop);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.last_config_check.elapsed() >= Duration::from_millis(250) {
            self.last_config_check = Instant::now();
            let text = Config::config_path().and_then(|p| std::fs::read_to_string(p).ok());
            if text != self.config_text {
                self.config_text = text.clone();
                let next = text.as_deref().map(Config::parse).unwrap_or_default();
                if next.theme != self.config.theme || next.logo != self.config.logo {
                    self.config.theme = next.theme;
                    self.config.logo = next.logo;
                    self.refresh();
                }
            }
        }
        if self
            .latency
            .as_ref()
            .is_some_and(latency::Benchmark::timed_out)
        {
            self.error =
                Some("latency benchmark timed out waiting for PTY output or presentation".into());
            event_loop.exit();
            return;
        }
        if self.smoke_test && Instant::now() >= self.smoke_deadline {
            self.error = Some("smoke test timed out before presenting PTY output".into());
            event_loop.exit();
            return;
        }

        if self.tabs.is_empty() {
            return;
        }
        let mut changed = false;
        let mut title_changed = false;
        let mut tab_idx = 0;
        while tab_idx < self.tabs.len() {
            let mut exited_pane: Option<usize> = None;
            for pane_idx in 0..self.tabs[tab_idx].panes.len() {
                if self.tabs[tab_idx].panes[pane_idx].session.tmux_name.is_some()
                    && self.tabs[tab_idx].panes[pane_idx].tmux_last_query.elapsed()
                        >= std::time::Duration::from_millis(250)
                {
                    let name = self.tabs[tab_idx].panes[pane_idx]
                        .session
                        .tmux_name
                        .clone()
                        .unwrap();
                    if let Some((hist, scroll, in_mode)) = Self::tmux_query_pane(&name) {
                        let pane = &mut self.tabs[tab_idx].panes[pane_idx];
                        pane.tmux_hist = hist;
                        pane.tmux_scroll = scroll;
                        pane.tmux_in_mode = in_mode;
                    }
                    self.tabs[tab_idx].panes[pane_idx].tmux_last_query =
                        std::time::Instant::now();
                }
                let mut pane_exited = false;
                // Bound work per pane so heavy output cannot starve input.
                for _ in 0..16 {
                    match self.tabs[tab_idx].panes[pane_idx].session.events.try_recv() {
                        Ok(SessionEvent::Data(bytes)) => {
                            let is_focused = pane_idx == self.tabs[tab_idx].focused;
                            let title = self.handle_output(tab_idx, pane_idx, &bytes);
                            changed |= tab_idx == self.active || title;
                            title_changed |= tab_idx == self.active && is_focused && title;
                        }
                        Ok(SessionEvent::Exited(_)) if !self.smoke_test => {
                            if self.latency.is_some() {
                                self.error = Some(
                                    "latency echo process exited before completing the benchmark"
                                        .into(),
                                );
                                event_loop.exit();
                                return;
                            }
                            pane_exited = true;
                            break;
                        }
                        Ok(SessionEvent::Exited(_)) => break,
                        Err(_) => break,
                    }
                }
                if pane_exited {
                    exited_pane = Some(pane_idx);
                    break;
                }
            }
            if let Some(pane_idx) = exited_pane {
                if self.tabs[tab_idx].panes.len() == 1 {
                    self.close_tab(tab_idx, event_loop);
                } else {
                    self.close_pane_at(tab_idx, pane_idx);
                }
            } else {
                tab_idx += 1;
            }
        }
        if self.tabs.is_empty() {
            return;
        }
        if title_changed {
            self.update_title();
        }
        if changed {
            self.refresh();
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(8),
        ));
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Event) {
        if self.tabs.is_empty() {
            return;
        }
        match event.window_event {
            AccessEvent::InitialTreeRequested => self.update_accessibility(),
            AccessEvent::ActionRequested(request) if request.action == Action::Click => {
                let button = match request.target_node {
                    NEW_TAB => Some(BarButton::NewTab),
                    BTN_SPLIT => Some(BarButton::Split),
                    BTN_SEARCH => Some(BarButton::Search),
                    BTN_COMMANDS => Some(BarButton::Commands),
                    BTN_SSH => Some(BarButton::Ssh),
                    BTN_SESSIONS => Some(BarButton::Sessions),
                    _ => None,
                };
                if let Some(button) = button {
                    self.activate_bar_button(button);
                } else if let Some(uri) = self.link_targets.get(&request.target_node.0).cloned() {
                    open_hyperlink(&uri);
                } else if request.target_node.0 >= PALETTE_BASE
                    && request.target_node.0 < PALETTE_BASE + self.palette.len() as u64
                {
                    let idx = (request.target_node.0 - PALETTE_BASE) as usize;
                    self.activate_palette_item(idx, event_loop);
                } else if let Some(index) = self
                    .tabs
                    .iter()
                    .position(|tab| tab.node_id() == request.target_node)
                {
                    self.select_tab(index);
                }
            }
            _ => {}
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        if self.tabs.is_empty() || id != renderer.window.id() {
            return;
        }
        if self.latency.is_some()
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::Ime(_)
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
            )
        {
            return;
        }
        if let Some(adapter) = self.access.as_mut() {
            adapter.process_event(&renderer.window, &event);
        }
        match event {
            WindowEvent::CloseRequested => {
                if self
                    .latency
                    .as_ref()
                    .is_some_and(|benchmark| !benchmark.finished())
                {
                    self.error = Some("latency benchmark cancelled before completion".into());
                }
                event_loop.exit();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                for tab_idx in 0..self.tabs.len() {
                    self.resize_tab_panes(tab_idx);
                }
                self.refresh();
            }
            WindowEvent::ModifiersChanged(value) => self.modifiers = value.state(),
            WindowEvent::Ime(Ime::Preedit(text, _)) => self.ime_composing = !text.is_empty(),
            WindowEvent::Ime(Ime::Disabled) => self.ime_composing = false,
            WindowEvent::Ime(Ime::Commit(text)) => {
                self.ime_composing = false;
                self.input(text.as_bytes());
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    self.divider_drag = None;
                }
                if self.tabs[self.active]
                    .focused_pane()
                    .engine
                    .focus_reporting()
                {
                    self.write(if focused { b"\x1b[I" } else { b"\x1b[O" });
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed() && !self.ime_composing =>
            {
                if self.modifiers.control_key() && !self.modifiers.alt_key() {
                    let delta = match &event.logical_key {
                        Key::Character(key) if key == "+" || key == "=" => 2,
                        Key::Character(key) if key == "-" || key == "_" => -2,
                        _ => 0,
                    };
                    if delta != 0 {
                        if renderer::zoom(delta) {
                            for tab_idx in 0..self.tabs.len() {
                                self.resize_tab_panes(tab_idx);
                            }
                            self.refresh();
                        }
                        return;
                    }
                }
                let control_shift = self.modifiers.control_key() && self.modifiers.shift_key();
                if self.modifiers.control_key() && event.logical_key == Key::Named(NamedKey::Tab) {
                    let count = self.tabs.len();
                    let delta = if self.modifiers.shift_key() {
                        count - 1
                    } else {
                        1
                    };
                    self.select_tab((self.active + delta) % count);
                    return;
                }
                if self.modifiers.control_key() && self.modifiers.alt_key() {
                    match &event.logical_key {
                        Key::Character(key) if key.eq_ignore_ascii_case("w") => {
                            if !event.repeat {
                                self.close_focused_pane(event_loop);
                            }
                            return;
                        }
                        Key::Named(NamedKey::ArrowLeft) => {
                            self.resize_focused(-1, 0);
                            return;
                        }
                        Key::Named(NamedKey::ArrowRight) => {
                            self.resize_focused(1, 0);
                            return;
                        }
                        Key::Named(NamedKey::ArrowUp) => {
                            self.resize_focused(0, -1);
                            return;
                        }
                        Key::Named(NamedKey::ArrowDown) => {
                            self.resize_focused(0, 1);
                            return;
                        }
                        _ => {}
                    }
                }
                if self.modifiers.control_key() && !self.modifiers.alt_key() {
                    match event.logical_key {
                        Key::Named(NamedKey::ArrowLeft) => {
                            self.focus_direction(-1, 0);
                            return;
                        }
                        Key::Named(NamedKey::ArrowRight) => {
                            self.focus_direction(1, 0);
                            return;
                        }
                        Key::Named(NamedKey::ArrowUp) => {
                            self.focus_direction(0, -1);
                            return;
                        }
                        Key::Named(NamedKey::ArrowDown) => {
                            self.focus_direction(0, 1);
                            return;
                        }
                        _ => {}
                    }
                }
                if self.modifiers.alt_key() && !self.modifiers.control_key() {
                    match event.logical_key {
                        Key::Named(NamedKey::ArrowUp) => {
                            if !self.tabs[self.active]
                                .focused_pane()
                                .engine
                                .on_alternate_screen()
                            {
                                self.scroll(3);
                                return;
                            }
                        }
                        Key::Named(NamedKey::ArrowDown) => {
                            if !self.tabs[self.active]
                                .focused_pane()
                                .engine
                                .on_alternate_screen()
                            {
                                self.scroll(-3);
                                return;
                            }
                        }
                        Key::Named(NamedKey::PageUp) => {
                            let focused = self.tabs[self.active].focused;
                            if self.tabs[self.active].panes[focused]
                                .session
                                .tmux_name
                                .is_some()
                            {
                                self.tmux_page_scroll(focused, true);
                                return;
                            }
                            if !self.tabs[self.active]
                                .focused_pane()
                                .engine
                                .on_alternate_screen()
                            {
                                let page =
                                    self.tabs[self.active].focused_pane().engine.rows() as isize;
                                self.scroll(page);
                                return;
                            }
                        }
                        Key::Named(NamedKey::PageDown) => {
                            let focused = self.tabs[self.active].focused;
                            if self.tabs[self.active].panes[focused]
                                .session
                                .tmux_name
                                .is_some()
                            {
                                self.tmux_page_scroll(focused, false);
                                return;
                            }
                            if !self.tabs[self.active]
                                .focused_pane()
                                .engine
                                .on_alternate_screen()
                            {
                                let page =
                                    self.tabs[self.active].focused_pane().engine.rows() as isize;
                                self.scroll(-page);
                                return;
                            }
                        }
                        _ => {}
                    }
                }
                if control_shift {
                    if let Key::Character(key) = &event.logical_key {
                        if key.eq_ignore_ascii_case("t") {
                            if !event.repeat {
                                self.new_tab();
                            }
                            return;
                        }
                        if key.eq_ignore_ascii_case("w") {
                            if !event.repeat {
                                self.close_tab(self.active, event_loop);
                            }
                            return;
                        }
                        if key.eq_ignore_ascii_case("s") {
                            if !event.repeat {
                                self.split_focused(true);
                            }
                            return;
                        }
                        if key.eq_ignore_ascii_case("h") {
                            if !event.repeat {
                                self.split_focused(false);
                            }
                            return;
                        }
                        if key.eq_ignore_ascii_case("c") {
                            self.copy();
                            return;
                        }
                        if key.eq_ignore_ascii_case("v") {
                            self.paste();
                            return;
                        }
                    }
                }
                if self.handle_mode_key(&event, event_loop) {
                    return;
                }
                if self.modifiers.shift_key() && event.logical_key == Key::Named(NamedKey::Insert) {
                    if self.modifiers.control_key() {
                        self.copy();
                    } else {
                        self.paste();
                    }
                    return;
                }
                if self.modifiers.shift_key()
                    && !self.tabs[self.active]
                        .focused_pane()
                        .engine
                        .on_alternate_screen()
                {
                    let page = self.tabs[self.active].focused_pane().engine.rows() as isize;
                    match event.logical_key {
                        Key::Named(NamedKey::PageUp) => {
                            self.scroll(page);
                            return;
                        }
                        Key::Named(NamedKey::PageDown) => {
                            self.scroll(-page);
                            return;
                        }
                        _ => {}
                    }
                }
                {
                    let focused = self.tabs[self.active].focused;
                    if self.tabs[self.active].panes[focused].tmux_in_mode {
                        self.tmux_exit_copy_mode(focused);
                    }
                }
                if let Some(bytes) = input_bytes(
                    &event,
                    self.modifiers,
                    self.tabs[self.active]
                        .focused_pane()
                        .engine
                        .application_cursor_keys(),
                    self.tabs[self.active]
                        .focused_pane()
                        .engine
                        .keyboard_modes(),
                    self.tabs[self.active]
                        .focused_pane()
                        .engine
                        .modify_other_keys(),
                ) {
                    self.input(&bytes);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = Some(position);
                if let Some((pane_idx, grab)) = self.scrollbar_drag {
                    let (rects, _) = self.pane_layout(self.active);
                    if let Some(&(_, rx, ry, _, _)) =
                        rects.iter().find(|(i, ..)| *i == pane_idx)
                    {
                        let scale = self
                            .renderer
                            .as_ref()
                            .expect("window initialized")
                            .window
                            .scale_factor();
                        let (cell_w, cell_h) = renderer::cell_size(&self.font, scale);
                        let (is_tmux, history, rows, cols, cur_scroll) = {
                            let pane = &self.tabs[self.active].panes[pane_idx];
                            if pane.session.tmux_name.is_some() {
                                (true, pane.tmux_hist, pane.engine.rows(), pane.engine.columns(), pane.tmux_scroll)
                            } else {
                                (false, pane.engine.history_size(), pane.engine.rows(), pane.engine.columns(), pane.scroll_offset)
                            }
                        };
                        let (track, thumb) = renderer::scrollbar_rects(
                            rx,
                            ry,
                            cols,
                            rows,
                            history,
                            cur_scroll,
                            cell_w,
                            cell_h,
                        );
                        let span = (track.3 - thumb.3).max(1.0);
                        let frac = ((position.y - grab - f64::from(track.1)) / f64::from(span)).clamp(0.0, 1.0);
                        let total = rows + history;
                        let scroll =
                            (history as f64 - frac * total as f64).round().clamp(0.0, history as f64) as usize;
                        if is_tmux {
                            self.tmux_scroll_to(pane_idx, scroll);
                        } else {
                            self.tabs[self.active].panes[pane_idx].scroll_offset = scroll;
                        }
                        self.refresh();
                    }
                } else if let Some((d, offset)) = &self.divider_drag {
                    let ratio =
                        ((d.coordinate(position) - offset - d.origin) / d.span).clamp(0.15, 0.85);
                    let mut node = &mut self.tabs[self.active].tree;
                    for &right in &d.path {
                        let PaneTree::Split { first, second, .. } = node else {
                            return;
                        };
                        node = if right { second } else { first };
                    }
                    if let PaneTree::Split { ratio: current, .. } = node {
                        *current = ratio;
                        self.resize_tab_panes(self.active);
                        self.refresh();
                    }
                    return;
                }
                let cursor = match self.divider_at(position) {
                    Some(d) if d.horizontal => winit::window::CursorIcon::EwResize,
                    Some(_) => winit::window::CursorIcon::NsResize,
                    None => winit::window::CursorIcon::Default,
                };
                self.renderer.as_ref().unwrap().window.set_cursor(cursor);
                if self.dragging {
                    if let (Some((start, _)), Some(end)) = (
                        self.tabs[self.active].focused_pane().selection,
                        self.pointer_offset(),
                    ) {
                        self.tabs[self.active].focused_pane_mut().selection = Some((start, end));
                        self.refresh();
                    }
                } else if self.tabs[self.active]
                    .focused_pane()
                    .engine
                    .mouse_motion_reporting()
                {
                    if let Some(button) = self.reported_button {
                        self.report_mouse(button + 32, false);
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if let Some((pos, d)) = self
                    .pointer
                    .and_then(|pos| self.divider_at(pos).map(|d| (pos, d)))
                {
                    let offset = d.coordinate(pos) - if d.horizontal { d.rect.0 } else { d.rect.1 };
                    self.divider_drag = Some((d, offset));
                    return;
                }
                if !self.click_tab_bar() {
                    if let Some(pos) = self.pointer {
                        if let Some(hit) = self.pane_at(pos.x, pos.y) {
                            if hit != self.tabs[self.active].focused {
                                self.focus_pane(self.active, hit);
                            }
                        }
                    }
                    if let Some(pos) = self.pointer {
                        let hit = self.tabs[self.active].focused;
                        let (rects, _) = self.pane_layout(self.active);
                        if let Some(&(_, rx, ry, _, _)) = rects.iter().find(|(i, ..)| *i == hit) {
                            let pane = self.tabs[self.active].focused_pane();
                            let (eff_hist, eff_scroll, is_tmux) =
                                if pane.session.tmux_name.is_some() {
                                    (pane.tmux_hist, pane.tmux_scroll, true)
                                } else if pane.engine.history_size() > 0
                                    && !pane.engine.on_alternate_screen()
                                {
                                    (pane.engine.history_size(), pane.scroll_offset, false)
                                } else {
                                    (0, 0, false)
                                };
                            if eff_hist > 0 {
                                let scale = self
                                    .renderer
                                    .as_ref()
                                    .expect("window initialized")
                                    .window
                                    .scale_factor();
                                let (cell_w, cell_h) =
                                    renderer::cell_size(&self.font, scale);
                                let (track, thumb) = renderer::scrollbar_rects(
                                    rx,
                                    ry,
                                    pane.engine.columns(),
                                    pane.engine.rows(),
                                    eff_hist,
                                    eff_scroll,
                                    cell_w,
                                    cell_h,
                                );
                                let in_track = pos.x >= f64::from(track.0)
                                    && pos.x < f64::from(track.0 + track.2)
                                    && pos.y >= f64::from(track.1)
                                    && pos.y < f64::from(track.1 + track.3);
                                if in_track {
                                    if pos.y >= f64::from(thumb.1) && pos.y < f64::from(thumb.1 + thumb.3) {
                                        self.scrollbar_drag = Some((hit, pos.y - f64::from(thumb.1)));
                                        if is_tmux {
                                            self.tmux_scroll_to(hit, eff_scroll);
                                        }
                                    } else if is_tmux {
                                        self.tmux_page_scroll(hit, pos.y < f64::from(thumb.1));
                                    } else {
                                        let rows = pane.engine.rows() as isize;
                                        self.scroll(if pos.y < f64::from(thumb.1) { rows } else { -rows });
                                    }
                                    return;
                                }
                            }
                        }
                    }
                    if self.modifiers.control_key() && self.open_hyperlink_at_pointer() {
                        return;
                    }
                    if !self.tabs[self.active]
                        .focused_pane()
                        .engine
                        .mouse_reporting()
                        || self.modifiers.shift_key()
                    {
                        self.dragging = true;
                        let anchor = self.pointer_offset();
                        self.tabs[self.active].focused_pane_mut().selection =
                            anchor.map(|offset| (offset, offset));
                        self.refresh();
                    } else {
                        self.reported_button = Some(0);
                        self.report_mouse(0, false);
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } if self.scrollbar_drag.take().is_some() => {}
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } if self.divider_drag.take().is_some() => {}
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } if self.dragging => {
                self.dragging = false;
            }
            WindowEvent::MouseInput { state, button, .. }
                if self.tabs[self.active]
                    .focused_pane()
                    .engine
                    .mouse_reporting() =>
            {
                let button = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                if state == ElementState::Pressed {
                    self.reported_button = Some(button);
                    self.report_mouse(button, false);
                } else if self.reported_button == Some(button) {
                    self.reported_button = None;
                    self.report_mouse(button, true);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (y * 3.0).round() as isize,
                    MouseScrollDelta::PixelDelta(pos) => (pos.y / 18.0).round() as isize,
                };
                if self.tabs[self.active]
                    .focused_pane()
                    .engine
                    .mouse_reporting()
                    && !self.modifiers.shift_key()
                {
                    let button = if lines > 0 { 64 } else { 65 };
                    for _ in 0..lines.unsigned_abs().min(16) {
                        self.report_mouse(button, false);
                    }
                } else {
                    self.scroll(lines);
                }
            }
            WindowEvent::RedrawRequested => {
                let (rects, dividers) = self.pane_layout(self.active);
                let (panes_draw, scale) = {
                    let renderer_ref = self.renderer.as_ref().expect("window initialized");
                    let scale = renderer_ref.window.scale_factor();
                    let pad = renderer::font_px(scale);
                    let (_, cell_h) = renderer::cell_size(&self.font, scale);
                    let tab_snap = pibble::terminal::Snapshot {
                        lines: vec![self.tab_bar()],
                        row_ids: vec![0],
                        row_gens: vec![0],
                        cursor: None,
                        cols: rects
                            .first()
                            .map(|_| 0usize)
                            .unwrap_or(0)
                            .max(usize::from(self.grid_size().cols)),
                        rows: 1,
                        history_size: 0,
                        scroll_offset: 0,
                    };
                    let mut draws = vec![(tab_snap, pad, pad, false, None)];
                    let full_cols = usize::from(self.grid_size().cols);
                    match &self.mode {
                        Some(TopMode::Prompt { kind, text }) => {
                            let label = match kind {
                                PromptKind::SshHost => "SSH host: ",
                            };
                            let shown = format!("{label}{text}");
                            let cursor = label.chars().count() + text.chars().count();
                            let row = self.text_row_snapshot(
                                &shown,
                                self.config.theme.button_bg,
                                full_cols,
                                Some(cursor),
                            );
                            draws.push((row, pad, pad + cell_h, false, None));
                        }
                        Some(TopMode::Search { query, .. }) => {
                            let shown = format!("Search: {query}");
                            let cursor = "Search: ".chars().count() + query.chars().count();
                            let row = self.text_row_snapshot(
                                &shown,
                                self.config.theme.button_bg,
                                full_cols,
                                Some(cursor),
                            );
                            draws.push((row, pad, pad + cell_h, false, None));
                        }
                        Some(TopMode::Palette { selected }) => {
                            for (i, item) in self.palette.iter().enumerate() {
                                let bg = if i == *selected {
                                    self.config.theme.tab_active_bg
                                } else {
                                    self.config.theme.palette_bg
                                };
                                let text = if i == *selected {
                                    format!("> {item}")
                                } else {
                                    format!("  {item}")
                                };
                                let row = self.text_row_snapshot(&text, bg, full_cols, None);
                                draws.push((row, pad, pad + cell_h * (1.0 + i as f32), false, None));
                            }
                        }
                        None => {}
                    }
                    for (idx, x, y, _, _) in &rects {
                        let pane = &self.tabs[self.active].panes[*idx];
                        let mut snap = pane.engine.snapshot(pane.scroll_offset);
                        // Engine resolves named-default colors to the built-in
                        // palette; remap both for the selected theme.
                        for cell in snap.lines.iter_mut().flatten() {
                            if cell.bg == DEFAULT_BG {
                                cell.bg = self.config.theme.bg;
                            }
                            if cell.fg == DEFAULT_FG {
                                cell.fg = self.config.theme.fg;
                            }
                        }
                        if *idx != self.tabs[self.active].focused {
                            snap.cursor = None;
                        }
                        if let Some((a, b)) = pane.selection {
                            for cell in snap.lines.iter_mut().flatten() {
                                if (a.min(b)..a.max(b)).contains(&cell.offset) {
                                    cell.bg = self.config.theme.selection_bg;
                                }
                            }
                        }
                        if *idx == self.tabs[self.active].focused {
                            if let Some(TopMode::Search {
                                query,
                                matches,
                                current,
                            }) = &self.mode
                            {
                                if !query.is_empty() {
                                    let qlen = query.chars().count();
                                    for cell in snap.lines.iter_mut().flatten() {
                                        for (mi, &start) in matches.iter().enumerate() {
                                            if (start..start + qlen).contains(&cell.offset) {
                                                cell.bg = if mi == *current {
                                                    self.config.theme.search_current_bg
                                                } else {
                                                    self.config.theme.search_match_bg
                                                };
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        let scroll_info = if pane.session.tmux_name.is_some() {
                            (pane.tmux_hist > 0).then_some((pane.tmux_hist, pane.tmux_scroll))
                        } else if pane.engine.history_size() > 0
                            && !pane.engine.on_alternate_screen()
                        {
                            Some((pane.engine.history_size(), pane.scroll_offset))
                        } else {
                            None
                        };
                        draws.push((
                            snap,
                            *x,
                            *y,
                            rects.len() > 1 && *idx == self.tabs[self.active].focused,
                            scroll_info,
                        ));
                    }
                    (draws, scale)
                };
                let _ = scale;
                let (cell_w, cell_h) = renderer::cell_size(&self.font, scale);
                let graphics: Vec<_> = rects.iter().flat_map(|(idx, x, y, _, _)| {
                    let pane = &self.tabs[self.active].panes[*idx];
                    let width = pane.engine.columns() as f32 * cell_w;
                    let height = pane.engine.rows() as f32 * cell_h;
                    pane.engine.graphics(pane.scroll_offset).into_iter()
                        .map(move |image| (image, *x, *y, width, height))
                }).collect();
                let renderer = self.renderer.as_mut().expect("window initialized");
                let dividers: Vec<_> = dividers.iter().map(|d| d.rect).collect();
                match renderer.draw(&self.font, &self.face, &panes_draw, &dividers, &graphics, &self.config.theme, self.config.logo, self.dirty) {
                    Ok(true) => {
                        self.dirty = false;
                        if let Some(benchmark) = &mut self.latency {
                            let input = benchmark.after_present();
                            if benchmark.finished() {
                                benchmark.report();
                                event_loop.exit();
                            } else if let Some(input) = input {
                                self.input(input.as_bytes());
                            }
                        }
                        if self.smoke_test
                            && self.tabs[self.active]
                                .focused_pane()
                                .engine
                                .all_text()
                                .matches(SMOKE_MARKER)
                                .count()
                                >= 2
                        {
                            println!("Presented Vulkan output from the PTY round trip");
                            event_loop.exit();
                        }
                    }
                    Ok(false) => {}
                    Err(error) => {
                        self.error = Some(error);
                        event_loop.exit();
                    }
                }
            }
            _ => {}
        }
    }
}

/// Open an OSC 8 hyperlink. Only http/https/file URIs without whitespace
/// or control characters are passed through — URLs come from untrusted
/// terminal output and must never reach a shell or arbitrary handler.
fn open_hyperlink(url: &str) {
    let ok_scheme =
        url.starts_with("https://") || url.starts_with("http://") || url.starts_with("file://");
    let clean = !url.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok_scheme && clean {
        let _ = std::process::Command::new("xdg-open")
            .arg(url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    } else if std::env::var_os("PIBBLE_DEBUG").is_some() {
        eprintln!("[pibble] hyperlink open refused (scheme/characters): {url:?}");
    }
}

fn clipboard_kind(kind: ClipboardKind) -> LinuxClipboardKind {
    match kind {
        ClipboardKind::Clipboard => LinuxClipboardKind::Clipboard,
        ClipboardKind::Selection => LinuxClipboardKind::Primary,
    }
}

fn input_bytes(
    event: &KeyEvent,
    mods: ModifiersState,
    application_cursor: bool,
    keyboard_modes: u32,
    modify_other_keys: u8,
) -> Option<Vec<u8>> {
    if let Some(bytes) = extended_key(&event.logical_key, mods, keyboard_modes, modify_other_keys) {
        return Some(bytes);
    }
    let modifier = 1
        + u8::from(mods.shift_key())
        + 2 * u8::from(mods.alt_key())
        + 4 * u8::from(mods.control_key());
    let cursor = |ch| {
        if modifier > 1 {
            format!("\x1b[1;{modifier}{ch}")
        } else if application_cursor {
            format!("\x1bO{ch}")
        } else {
            format!("\x1b[{ch}")
        }
    };
    let tilde = |code| {
        if modifier > 1 {
            format!("\x1b[{code};{modifier}~")
        } else {
            format!("\x1b[{code}~")
        }
    };
    let bytes = match &event.logical_key {
        Key::Named(NamedKey::ArrowUp) => cursor('A'),
        Key::Named(NamedKey::ArrowDown) => cursor('B'),
        Key::Named(NamedKey::ArrowRight) => cursor('C'),
        Key::Named(NamedKey::ArrowLeft) => cursor('D'),
        Key::Named(NamedKey::Home) => cursor('H'),
        Key::Named(NamedKey::End) => cursor('F'),
        Key::Named(NamedKey::Insert) => tilde(2),
        Key::Named(NamedKey::Delete) => tilde(3),
        Key::Named(NamedKey::PageUp) => tilde(5),
        Key::Named(NamedKey::PageDown) => tilde(6),
        Key::Named(NamedKey::F1 | NamedKey::F2 | NamedKey::F3 | NamedKey::F4) => {
            let ch = match event.logical_key {
                Key::Named(NamedKey::F1) => 'P',
                Key::Named(NamedKey::F2) => 'Q',
                Key::Named(NamedKey::F3) => 'R',
                _ => 'S',
            };
            if modifier == 1 {
                format!("\x1bO{ch}")
            } else {
                cursor(ch)
            }
        }
        Key::Named(NamedKey::F5) => tilde(15),
        Key::Named(NamedKey::F6) => tilde(17),
        Key::Named(NamedKey::F7) => tilde(18),
        Key::Named(NamedKey::F8) => tilde(19),
        Key::Named(NamedKey::F9) => tilde(20),
        Key::Named(NamedKey::F10) => tilde(21),
        Key::Named(NamedKey::F11) => tilde(23),
        Key::Named(NamedKey::F12) => tilde(24),
        _ => {
            let mut bytes = Vec::new();
            if mods.alt_key() {
                bytes.push(27);
            }
            if mods.control_key() {
                if let Key::Character(text) = &event.logical_key {
                    if text.as_str() == " " {
                        bytes.push(0);
                        return Some(bytes);
                    }
                    let ch = text.as_bytes().first()?.to_ascii_uppercase();
                    if text.len() == 1 && (b'@'..=b'_').contains(&ch) {
                        bytes.push(ch & 0x1f);
                        return Some(bytes);
                    }
                }
            }
            match &event.logical_key {
                Key::Named(NamedKey::Enter) => bytes.push(b'\r'),
                Key::Named(NamedKey::Backspace) => bytes.push(127),
                Key::Named(NamedKey::Escape) => bytes.push(27),
                Key::Named(NamedKey::Tab) if mods.shift_key() => bytes.extend_from_slice(b"\x1b[Z"),
                Key::Named(NamedKey::Tab) => bytes.push(b'\t'),
                _ => bytes.extend_from_slice(event.text.as_ref()?.as_bytes()),
            }
            return Some(bytes);
        }
    };
    Some(bytes.into_bytes())
}

fn extended_key(key: &Key, mods: ModifiersState, kitty: u32, modify: u8) -> Option<Vec<u8>> {
    let modifier = 1
        + u8::from(mods.shift_key())
        + 2 * u8::from(mods.alt_key())
        + 4 * u8::from(mods.control_key())
        + 8 * u8::from(mods.super_key());
    let code = match key {
        Key::Named(NamedKey::Enter) => 13,
        Key::Named(NamedKey::Escape) => 27,
        Key::Named(NamedKey::Backspace) => 127,
        Key::Named(NamedKey::Tab) => 9,
        Key::Character(text) if text.chars().count() == 1 => {
            let ch = text.chars().next()?;
            if mods.control_key() {
                ch.to_ascii_lowercase() as u32
            } else {
                ch as u32
            }
        }
        _ => return None,
    };
    let ambiguous = code == 27
        || (modifier > 1 && matches!(code, 9 | 13 | 127))
        || mods.control_key()
        || mods.alt_key()
        || mods.super_key();
    if kitty & 8 != 0 || (kitty & 1 != 0 && ambiguous) {
        return Some(format!("\x1b[{code};{modifier}u").into_bytes());
    }
    if modify > 0
        && modifier > 1
        && (matches!(code, 9 | 13 | 127) || (modify == 2 && (mods.control_key() || mods.alt_key())))
    {
        return Some(format!("\x1b[27;{modifier};{code}~").into_bytes());
    }
    None
}

#[cfg(test)]
mod keyboard_tests {
    use super::*;

    #[test]
    fn modified_enter_follows_negotiated_protocol() {
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(
            extended_key(&enter, ModifiersState::SHIFT, 1, 0),
            Some(b"\x1b[13;2u".to_vec())
        );
        assert_eq!(
            extended_key(&enter, ModifiersState::SHIFT, 0, 2),
            Some(b"\x1b[27;2;13~".to_vec())
        );
        assert_eq!(extended_key(&enter, ModifiersState::empty(), 0, 0), None);
        assert_eq!(
            extended_key(&enter, ModifiersState::empty(), 8, 0),
            Some(b"\x1b[13;1u".to_vec())
        );
        assert_eq!(
            extended_key(&Key::Character("c".into()), ModifiersState::CONTROL, 1, 0),
            Some(b"\x1b[99;5u".to_vec())
        );
    }
}
