//! The GTK terminal widget.
//!
//! This is deliberately *thin*: it owns the [`TerminalEngine`], the PTY
//! `Session`, selection/scroll *view* state, and event controllers, and it
//! implements `GtkAccessibleText` by delegating to the pure projections in
//! [`crate::terminal`] / [`crate::accessibility`]. Parsing lives in
//! `terminal`, process I/O in `pty`, painting in `render`.

use crate::accessibility::{self, Granularity};
use crate::app::command_blocks::CommandBlocks;
use crate::app::keys::{encode_kitty, translate_with_cursor_mode, KeyAction};
use crate::config::Config;
use crate::pty::{Session, SessionEvent};
use crate::render;
use crate::terminal::{new_engine, EngineEvent, TerminalEngine};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{
    gdk, graphene, pango, AccessibleTextContentChange, AccessibleTextRange, EventControllerFocus,
    EventControllerKey, EventControllerScroll, GestureClick, GestureDrag,
};
use std::cell::RefCell;
use std::time::Duration;

pub(crate) fn debug_enabled() -> bool {
    static DEBUG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEBUG.get_or_init(|| std::env::var_os("PIBBLE_DEBUG").is_some())
}

struct Inner {
    config: Config,
    term: Box<dyn TerminalEngine>,
    session: Option<Session>,
    scroll_offset: usize,
    selection: Option<(usize, usize)>, // char offsets, start <= end
    selection_anchor: Option<usize>,
    drag_anchor: Option<usize>,
    cell_w: f64,
    cell_h: f64,
    font: pango::FontDescription,
    exited: bool,
    text_cache: Option<String>,
    layout_cache: render::LayoutCache,
    gpu: Option<render::gpu::GpuRenderer>,
    command_blocks: CommandBlocks,
    blink_on: bool,
    last_pointer: (f64, f64),
    mouse_forwarded: bool,
    mouse_dragging: bool,
    scroll_adj: Option<gtk4::Adjustment>,
    title: Option<String>,
    focus_announce: Option<String>,
    last_blink: std::time::Instant,
    /// Damage tracking (GPU renderer Phase 1): last presented content
    /// generation per absolute line, and the viewport rows found damaged
    /// by the most recent snapshot. The GSK renderer still paints every
    /// row; this records what *would* need repainting.
    presented_rows: std::collections::HashMap<usize, u64>,
    presented_dims: (usize, usize),
    last_damaged_rows: Vec<usize>,
}

impl Inner {
    /// Diff a fresh snapshot against the rows last presented and return
    /// the damaged viewport-row indices. Updates the presented map so the
    /// next call only reports changes since this frame. A grid resize
    /// invalidates everything (conservative, correct).
    fn record_presented(&mut self, snap: &crate::terminal::Snapshot) -> Vec<usize> {
        if self.presented_dims != (snap.cols, snap.rows) {
            self.presented_rows.clear();
            self.presented_dims = (snap.cols, snap.rows);
        }
        let mut damaged = Vec::new();
        for (r, (id, gen)) in snap.row_ids.iter().zip(&snap.row_gens).enumerate() {
            if self.presented_rows.get(id) != Some(gen) {
                damaged.push(r);
            }
            self.presented_rows.insert(*id, *gen);
        }
        // Bound growth across long sessions with heavy eviction churn:
        // ids are absolute and only ever grow, so reset wholesale well
        // past any plausible presented window.
        if self.presented_rows.len() > 1_000_000 {
            self.presented_rows.clear();
        }
        self.last_damaged_rows = damaged.clone();
        damaged
    }

    fn invalidate_text(&mut self) {
        self.text_cache = None;
    }
    fn text(&mut self) -> String {
        if self.text_cache.is_none() {
            self.text_cache = Some(self.term.all_text());
        }
        self.text_cache.clone().unwrap()
    }
    /// Borrow the cached text projection without cloning it (AT-SPI
    /// contents calls slice out of the cache; cloning up to ~1 MB per call
    /// under sustained output was pure waste).
    fn with_text<R>(&mut self, f: impl FnOnce(&str) -> R) -> R {
        if self.text_cache.is_none() {
            self.text_cache = Some(self.term.all_text());
        }
        f(self.text_cache.as_deref().unwrap())
    }
}

pub mod imp {
    use super::*;
    pub struct TerminalWidgetImp {
        inner: RefCell<Inner>,
    }

    impl TerminalWidgetImp {
        pub(super) fn active_task_name(&self) -> Option<String> {
            let inner = self.inner.borrow();
            let session = inner.session.as_ref()?;
            if session.has_exited() {
                return None;
            }
            let name = session.foreground_comm()?;
            let base = name.rsplit('/').next().unwrap_or(&name);
            if matches!(
                base,
                "bash" | "zsh" | "fish" | "sh" | "dash" | "tmux" | "-bash" | "-zsh" | "-fish"
            ) {
                None
            } else {
                Some(name)
            }
        }

        pub(super) fn configure(&self, config: Config) {
            let mut inner = self.inner.borrow_mut();
            inner.term = new_engine(config.columns, config.rows, config.scrollback);
            inner.font = pango::FontDescription::from_string(&config.font);
            inner.config = config;
            inner.scroll_offset = 0;
            inner.selection = None;
            inner.selection_anchor = None;
            inner.exited = false;
            inner.invalidate_text();
        }

        /// Spawn the shell and start polling PTY events on the main loop.
        pub(super) fn start(&self) {
            self.start_with_command(None);
        }

        pub(super) fn start_with_command(&self, command: Option<&[String]>) {
            {
                let cfg = self.inner.borrow().config.clone();
                let (cols, rows) = (cfg.columns, cfg.rows);
                let spawned = match command {
                    Some([program, args @ ..]) => {
                        let path = crate::pty::resolve_shell_in(
                            Some(program),
                            None,
                            std::env::var("PATH").ok().as_deref(),
                        );
                        let args: Vec<&str> = args.iter().map(String::as_str).collect();
                        Session::spawn_with(&path, &args, cols, rows)
                    }
                    _ => match &cfg.ssh_host {
                        Some(host) => {
                            let ssh = crate::pty::resolve_shell_in(
                                Some("ssh"),
                                None,
                                std::env::var("PATH").ok().as_deref(),
                            );
                            Session::spawn_with(&ssh, &[host.as_str()], cols, rows)
                        }
                        None => Session::spawn_shell(cfg.shell.as_deref(), cols, rows),
                    },
                };
                match spawned {
                    Ok(session) => {
                        let mut inner = self.inner.borrow_mut();
                        inner.session = Some(session);
                    }
                    Err(e) => {
                        let mut inner = self.inner.borrow_mut();
                        // Surface the failure in the terminal itself.
                        let msg = format!("[pibble: failed to spawn shell: {e}]\r\n");
                        let _events = inner.term.feed(msg.as_bytes());
                        inner.exited = true;
                        inner.invalidate_text();
                        return;
                    }
                }
            }
            let weak = self.obj().downgrade();
            glib::timeout_add_local(Duration::from_millis(8), move || {
                let Some(obj) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                obj.imp().poll_events();
                glib::ControlFlow::Continue
            });
        }

        pub fn terminate(&self) {
            if let Some(session) = self.inner.borrow_mut().session.as_mut() {
                session.terminate();
            }
        }

        /// Drain pending PTY events (called on a timer). Output is coalesced:
        /// one accessible content-change notification per batch, never one per
        /// incoming character.
        fn poll_events(&self) {
            let mut datas: Vec<Vec<u8>> = Vec::new();
            let mut exited_now = false;
            {
                let inner = self.inner.borrow();
                if let Some(session) = inner.session.as_ref() {
                    // Yield to input and rendering even when a producer
                    // continuously refills the PTY event channel.
                    for _ in 0..32 {
                        match session.events.try_recv() {
                            Ok(SessionEvent::Data(bytes)) => datas.push(bytes),
                            Ok(SessionEvent::Exited(_)) => exited_now = true,
                            Err(_) => break,
                        }
                    }
                }
            }
            if exited_now {
                self.inner.borrow_mut().exited = true;
            }
            if datas.is_empty() && !exited_now {
                // Cursor blink (~530 ms phase) driven by the poll timer.
                let now = std::time::Instant::now();
                let mut inner = self.inner.borrow_mut();
                if now.duration_since(inner.last_blink) > std::time::Duration::from_millis(530) {
                    inner.last_blink = now;
                    inner.blink_on = !inner.blink_on;
                    drop(inner);
                    self.obj().queue_draw();
                }
                return;
            }

            let (old_text, old_caret) = {
                let mut inner = self.inner.borrow_mut();
                let text = inner
                    .text_cache
                    .take()
                    .unwrap_or_else(|| inner.term.all_text());
                (text, inner.term.caret_offset())
            };
            let mut engine_events: Vec<EngineEvent> = Vec::new();
            {
                let mut inner = self.inner.borrow_mut();
                for d in &datas {
                    engine_events.extend(inner.term.feed(d));
                }
                if inner.scroll_offset == 0 {
                    // Stay pinned to the live bottom while following output.
                }
                inner.invalidate_text();
            }
            self.route_engine_events(engine_events);
            let changed = {
                let mut inner = self.inner.borrow_mut();
                inner.with_text(|text| accessibility::changed_range(&old_text, text))
            };

            let obj = self.obj();
            if let Ok(at) = obj.clone().dynamic_cast::<gtk4::AccessibleText>() {
                if let Some((start, old_end, new_end)) = changed {
                    if old_end > start {
                        at.update_contents(AccessibleTextContentChange::Remove, start, old_end);
                    }
                    if new_end > start {
                        at.update_contents(AccessibleTextContentChange::Insert, start, new_end);
                    }
                }
                let caret = self.inner.borrow().term.caret_offset();
                if caret != old_caret {
                    at.update_caret_position();
                }
            }
            if exited_now {
                self.update_accessible_context();
                obj.announce(
                    "Process exited. Close the window to quit.",
                    gtk4::AccessibleAnnouncementPriority::Medium,
                );
            }
            obj.queue_draw();
            self.sync_scrollbar();
        }

        /// OSC 8 hyperlink URI covering a text-projection char offset.
        pub fn hyperlink_at_offset(&self, offset: usize) -> Option<String> {
            let inner = self.inner.borrow();
            let snap = inner.term.snapshot(inner.scroll_offset);
            for row in &snap.lines {
                for cell in row {
                    if cell.wide_spacer {
                        continue;
                    }
                    let start = cell.offset;
                    let end = start + cell.text.chars().count();
                    if offset >= start && offset < end {
                        return cell.hyperlink.clone();
                    }
                }
            }
            None
        }

        /// Current OSC title for this terminal, if any.
        pub fn current_title(&self) -> Option<String> {
            self.inner.borrow().title.clone()
        }

        /// Tab-title text: foreground process (e.g. "vim") when not the
        /// shell itself, else the OSC title, else None (caller falls
        /// back to "Shell N").
        pub fn tab_title_text(&self) -> Option<String> {
            let inner = self.inner.borrow();
            if let Some(sess) = inner.session.as_ref() {
                if let Some(fg) = sess.foreground_comm() {
                    let base = fg.rsplit('/').next().unwrap_or(&fg);
                    if !matches!(
                        base,
                        "bash" | "zsh" | "fish" | "sh" | "-bash" | "-zsh" | "-fish"
                    ) {
                        return Some(fg);
                    }
                }
            }
            inner.title.clone().filter(|t| !t.is_empty())
        }

        /// Update this terminal's AT-SPI label (spoken on focus by
        /// screen readers such as Orca and Linda).
        pub fn set_accessible_label(&self, text: &str) {
            self.obj()
                .update_property(&[gtk4::accessible::Property::Label(text)]);
        }

        /// Queue a one-shot announcement for the next focus gain
        /// (used by tab switching so focus + announcement don't
        /// double-speak).
        pub fn set_focus_announce(&self, msg: String) {
            self.inner.borrow_mut().focus_announce = Some(msg);
        }

        pub fn announce_text(&self, msg: &str) {
            self.obj()
                .announce(msg, gtk4::AccessibleAnnouncementPriority::Medium);
        }

        /// Apply Stage 1 engine-event policy (see `docs/engine-stage-1.md`):
        /// device replies go back to the PTY writer; title changes go to the
        /// window; bell/clipboard/other events are logged under
        /// `PIBBLE_DEBUG` and otherwise dropped by explicit policy —
        /// clipboard *store/load* from applications is denied by default
        /// pending a user-consent policy, never silently honoured.
        fn route_engine_events(&self, events: Vec<EngineEvent>) {
            let obj = self.obj();
            for event in events {
                match event {
                    EngineEvent::PtyWrite(bytes) => {
                        self.write_input(&bytes);
                    }
                    EngineEvent::Title(title) => {
                        self.inner.borrow_mut().title = if title.is_empty() {
                            None
                        } else {
                            Some(title.clone())
                        };
                        if obj.has_focus() {
                            if let Some(window) =
                                obj.root().and_then(|r| r.downcast::<gtk4::Window>().ok())
                            {
                                window.set_title(Some(if title.is_empty() {
                                    "Pibble"
                                } else {
                                    &title
                                }));
                            }
                        }
                    }
                    EngineEvent::ResetTitle => {
                        self.inner.borrow_mut().title = None;
                        if obj.has_focus() {
                            if let Some(window) =
                                obj.root().and_then(|r| r.downcast::<gtk4::Window>().ok())
                            {
                                window.set_title(Some("Pibble"));
                            }
                        }
                    }
                    EngineEvent::SemanticMarker {
                        kind,
                        exit_code,
                        offset,
                    } => {
                        self.inner
                            .borrow_mut()
                            .command_blocks
                            .on_marker(kind, exit_code, offset);
                    }
                    EngineEvent::ClipboardStore { kind: _, text } => {
                        if self.inner.borrow().config.clipboard_from_apps {
                            if let Some(display) = gdk::Display::default() {
                                display.clipboard().set_text(&text);
                            }
                        } else if debug_enabled() {
                            eprintln!("[pibble] OSC 52 clipboard store denied by policy");
                        }
                    }
                    EngineEvent::ClipboardLoad { kind: _, format } => {
                        if self.inner.borrow().config.clipboard_from_apps {
                            let imp_obj = self.obj().clone();
                            glib::MainContext::default().spawn_local(async move {
                                let clipboard = gdk::Display::default().map(|d| d.clipboard());
                                if let Some(clipboard) = clipboard {
                                    if let Ok(Some(text)) = clipboard.read_text_future().await {
                                        let reply = format.call(&text);
                                        imp_obj.imp().write_input(reply.as_bytes());
                                    }
                                }
                            });
                        } else if debug_enabled() {
                            eprintln!("[pibble] OSC 52 clipboard load denied by policy");
                        }
                    }
                    EngineEvent::Bell => {
                        if debug_enabled() {
                            eprintln!("[pibble] bell (no audible bell yet)");
                        }
                    }
                    other => {
                        if debug_enabled() {
                            eprintln!("[pibble] engine event dropped by policy: {other:?}");
                        }
                    }
                }
            }
        }

        pub fn write_input(&self, bytes: &[u8]) {
            if debug_enabled() {
                eprintln!(
                    "[pibble] write {} bytes: {:?}",
                    bytes.len(),
                    String::from_utf8_lossy(bytes)
                );
            }
            let inner = self.inner.borrow();
            if let Some(session) = inner.session.as_ref() {
                session.write(bytes);
            }
        }

        fn report_focus(&self, focused: bool) {
            if self.inner.borrow().term.focus_reporting() {
                self.write_input(if focused { b"\x1b[I" } else { b"\x1b[O" });
            }
        }

        fn update_accessible_context(&self) {
            let inner = self.inner.borrow();
            let description = if inner.exited {
                "Terminal process exited. Close the window to quit.".to_string()
            } else if inner.scroll_offset == 0 {
                format!(
                    "Live terminal, {} rows by {} columns. {} lines of scrollback.",
                    inner.term.rows(),
                    inner.term.columns(),
                    inner.term.history_size()
                )
            } else {
                format!(
                    "Terminal review, {} lines above the live prompt. Press Page Down to return live.",
                    inner.scroll_offset
                )
            };
            self.obj()
                .update_property(&[gtk4::accessible::Property::Description(&description)]);
        }

        fn extend_selection(&self, key: gdk::Key) -> bool {
            let mut inner = self.inner.borrow_mut();
            let text = inner.text();
            let chars: Vec<char> = text.chars().collect();
            let caret = (inner.term.caret_offset() as usize).min(chars.len());
            let anchor = inner.selection_anchor.unwrap_or(caret);
            let target = match key {
                gdk::Key::Left => caret.saturating_sub(1),
                gdk::Key::Right => (caret + 1).min(chars.len()),
                gdk::Key::Home => {
                    let mut pos = caret;
                    while pos > 0 && chars[pos - 1] != '\n' {
                        pos -= 1;
                    }
                    pos
                }
                gdk::Key::End => {
                    let mut pos = caret;
                    while pos < chars.len() && chars[pos] != '\n' {
                        pos += 1;
                    }
                    pos
                }
                _ => return false,
            };
            inner.selection = Some((anchor.min(target), anchor.max(target)));
            inner.selection_anchor = Some(anchor);
            drop(inner);
            self.obj().queue_draw();
            if let Ok(at) = self.obj().clone().dynamic_cast::<gtk4::AccessibleText>() {
                at.update_selection_bound();
            }
            true
        }

        /// Scroll so the line containing char `offset` is visible.
        fn scroll_to_offset(&self, inner: &mut Inner, offset: usize) {
            let text = inner.text();
            let line = accessibility::line_of_offset(&text, offset as u32);
            let total = inner.term.total_lines();
            let rows = inner.term.rows();
            let history = inner.term.history_size();
            let desired_top = line.min(total.saturating_sub(rows));
            inner.scroll_offset = (total - rows - desired_top).min(history);
        }

        /// Find the next (or previous) occurrence of `needle` in the text
        /// projection, wrapping around. Selects the match and scrolls it
        /// into view. Returns true when found.
        pub fn find_next(&self, needle: &str, backwards: bool) -> bool {
            if needle.is_empty() {
                return false;
            }
            let mut inner = self.inner.borrow_mut();
            let text = inner.text();
            let hay: Vec<char> = text.chars().collect();
            let needle_chars: Vec<char> = needle.chars().collect();
            if needle_chars.is_empty() || needle_chars.len() > hay.len() {
                return false;
            }
            let (sel_start, sel_end) = inner.selection.unwrap_or_else(|| {
                let c = inner.term.caret_offset() as usize;
                (c, c)
            });
            let found: Option<usize> = if backwards {
                let from = sel_start.min(hay.len());
                (0..from)
                    .rev()
                    .find(|&i| hay[i..].starts_with(&needle_chars))
                    .or_else(|| {
                        (from..=hay.len() - needle_chars.len())
                            .rev()
                            .find(|&i| hay[i..].starts_with(&needle_chars))
                    })
            } else {
                let from = sel_end.min(hay.len());
                (from..=hay.len() - needle_chars.len())
                    .find(|&i| hay[i..].starts_with(&needle_chars))
                    .or_else(|| {
                        (0..from.min(hay.len() - needle_chars.len() + 1))
                            .find(|&i| hay[i..].starts_with(&needle_chars))
                    })
            };
            let Some(start) = found else { return false };
            inner.selection = Some((start, start + needle_chars.len()));
            inner.selection_anchor = Some(start);
            inner.drag_anchor = None;
            self.scroll_to_offset(&mut inner, start);
            drop(inner);
            self.obj().queue_draw();
            if let Ok(at) = self.obj().clone().dynamic_cast::<gtk4::AccessibleText>() {
                at.update_selection_bound();
            }
            true
        }

        /// Jump to the previous/next command block (OSC 133) prompt.
        pub fn goto_command(&self, backwards: bool) -> bool {
            let mut inner = self.inner.borrow_mut();
            let caret = inner.term.caret_offset() as usize;
            let target = if backwards {
                inner.command_blocks.prev_prompt_before(caret)
            } else {
                inner
                    .command_blocks
                    .next_prompt_after(caret.saturating_sub(1))
            };
            let Some(target) = target else { return false };
            let text = inner.text();
            let line = accessibility::line_of_offset(&text, target as u32);
            let (ls, le) = accessibility::line_range(&text, line);
            inner.selection = Some((ls as usize, le as usize));
            inner.selection_anchor = Some(ls as usize);
            inner.drag_anchor = None;
            let exit_code = inner
                .command_blocks
                .blocks()
                .iter()
                .find(|b| b.prompt_start == target)
                .and_then(|b| b.exit_code);
            self.scroll_to_offset(&mut inner, target);
            drop(inner);
            self.obj().queue_draw();
            if let Ok(at) = self.obj().clone().dynamic_cast::<gtk4::AccessibleText>() {
                at.update_selection_bound();
            }
            let msg = match exit_code {
                Some(code) => format!("Command prompt, line {}, exit code {code}", line + 1),
                None => format!("Command prompt, line {}", line + 1),
            };
            self.obj()
                .announce(&msg, gtk4::AccessibleAnnouncementPriority::Medium);
            true
        }

        fn scroll_lines(&self, delta: i32) {
            let obj = self.obj();
            let mut inner = self.inner.borrow_mut();
            let history = inner.term.history_size();
            if delta == i32::MAX / 2 {
                inner.scroll_offset = history; // Page Up
            } else if delta == i32::MIN / 2 {
                inner.scroll_offset = 0; // Page Down
            } else if delta < 0 {
                inner.scroll_offset = inner.scroll_offset.saturating_sub((-delta) as usize);
            } else {
                inner.scroll_offset = (inner.scroll_offset + delta as usize).min(history);
            }
            if inner.scroll_offset > history {
                inner.scroll_offset = history;
            }
            drop(inner);
            obj.queue_draw();
            self.update_accessible_context();
            self.sync_scrollbar();
        }

        /// (scroll_offset, history_size, rows, total_lines)
        pub fn scroll_state(&self) -> (usize, usize, usize, usize) {
            let inner = self.inner.borrow();
            (
                inner.scroll_offset,
                inner.term.history_size(),
                inner.term.rows(),
                inner.term.total_lines(),
            )
        }

        pub fn attach_scrollbar(&self, adj: gtk4::Adjustment) {
            self.inner.borrow_mut().scroll_adj = Some(adj);
            self.sync_scrollbar();
        }

        pub fn sync_scrollbar(&self) {
            let (offset, _hist, rows, total) = self.scroll_state();
            let adj = self.inner.borrow().scroll_adj.clone();
            if let Some(adj) = adj {
                adj.set_upper(total as f64);
                adj.set_page_size(rows as f64);
                adj.set_value((total - rows).saturating_sub(offset) as f64);
            }
        }

        /// Set scroll offset from a scrollbar's top-line value.
        /// Returns true if the offset changed.
        pub fn set_scroll_from_top(&self, top: usize) -> bool {
            let changed = {
                let mut inner = self.inner.borrow_mut();
                let total = inner.term.total_lines();
                let rows = inner.term.rows();
                let history = inner.term.history_size();
                let offset = (total - rows).saturating_sub(top).min(history);
                if offset == inner.scroll_offset {
                    false
                } else {
                    inner.scroll_offset = offset;
                    true
                }
            };
            if changed {
                self.obj().queue_draw();
                self.update_accessible_context();
            }
            changed
        }

        fn ensure_metrics(&self) {
            let mut inner = self.inner.borrow_mut();
            if inner.cell_w <= 1.0 {
                // Pre-realize measurement can return ~0 (no font context
                // yet); retry until a real size is measurable instead of
                // clamping to 1x1 forever (blank-terminal bug in tabs).
                let (w, h) = render::measure_cell(&obj_upcast(self), &inner.font.clone());
                if w > 1.0 && h > 1.0 {
                    inner.cell_w = w;
                    inner.cell_h = h;
                }
            }
        }

        /// Resize grid+PTY to fit an allocation. Called from both
        /// `size_allocate` and `snapshot`: the first allocation can arrive
        /// before cell metrics are measurable, leaving cols/rows stuck at
        /// the config defaults (80x24) while the window is larger — the
        /// "terminal only fills part of the window" bug (cols and rows).
        /// Re-checking per snapshot self-heals once metrics exist.
        fn apply_allocation_size(&self, width: i32, height: i32) {
            if width <= 0 || height <= 0 {
                return;
            }
            self.ensure_metrics();
            let (cols, rows, changed) = {
                let mut inner = self.inner.borrow_mut();
                if inner.cell_w <= 1.0 || inner.cell_h <= 1.0 {
                    return;
                }
                let cols = ((width as f64 / inner.cell_w) as u16).max(1);
                let rows = ((height as f64 / inner.cell_h) as u16).max(1);
                let changed =
                    cols as usize != inner.term.columns() || rows as usize != inner.term.rows();
                if changed {
                    inner.term.resize(cols, rows);
                    let max_scroll = inner.term.history_size();
                    if inner.scroll_offset > max_scroll {
                        inner.scroll_offset = max_scroll;
                    }
                    inner.invalidate_text();
                    // Offsets refer to the pre-reflow projection; drop
                    // the selection rather than mis-slice after reflow.
                    inner.selection = None;
                    inner.selection_anchor = None;
                    inner.drag_anchor = None;
                }
                (cols, rows, changed)
            };
            if changed {
                let inner = self.inner.borrow();
                if let Some(session) = inner.session.as_ref() {
                    session.resize(cols, rows);
                }
            }
        }

        /// Absolute line of viewport row 0 given current scroll.
        fn viewport_top(&self, inner: &Inner) -> usize {
            let total = inner.term.total_lines();
            let rows = inner.term.rows();
            let scroll = inner.scroll_offset.min(inner.term.history_size());
            total.saturating_sub(rows + scroll)
        }

        /// 1-based (col, row) cell coordinates for mouse reports.
        fn point_to_cell(&self, x: f64, y: f64) -> (i32, i32) {
            let mut inner = self.inner.borrow_mut();
            if inner.cell_w <= 1.0 {
                let (w, h) = render::measure_cell(&obj_upcast(self), &inner.font.clone());
                if w > 1.0 && h > 1.0 {
                    inner.cell_w = w;
                    inner.cell_h = h;
                }
            }
            let col = (((x.max(0.0) / inner.cell_w.max(1.0)) as i32) + 1).clamp(1, 223);
            let row = (((y.max(0.0) / inner.cell_h.max(1.0)) as i32) + 1).clamp(1, 223);
            (col, row)
        }

        fn point_to_offset(&self, x: f64, y: f64) -> usize {
            let mut inner = self.inner.borrow_mut();
            if inner.cell_w <= 1.0 {
                let (w, h) = render::measure_cell(&obj_upcast(self), &inner.font.clone());
                if w > 1.0 && h > 1.0 {
                    inner.cell_w = w;
                    inner.cell_h = h;
                }
            }
            let col = (x.max(0.0) / inner.cell_w) as usize;
            let row = (y.max(0.0) / inner.cell_h) as usize;
            let top = self.viewport_top(&inner);
            let abs_line = (top + row).min(inner.term.total_lines().saturating_sub(1));
            inner
                .term
                .char_offset(abs_line, col.min(inner.term.columns()))
        }

        fn offset_to_point(&self, offset: u32) -> Option<(f64, f64)> {
            let inner = self.inner.borrow();
            let (abs_line, col) = inner.term.position_of_offset(offset as usize);
            let top = self.viewport_top(&inner);
            if abs_line < top || abs_line >= top + inner.term.rows() {
                return None;
            }
            let row = abs_line - top;
            Some((col as f64 * inner.cell_w, row as f64 * inner.cell_h))
        }

        fn selected_text(&self) -> Option<String> {
            let mut inner = self.inner.borrow_mut();
            let (s, e) = inner.selection?;
            if s == e {
                return None;
            }
            let text = inner.text();
            Some(accessibility::slice_chars(&text, s as u32, e as u32))
        }

        pub fn copy_selection(&self) {
            if let Some(text) = self.selected_text() {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&text);
                }
            }
        }

        fn paste_clipboard(&self) {
            let Some(display) = gdk::Display::default() else {
                return;
            };
            let clipboard = display.clipboard();
            let obj = self.obj().clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok(Some(text)) = clipboard.read_text_future().await {
                    let inner = obj.imp().inner.borrow();
                    let bracketed = inner.term.bracketed_paste();
                    let session_alive = inner.session.is_some();
                    drop(inner);
                    if !session_alive {
                        return;
                    }
                    let mut payload = String::with_capacity(text.len() + 16);
                    if bracketed {
                        payload.push_str("\x1b[200~");
                    }
                    // Bare paste: newlines become carriage returns.
                    for ch in text.chars() {
                        if ch == '\n' {
                            payload.push('\r');
                        } else if ch != '\r' {
                            payload.push(ch);
                        }
                    }
                    let mut payload = payload.into_bytes();
                    if bracketed {
                        payload.extend_from_slice(b"\x1b[201~");
                    }
                    obj.imp().write_input(&payload);
                }
            });
        }

        fn handle_key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
            if debug_enabled() {
                eprintln!(
                    "[pibble] key {key:?} mods={modifiers:?} focus={}",
                    self.obj().has_focus()
                );
            }
            if modifiers.contains(gdk::ModifierType::SHIFT_MASK)
                && !modifiers
                    .intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK)
                && matches!(
                    key,
                    gdk::Key::Left | gdk::Key::Right | gdk::Key::Home | gdk::Key::End
                )
            {
                return self.extend_selection(key);
            }
            // On the alternate screen, paging/scroll keys belong to the
            // application (TUI scrollback), not our scrollback buffer
            // (which is empty there by definition).
            if self.inner.borrow().term.on_alternate_screen() {
                let shift_only = modifiers.contains(gdk::ModifierType::SHIFT_MASK)
                    && !modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                    && !modifiers.contains(gdk::ModifierType::ALT_MASK);
                let seq: Option<&[u8]> = match key {
                    gdk::Key::Page_Up => Some(b"\x1b[5~"),
                    gdk::Key::Page_Down => Some(b"\x1b[6~"),
                    gdk::Key::Up if shift_only => Some(b"\x1b[1;2A"),
                    gdk::Key::Down if shift_only => Some(b"\x1b[1;2B"),
                    _ => None,
                };
                if let Some(seq) = seq {
                    self.write_input(seq);
                    return true;
                }
            }
            let action = translate_with_cursor_mode(
                key,
                modifiers,
                self.inner.borrow().term.application_cursor_keys(),
            );
            // Terminal-level clipboard shortcuts take precedence over
            // kitty encoding (an app requesting disambiguation must not
            // be able to shadow Ctrl+Shift+C/V copy/paste).
            match &action {
                Some(KeyAction::CopySelection) => {
                    self.copy_selection();
                    return true;
                }
                Some(KeyAction::PasteClipboard) => {
                    self.paste_clipboard();
                    return true;
                }
                Some(KeyAction::ScrollLines(delta)) => {
                    let d = *delta;
                    self.scroll_lines(d);
                    return true;
                }
                _ => {}
            }
            // Shift+Up/Down scroll scrollback a line at a time (for
            // trackpad users without a wheel; plain arrows still go to
            // the application as cursor keys).
            if modifiers.contains(gdk::ModifierType::SHIFT_MASK)
                && !modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                && !modifiers.contains(gdk::ModifierType::ALT_MASK)
            {
                match key {
                    gdk::Key::Up => {
                        self.scroll_lines(1);
                        return true;
                    }
                    gdk::Key::Down => {
                        self.scroll_lines(-1);
                        return true;
                    }
                    _ => {}
                }
            }
            // Kitty keyboard protocol: when the application requested
            // disambiguation (flag 1) or report-all-keys (flag 8), encode
            // ambiguous keys as CSI u instead of legacy bytes.
            let kitty_modes = self.inner.borrow().term.keyboard_modes();
            if kitty_modes & 0b1001 != 0 {
                if let Some(bytes) = encode_kitty(key, modifiers, kitty_modes) {
                    self.write_input(&bytes);
                    return true;
                }
            }
            let Some(action) = action else {
                return false;
            };
            match action {
                KeyAction::Input(bytes) => self.write_input(&bytes),
                KeyAction::CopySelection => self.copy_selection(),
                KeyAction::PasteClipboard => self.paste_clipboard(),
                KeyAction::ScrollLines(d) => self.scroll_lines(d),
            }
            true
        }
    }

    /// Open a hyperlink with xdg-open. Only http/https/file URIs without
    /// whitespace or control characters are passed through — OSC 8 URLs are
    /// untrusted input from applications.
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
        } else if debug_enabled() {
            eprintln!("[pibble] hyperlink open refused (scheme/characters): {url:?}");
        }
    }

    fn obj_upcast(w: &TerminalWidgetImp) -> gtk4::Widget {
        w.obj().clone().upcast::<gtk4::Widget>()
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TerminalWidgetImp {
        const NAME: &'static str = "PibbleTerminalWidget";
        type Type = super::TerminalWidget;
        type ParentType = gtk4::Widget;
        type Interfaces = (gtk4::AccessibleText,);

        fn new() -> Self {
            TerminalWidgetImp {
                inner: RefCell::new(Inner {
                    config: Config::default(),
                    term: new_engine(80, 24, 20_000),
                    session: None,
                    scroll_offset: 0,
                    selection: None,
                    selection_anchor: None,
                    drag_anchor: None,
                    cell_w: 0.0,
                    cell_h: 0.0,
                    font: pango::FontDescription::from_string("Monospace 11"),
                    exited: false,
                    text_cache: None,
                    layout_cache: render::LayoutCache::default(),
                    gpu: None,
                    command_blocks: CommandBlocks::new(),
                    blink_on: true,
                    last_pointer: (0.0, 0.0),
                    mouse_forwarded: false,
                    mouse_dragging: false,
                    scroll_adj: None,
                    title: None,
                    focus_announce: None,
                    last_blink: std::time::Instant::now(),
                    presented_rows: std::collections::HashMap::new(),
                    presented_dims: (0, 0),
                    last_damaged_rows: Vec::new(),
                }),
            }
        }
    }

    impl ObjectImpl for TerminalWidgetImp {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.add_css_class("pibble-terminal");
            obj.set_can_focus(true);
            obj.set_focusable(true);
            {
                let weak = obj.downgrade();
                obj.connect_realize(move |_| {
                    if let Some(w) = weak.upgrade() {
                        w.imp().inner.borrow_mut().cell_w = 0.0;
                        w.queue_resize();
                    }
                });
            }
            {
                let focus = gtk4::EventControllerFocus::new();
                let weak = obj.downgrade();
                focus.connect_is_focus_notify(move |ctrl| {
                    let focused = ctrl.is_focus();
                    let Some(w) = weak.upgrade() else { return };
                    if focused {
                        w.add_css_class("pane-focused");
                        // Announce pane focus for screen readers
                        // (Orca/Linda): pending tab-switch message wins,
                        // else the pane's fg process / OSC title.
                        let pending = w.imp().inner.borrow_mut().focus_announce.take();
                        let msg = pending
                            .or_else(|| w.imp().tab_title_text())
                            .unwrap_or_else(|| "Terminal pane".to_string());
                        w.imp().announce_text(&msg);
                        let title = w.imp().inner.borrow().title.clone();
                        if let Some(win) = w.root().and_then(|r| r.downcast::<gtk4::Window>().ok())
                        {
                            win.set_title(title.as_deref().or(Some("Pibble")));
                        }
                    } else {
                        w.remove_css_class("pane-focused");
                    }
                });
                obj.add_controller(focus);
            }
            obj.set_accessible_role(gtk4::AccessibleRole::Terminal);
            obj.update_property(&[
                gtk4::accessible::Property::Label("Pibble terminal"),
                gtk4::accessible::Property::Description(
                    "Interactive terminal. Use Page Up and Page Down for scrollback review.",
                ),
                gtk4::accessible::Property::KeyShortcuts(
                    "Ctrl+Shift+C copy, Ctrl+Shift+V paste, Page Up and Page Down review scrollback",
                ),
                gtk4::accessible::Property::MultiLine(true),
                gtk4::accessible::Property::ReadOnly(false),
            ]);

            let focus = EventControllerFocus::new();
            let weak = obj.downgrade();
            focus.connect_enter(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.imp().report_focus(true);
                }
            });
            let weak = obj.downgrade();
            focus.connect_leave(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.imp().report_focus(false);
                }
            });
            obj.add_controller(focus);

            // Keyboard.
            let keys = EventControllerKey::new();
            let weak = obj.downgrade();
            keys.connect_key_pressed(move |_, keyval, _keycode, modifiers| {
                let Some(w) = weak.upgrade() else {
                    return glib::Propagation::Stop;
                };
                if w.imp().handle_key(keyval, modifiers) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            obj.add_controller(keys);

            // Mouse selection: press anchors, drag extends, release keeps it.
            let clicks = GestureClick::new();
            clicks.set_button(0);
            clicks.set_propagation_phase(gtk4::PropagationPhase::Bubble);
            // Button filter applied in the handler: selection is
            // left-only, but forwarded mouse reports cover all buttons.
            {
                let weak = obj.downgrade();
                clicks.connect_pressed(move |gesture, n_press, x, y| {
                    let _ = n_press;
                    let Some(w) = weak.upgrade() else { return };
                    w.grab_focus();
                    let offset = w.imp().point_to_offset(x, y);
                    // Ctrl+click opens OSC 8 hyperlinks (allowlisted schemes).
                    if gesture.current_event().is_some_and(|ev| {
                        ev.modifier_state()
                            .contains(gdk::ModifierType::CONTROL_MASK)
                    }) {
                        if let Some(url) = w.imp().hyperlink_at_offset(offset) {
                            open_hyperlink(&url);
                            return;
                        }
                    }
                    // Mouse reporting on: the application owns clicks
                    // (Shift+click/drag still selects, like xterm).
                    {
                        let (rep, sgr) = {
                            let inner = w.imp().inner.borrow();
                            (inner.term.mouse_reporting(), inner.term.sgr_mouse())
                        };
                        let shift = gesture.current_event().is_some_and(|ev| {
                            ev.modifier_state().contains(gdk::ModifierType::SHIFT_MASK)
                        });
                        if rep && !shift {
                            let button = match gesture.current_button() {
                                2 => 1,
                                3 => 2,
                                _ => 0,
                            };
                            let (col, row) = w.imp().point_to_cell(x, y);
                            let bytes =
                                crate::app::keys::mouse_report(button, col, row, sgr, false);
                            w.imp().write_input(&bytes);
                            let mut inner = w.imp().inner.borrow_mut();
                            inner.mouse_forwarded = true;
                            inner.mouse_dragging = button == 0;
                            return;
                        }
                        if gesture.current_button() != 1 {
                            return; // selection is left-button only
                        }
                    }
                    let mut inner = w.imp().inner.borrow_mut();
                    inner.drag_anchor = Some(offset);
                    if n_press == 2 {
                        // Double-click: select word at point.
                        let text = inner.text();
                        let (s, e, _) =
                            accessibility::contents_at(&text, offset as u32, Granularity::Word);
                        inner.selection = Some((s as usize, e as usize));
                        inner.selection_anchor = Some(s as usize);
                    } else {
                        inner.selection = Some((offset, offset));
                        inner.selection_anchor = Some(offset);
                    }
                    drop(inner);
                    w.queue_draw();
                });
                let weak_r = obj.downgrade();
                clicks.connect_released(move |gesture, _n_press, x, y| {
                    let Some(w) = weak_r.upgrade() else { return };
                    let (forwarded, dragging, sgr, rep) = {
                        let inner = w.imp().inner.borrow();
                        (
                            inner.mouse_forwarded,
                            inner.mouse_dragging,
                            inner.term.sgr_mouse(),
                            inner.term.mouse_reporting(),
                        )
                    };
                    let _ = dragging;
                    if forwarded && rep {
                        let button = match gesture.current_button() {
                            2 => 1,
                            3 => 2,
                            _ => 0,
                        };
                        let (col, row) = w.imp().point_to_cell(x, y);
                        let bytes = crate::app::keys::mouse_report(button, col, row, sgr, true);
                        w.imp().write_input(&bytes);
                    }
                    let mut inner = w.imp().inner.borrow_mut();
                    inner.mouse_forwarded = false;
                    inner.mouse_dragging = false;
                });
            }
            obj.add_controller(clicks);

            let drag = GestureDrag::new();
            drag.set_button(1);
            {
                let weak = obj.downgrade();
                drag.connect_drag_begin(move |_, x, y| {
                    let Some(w) = weak.upgrade() else { return };
                    w.grab_focus();
                    if w.imp().inner.borrow().mouse_forwarded {
                        return; // press was forwarded to the application
                    }
                    let offset = w.imp().point_to_offset(x, y);
                    let mut inner = w.imp().inner.borrow_mut();
                    if inner.drag_anchor.is_none() {
                        inner.drag_anchor = Some(offset);
                    }
                    drop(inner);
                    w.queue_draw();
                });
            }
            {
                let weak = obj.downgrade();
                drag.connect_drag_update(move |_, x, y| {
                    let Some(w) = weak.upgrade() else { return };
                    if w.imp().inner.borrow().mouse_forwarded {
                        // Forward motion reports while the left button is
                        // held (mode 1002/1003), else stay silent.
                        let (dragging, motion, sgr) = {
                            let inner = w.imp().inner.borrow();
                            (
                                inner.mouse_dragging,
                                inner.term.mouse_motion_reporting(),
                                inner.term.sgr_mouse(),
                            )
                        };
                        if dragging && motion {
                            let (col, row) = w.imp().point_to_cell(x, y);
                            let bytes = crate::app::keys::mouse_report(32, col, row, sgr, false);
                            w.imp().write_input(&bytes);
                        }
                        return;
                    }
                    let offset = w.imp().point_to_offset(x, y);
                    let mut inner = w.imp().inner.borrow_mut();
                    if let Some(anchor) = inner.drag_anchor {
                        inner.selection = Some((anchor.min(offset), anchor.max(offset)));
                        inner.selection_anchor = Some(anchor);
                    }
                    drop(inner);
                    w.queue_draw();
                    if let Ok(at) = w.clone().dynamic_cast::<gtk4::AccessibleText>() {
                        at.update_selection_bound();
                    }
                });
            }
            {
                let weak = obj.downgrade();
                drag.connect_drag_end(move |_, _, _| {
                    if let Some(w) = weak.upgrade() {
                        if w.imp().inner.borrow().mouse_forwarded {
                            w.imp().inner.borrow_mut().mouse_dragging = false;
                            return;
                        }
                        w.imp().inner.borrow_mut().drag_anchor = None;
                        if let Ok(at) = w.clone().dynamic_cast::<gtk4::AccessibleText>() {
                            at.update_selection_bound();
                        }
                    }
                });
            }
            obj.add_controller(drag);

            // Wheel scrolling through scrollback.
            let scroll = EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
            let weak = obj.downgrade();
            {
                let motion = gtk4::EventControllerMotion::new();
                let weak_m = obj.downgrade();
                motion.connect_motion(move |_, x, y| {
                    if let Some(w) = weak_m.upgrade() {
                        w.imp().inner.borrow_mut().last_pointer = (x, y);
                    }
                });
                obj.add_controller(motion);
            }
            scroll.connect_scroll(move |_, _dx, dy| {
                let Some(w) = weak.upgrade() else {
                    return glib::Propagation::Stop;
                };
                // GTK dy<0 is wheel-up (toward older scrollback => larger
                // offset); dy>0 is wheel-down (toward the live bottom).
                // (Previously inverted: wheel-up saturated at the bottom
                // and appeared completely dead.)
                // Mouse reporting on: the application owns the wheel.
                // Forward as SGR (1006) or X10 mouse press events using
                // the last known pointer position.
                {
                    let inner = w.imp().inner.borrow();
                    if inner.term.mouse_reporting() {
                        let sgr = inner.term.sgr_mouse();
                        let (x, y) = inner.last_pointer;
                        let (cw, ch) = (inner.cell_w.max(1.0), inner.cell_h.max(1.0));
                        let col = (((x / cw) as i32) + 1).clamp(1, 223);
                        let row = (((y / ch) as i32) + 1).clamp(1, 223);
                        drop(inner);
                        let button = if dy < 0.0 { 64 } else { 65 };
                        let bytes = if sgr {
                            format!("\x1b[<{};{};{}M", button, col, row).into_bytes()
                        } else {
                            vec![
                                0x1b,
                                b'[',
                                b'M',
                                (button + 32) as u8,
                                (col + 32) as u8,
                                (row + 32) as u8,
                            ]
                        };
                        w.imp().write_input(&bytes);
                        return glib::Propagation::Stop;
                    }
                    if inner.term.on_alternate_screen() {
                        // No mouse reporting + alt screen: nothing to
                        // scroll in our buffer; let the event pass on.
                        return glib::Propagation::Proceed;
                    }
                }
                let lines = if dy < 0.0 {
                    3
                } else if dy > 0.0 {
                    -3
                } else {
                    0
                };
                if lines != 0 {
                    w.imp().scroll_lines(lines);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            obj.add_controller(scroll);
        }
    }

    impl WidgetImpl for TerminalWidgetImp {
        fn snapshot(&self, gtk_snapshot: &gtk4::Snapshot) {
            self.ensure_metrics();
            // Self-heal grid size if the first allocation raced metric
            // measurement (cols/rows stuck at config defaults).
            self.apply_allocation_size(self.obj().width(), self.obj().height());
            if debug_enabled() {
                let inner = self.inner.borrow();
                eprintln!(
                    "[pibble] snapshot alloc={}x{} cell={:.1}x{:.1} cols={} rows={} hist={}",
                    self.obj().width(),
                    self.obj().height(),
                    inner.cell_w,
                    inner.cell_h,
                    inner.term.columns(),
                    inner.term.rows(),
                    inner.term.history_size()
                );
            }
            // Fill the whole allocation first so leftover pixels (allocation not
            // a whole number of cells) show the theme background, not the
            // window's default background.
            {
                let obj = self.obj();
                let w = obj.width() as f32;
                let h = obj.height() as f32;
                if w > 0.0 && h > 0.0 {
                    let (r, g, b) = crate::terminal::DEFAULT_BG.to_f32();
                    gtk_snapshot.append_color(
                        &gdk::RGBA::new(r, g, b, 1.0),
                        &graphene::Rect::new(0.0, 0.0, w, h),
                    );
                }
            }
            let (snap, font, cell_w, cell_h, selection, exited, cursor_on) = {
                let inner = self.inner.borrow();
                (
                    inner.term.snapshot(inner.scroll_offset),
                    inner.font.clone(),
                    inner.cell_w,
                    inner.cell_h,
                    inner.selection,
                    inner.exited,
                    inner.blink_on,
                )
            };
            let use_cache = std::env::var_os("PIBBLE_NO_LAYOUT_CACHE").is_none();
            let gpu_enabled = std::env::var_os("PIBBLE_RENDERER").is_some_and(|v| v == "gpu");
            let widget_obj = obj_upcast(self);
            let mut inner = self.inner.borrow_mut();
            let damaged = inner.record_presented(&snap);
            if debug_enabled() {
                eprintln!("[pibble] damaged rows: {damaged:?}");
            }
            let mut painted = false;
            if gpu_enabled {
                let crate::app::terminal_widget::Inner {
                    gpu: gpu_field,
                    layout_cache,
                    ..
                } = &mut *inner;
                let gpu = gpu_field.get_or_insert_with(Default::default);
                let cache = use_cache.then_some(layout_cache);
                painted = gpu.paint(
                    gtk_snapshot,
                    &widget_obj,
                    &snap,
                    &font,
                    cell_w,
                    cell_h,
                    selection,
                    cursor_on,
                    cache,
                );
                if !painted && debug_enabled() {
                    eprintln!("[pibble] gpu paint fell back to GSK");
                }
            }
            if !painted {
                render::paint(
                    gtk_snapshot,
                    &widget_obj,
                    &snap,
                    &font,
                    cell_w,
                    cell_h,
                    selection,
                    exited,
                    cursor_on,
                    use_cache.then_some(&mut inner.layout_cache),
                );
            }
        }

        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            self.ensure_metrics();
            let inner = self.inner.borrow();
            let (cols, rows) = (inner.term.columns(), inner.term.rows());
            let (cw, ch) = if inner.cell_w > 1.0 {
                (inner.cell_w, inner.cell_h)
            } else {
                (8.0, 16.0) // pre-realize fallback; corrected on realize
            };
            let w = (cols as f64 * cw) as i32;
            let h = (rows as f64 * ch) as i32;
            match orientation {
                gtk4::Orientation::Horizontal => (w, w, -1, -1),
                gtk4::Orientation::Vertical => (h, h, -1, -1),
                _ => (w, w, h, h),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            self.parent_size_allocate(width, height, _baseline);
            self.apply_allocation_size(width, height);
        }
    }

    impl AccessibleTextImpl for TerminalWidgetImp {
        fn attributes(
            &self,
            _offset: u32,
        ) -> Vec<(AccessibleTextRange, glib::GString, glib::GString)> {
            // Terminal cells have no per-run text attributes yet. Keep this
            // explicit instead of falling through to a parent interface.
            Vec::new()
        }

        fn default_attributes(&self) -> Vec<(glib::GString, glib::GString)> {
            let inner = self.inner.borrow();
            let family = inner
                .font
                .family()
                .map(|name| name.to_string())
                .unwrap_or_else(|| "Monospace".to_string());
            vec![
                (
                    glib::GString::from("font-family"),
                    glib::GString::from(family),
                ),
                (
                    glib::GString::from("font-size"),
                    glib::GString::from(inner.font.size().to_string()),
                ),
                (
                    glib::GString::from("editable"),
                    glib::GString::from("false"),
                ),
            ]
        }

        fn contents(&self, start: u32, end: u32) -> Option<glib::Bytes> {
            let mut inner = self.inner.borrow_mut();
            let slice = inner.with_text(|text| accessibility::slice_chars(text, start, end));
            Some(glib::Bytes::from_owned(slice.into_bytes()))
        }

        fn contents_at(
            &self,
            offset: u32,
            granularity: gtk4::AccessibleTextGranularity,
        ) -> Option<(u32, u32, glib::Bytes)> {
            let g = match granularity {
                gtk4::AccessibleTextGranularity::Character => Granularity::Char,
                gtk4::AccessibleTextGranularity::Word => Granularity::Word,
                gtk4::AccessibleTextGranularity::Line => Granularity::Line,
                gtk4::AccessibleTextGranularity::Paragraph => Granularity::Paragraph,
                gtk4::AccessibleTextGranularity::Sentence => Granularity::Sentence,
                _ => Granularity::Char,
            };
            let mut inner = self.inner.borrow_mut();
            let (s, e, sub) = inner.with_text(|text| accessibility::contents_at(text, offset, g));
            Some((s, e, glib::Bytes::from_owned(sub.into_bytes())))
        }

        fn caret_position(&self) -> u32 {
            self.inner.borrow().term.caret_offset()
        }

        fn selection(&self) -> Vec<AccessibleTextRange> {
            match self.inner.borrow().selection {
                Some((s, e)) if e > s => {
                    vec![AccessibleTextRange::new(s, e - s)]
                }
                _ => Vec::new(),
            }
        }

        fn extents(&self, start: u32, end: u32) -> Option<graphene::Rect> {
            self.ensure_metrics();
            let (x1, y1) = self.offset_to_point(start)?;
            let (x2, y2) = self.offset_to_point(end).unwrap_or((x1, y1));
            let cell_h = self.inner.borrow().cell_h;
            Some(graphene::Rect::new(
                x1.min(x2) as f32,
                y1.min(y2) as f32,
                (x2 - x1).abs().max(1.0) as f32,
                cell_h.max(y2 - y1).max(1.0) as f32,
            ))
        }

        fn offset(&self, point: &graphene::Point) -> Option<u32> {
            Some(self.point_to_offset(point.x() as f64, point.y() as f64) as u32)
        }
    }
}

glib::wrapper! {
    pub struct TerminalWidget(ObjectSubclass<imp::TerminalWidgetImp>)
        @extends gtk4::Widget, gtk4::AccessibleText, gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for TerminalWidget {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl TerminalWidget {
    pub fn active_task_name(&self) -> Option<String> {
        self.imp().active_task_name()
    }
    pub fn configure(&self, config: Config) {
        self.imp().configure(config)
    }
    pub fn start(&self) {
        self.imp().start()
    }
    pub fn start_with_command(&self, command: Option<&[String]>) {
        self.imp().start_with_command(command)
    }
    pub fn terminate(&self) {
        self.imp().terminate()
    }
}
