# Pibble Phase 1 — production application foundation

Date: 2026-12-11. Status: implemented and smoke-tested; see Limitations.

Phase 1 creates the first real application in the repository root crate,
without touching the Phase 0 spikes in `spikes/` (the terminal spike remains
available as flake package `terminal-spike`; the default package is now the
application).

## Architecture as built

```text
shell process ⇄ PTY (portable-pty)
  reader thread ──► SessionEvent channel ──► GTK poll (8 ms, coalesced)
  writer thread ◄── input channel          │
  waiter thread ──► Exited event           ▼
                              TerminalState (alacritty_terminal Term)
                                │  snapshots   │  text projection
                                ▼              ▼
                    render::paint (GSK/Pango)  GtkAccessibleText (widget)
```

- `src/terminal/` — owns the `Term` grid; exposes `Snapshot` (rows of styled
  cells with global char offsets), `all_text()` (scrollback + screen,
  `'\n'`-joined, trailing-space-trimmed), caret/offset mapping. Wide cells
  count as one char in text offsets; spacer cells contribute nothing.
  No GTK or PTY dependency.
- `src/pty/` — `Session`: reader/writer/waiter threads, unbounded input
  queue, resize via the master PTY, `terminate()` via the child killer.
  Shell resolution: config `shell` → `$SHELL` → `bash` → `sh` on `PATH`.
  Spawned in the application's current directory. A conventional PTY merges
  stdout/stderr; nothing here claims otherwise.
- `src/render/` — pure `group_runs()` (styled contiguous runs; wide-char
  columns counted via engine spacer cells) plus the snapshot painter:
  background rects + one Pango layout per run, selection colours, cursor
  block, process-exited banner.
- `src/accessibility/` — pure char-offset helpers: contents slicing,
  contents-at for Char/Word/Line (Sentence/Paragraph approximate).
- `src/app/terminal_widget.rs` — thin GTK widget: event controllers
  (keyboard, mouse select/word-select, wheel), size-allocate → grid and PTY
  resize, PTY event polling with *coalesced* accessible updates (one
  contents-change + caret update per poll batch, not per character),
  `GtkAccessibleText` (contents, contents-at, caret, selection, extents,
  offset-at-point). GTK ≥ 4.16 is required at build time by the gtk4-rs
  `v4_16` feature (extents/offset vfuncs).
- `src/app/keys.rs` — pure keyval+modifiers → bytes/actions translation.
  Ctrl+C is a control byte (SIGINT via the line discipline); copy/paste are
  Ctrl+Shift+C/V (or Shift+Insert). Page Up/Down scroll scrollback.
- `src/config/` — minimal `key = value` TOML-ish parser (font, shell,
  columns, rows, scrollback); invalid entries fall back to defaults.

## Verification performed

- `cargo test` — 21 unit tests + 8 integration tests pass: terminal model
  (grid, scrollback cap, alt screen, resize, wide/combining chars, caret
  offsets, snapshot offsets vs text), accessibility helpers, key
  translation, config parsing, render run-grouping, shell resolution; PTY
  integration against real `/bin/sh` (spawn, output, resize reaches `stty`,
  input reaches the process, terminate reaps the child).
- `nix build .#default` succeeds (see flake notes below); the Nix-built
  binary was smoke-tested.
- GUI smoke test under Xvfb + Openbox (in `nix develop`, screenshot taken):
  window renders the shell prompt, typed commands execute and display
  output, `pwd` shows the inherited cwd, Alt+F4 closes the app and the
  shell child is gone afterwards (no orphan). Typing `exit` in the shell
  shows the process-exited banner.
- AT-SPI (host Wayland session, `pyatspi`): the widget appears as role
  `terminal`, label "Pibble terminal", exposing the live shell prompt as
  text with a moving caret.

## Limitations (honest)

- **Orca compatibility is NOT claimed.** AT-SPI text/caret retrieval with
  `pyatspi` works, and the accessibility validation showed Orca reacting to a
  similar widget, but a full Orca keyboard workflow (focus speech, line/
  word review, selection review, braille) against this widget has not been
  run. This remains the Phase 3 acceptance gate from the architecture doc.
- **Device replies/title/bell (fixed in engine Stage 1, see
  `engine-stage-1.md`):** cursor-position/DA/DECRQM replies now flow back
  to the PTY, OSC titles reach the window. Colour/size *queries* are
  surfaced as events but not yet answered; OSC 52 clipboard store/load is
  denied by default pending a consent policy; bell is log-only.
- **No shaped-run caching (layout cache added in paused Phase 1.1 work).** Every frame re-shapes every row with Pango.
  Phase 0 measured ~0.65 ms snapshot construction for 40 simple rows and
  ~4 ms for Unicode-heavy rows; caching keyed by style/text is future work
  gated on real presentation measurements (none exist yet).
- **Cell metrics come from `M` advance/line height.** Ligatures spanning
  cells, ZWJ emoji clusters (engine stores them as separate wide cells,
  see the current engine tests), and bidi visual reordering will misalign; text offsets
  stay correct, glyph placement is approximate.
- **Input queue is unbounded** (PTY writer channel) — no backpressure if a
  program outputs faster than the UI consumes; the reader channel is
  drained every 8 ms and coalesced, but a sustained flood can grow memory.
- **Shutdown kills the direct shell child only.** Grandchildren in other
  process groups (e.g. a shell that double-forks) can outlive window close;
  process-group signalling is future work. (Closing the window over a PTY
  whose master fd closes normally SIGHUPs the foreground group.)
- **Clipboard paste is basic**: bracketed-paste wrapping when the
  application requested it, newlines → CR otherwise; no sanitisation of
  other control characters beyond CR stripping.
- **Accessibility text is the whole scrollback** (up to the configured cap,
  default 20,000 lines). `get_contents` for huge ranges is O(n); bounded/
  windowed exposure is future work (Phase 0 architecture §6).
- **No scrollbar widget** (wheel/PageUp/PageDown only), **no cursor
  blink**, one fixed theme, minimal config. Multiplexing, Lua, images,
  remote transports: not in Phase 1 by design.
- **Nix users beware**: inside `nix develop`, `$SHELL` is Nix's plain bash
  (built without readline), whose prompt prints literal `\[`/`\]` in *any*
  terminal. Launching from a desktop session uses your configured shell
  (e.g. `bash-interactive`) and is unaffected; this is a shell packaging
  property, not a rendering bug (verified by capturing raw PTY bytes).
- **Repository hygiene**: the git repository still has no commits; Phase 1
  code is in the working tree. Commit and choose a project license before
  publishing (both flagged since Phase 0).

## Flake changes

`default` now builds the application (`./Cargo.lock`); `terminal-spike`
keeps the Phase 0 package; `checks.pibble` is the application build;
devShell adds `xorg-server`, `xprop`, `dbus` for headless GUI smoke tests.
