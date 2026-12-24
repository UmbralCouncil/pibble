# Pibble capabilities

What Pibble (v0.1.5, post-GTK-drop) does today, organized by subsystem.
Companion: [audit-2026-12-14.md](audit-2026-12-14.md) for known issues.

## Architecture at a glance

One binary (`pibble`, `src/frontend/main.rs`) on a library split into
Layers with no upward dependencies:

| Layer | Location | Role |
|---|---|---|
| Terminal engine | `src/terminal/` | VT state, grid, scrollback, reflow, text projections. No GTK, no PTY. |
| PTY | `src/pty/` | Process lifecycle, threaded reader/writer/waiter. No GTK, no parsing. |
| Frontend | `src/frontend/` | winit window, wgpu renderer, input, AccessKit tree, tmux panes |
| Config | `src/config/` | `config.toml` parser (frontend-neutral) |
| Accessibility helpers | `src/accessibility/` | Pure text/offset math shared by the a11y tree |
| Command blocks | `src/command_blocks.rs` | OSC 133 semantic command tracking |
| UI contracts | `src/ui.rs` | Frontend-neutral top-bar/palette action definitions |

Tmux is enabled by default for detachable panes. In `pibble config`, choose
**Terminal settings → Use tmux for detachable sessions** to enable or disable
it, then restart Pibble. `tmux = false` opens local shells and SSH in direct
PTYs. Direct and tmux layouts have separate workspace files, so toggling the
setting preserves the saved tmux session mapping. Direct shells end when
their panes close. The Sessions button and explicit `--session` command
remain available for attaching to tmux sessions.

## Terminal engine

- Main + alternate screen buffers, DECSC save/restore per buffer, capped
  scrollback (`VecDeque` with eviction), autowrap with pending-wrap state,
  insert mode, scroll regions + origin mode, custom/default tab stops,
  G0–G3 charsets (incl. DEC special graphics), DECALN, RIS reset.
- Full CSI cursor/erase/insert/delete/scroll/tab operation set, driven by
  the pinned `vte` 0.15 parser behind a replaceable `Handler` surface.
- SGR: bold, dim, italic, underline, blink, inverse, hidden, strike;
  foreground/background as named colors, 256-color palette, or RGB.
- Unicode: wide (CJK) cells and combining/zero-width attachment at the
  cell level; all text offsets are Unicode-scalar counts (matching
  `GtkAccessibleText`/AccessKit character offsets), with wide-spacer
  filler cells contributing no characters.
- Resize reflow of wrapped logical lines (history + screen) with cursor
  remapping; the inactive buffer is truncate/padded only.
- Projections for renderers and accessibility: visible `Snapshot` with
  per-row content generations (damage tracking), `all_text`, `line_text`,
  char↔(line,col) offset conversions, caret offset in scalar counts.
- Replies generated in-engine: cursor position (CPR), device attributes
  (DA1/DA2), mode reports (DECRPM), text-area size in chars and pixels
  (XTWINOPS), OSC 4/10/11/12 color queries, modifyOtherKeys and kitty
  keyboard mode stack reports. Cursor style/mouse-cursor/SCP are no-ops.

## Protocols surfaced to applications

- **Sixel graphics** — inline RGB/HLS palette images, repeat encoding,
  raster dimensions, transparency, and sixel bands. Images follow scrollback,
  are clipped to their pane, and are exposed as labeled images through
  AccessKit. The current decoder uses square pixels and a 256-color palette,
  with a 2048×2048 pixel limit, a 4 MiB encoded payload limit, and a combined
  64 MiB / 256-placement retention budget. Reaching the retention budget
  clears older images. A tmux build with Sixel support can forward images;
  restoring previously printed images after detaching and reattaching is
  not guaranteed. Applications may need to redraw them.

- **OSC 0/2** window titles (+ CSI 22/23t title stack).
- **OSC 8 hyperlinks** — stored per cell; click-to-open is not implemented
  in the frontend (inert display metadata today).
- **OSC 52 clipboard** — store/load events; **deny-by-default**, gated by
  `clipboard_from_apps = true` in config. Bracketed paste is emitted when
  the application requests it, with ESC stripped from pasted content.
- **OSC 133 shell integration** — prompt/command/output/finished markers
  with exit codes; drives command-block navigation (Alt+↑/↓ and palette).
- **Kitty keyboard protocol** — flags 1 (disambiguate) and 8 (report all)
  are encoded (`CSI u`); progressive-enhancement bits beyond that are not
  emitted (see audit F-09).
- **Mouse reporting** 1000/1002/1003 + SGR 1006 encoding, forwarded from
  real mouse input (see Scrollbar for tmux-backed panes);
  real mouse input; focus reporting (1004); application cursor keys.
- **Synchronized output (2026)** buffering handled inside the parser.

## PTY layer

- `TERM=xterm-256color`, inherited cwd, shell resolution:
  explicit config → `PIBBLE_SHELL`/`$SHELL` → `PATH` (`bash`→`sh`).
- Reader/writer/waiter threads with bounded queues (256 events × 8 KiB
  read chunks, 64 queued writes) and documented blocking backpressure;
  a dropped-input counter makes overflow observable instead of silent.
- Winsize resize, foreground-process detection (`TIOCGPGRP` + `/proc`)
  used for tab titles and close-confirmation task detection.
- `terminate`: SIGHUP+SIGTERM to the `/proc`-discovered descendant tree
  and process group, escalating to SIGKILL after 300 ms; the direct child
  is always reaped by the waiter thread (no zombies).

## Windowing, tabs, and split panes

- Tabs (windowed tab bar when many), each with independent PTYs, history,
  selection, titles (OSC title or foreground process), and accessibility
  identity. Ctrl+Tab / Ctrl+Shift+Tab cycle; tabs announce on switch.
- Split panes per tab: nested tree, **depth ≤ 3, ≤ 4 panes per tab**.
  Splitting again in the same
  direction as the parent split unsplits (toggle-collapse).
- Commands: split side-by-side (Ctrl+Shift+S), split stacked
  (Ctrl+Shift+H), close pane (Ctrl+Alt+W; closing the last pane closes
  the tab), directional focus (Ctrl+Arrows), split resize
  (Ctrl+Alt+Arrows, ±0.05 steps clamped 0.15–0.85), divider drag with
  the mouse, click-to-focus panes.
- Closing a tab/pane/window with a non-shell foreground task asks first
  (task name shown); tmux-backed panes are detected via
  `pane_current_command`. Closing a tmux pane via detach keeps its
  session alive; closing via the close commands kills it.
- Layout persistence: `vulkan-workspace.toml` (active tab, pane trees,
  focus position, tmux session names) saved on structural/focus changes
  and restored at startup by reattaching to surviving tmux sessions.
  With tmux disabled, `direct-workspace.toml` restores the layout with
  freshly spawned shells; direct shell processes do not survive closing.

## Top bar, search, palette, SSH

One-row tab bar with button chrome, all clickable and exposed as
AccessKit buttons:

- **Tabs** (6-cell slots, windowed to fit) and **+** new tab.
- **Split** — split focused pane side-by-side (toggle-unsplit applies).
- **Search** — incremental search of the focused pane's full retained
  history: live match highlighting (current match emphasized), Enter /
  Shift+Enter or ↑/↓ to step, scroll-jump to matches, Esc closes.
  Keyboard: Ctrl+Shift+F.
- **Cmds** — command palette: New/Close Tab, Split ×2, Close Pane,
  Focus ×4, Search, SSH…, Copy, Paste, plus Lua actions. ↑/↓, letter
  jump-to, Enter, Esc; mouse-clickable rows. Keyboard: Ctrl+Shift+P.
- **SSH** — opens an SSH tab: to the configured `ssh =` host if set,
  otherwise prompts for a host inline (validated charset). Named
  `profile.<name> = host [port]` entries are offered by the SSH picker
  (`pibble --ssh-picker`), which execs `ssh -p <port> -- <host>`.

## Tmux session management

- `pibble --session NAME` (`[A-Za-z0-9_-]`, ≤64 chars): attach-or-create
  a named tmux session; every pane in that window gets its own derived
  persistent session (`<base>-<pid>-<time>-<n>`) reattached on restore.
- **Sessions dialog** (`pibble --sessions`): list tmux sessions (id,
  name, windows, clients), Attach (replaces the pane process), Kill
  with confirmation.
- Pane detach/reattach: detach removes the pane but keeps its tmux
  session (recorded in the workspace file); reattach pops the last
  detached pane into a new tab. Only meaningful in `--session` mode.

## Accessibility

AccessKit tree (bridges to AT-SPI2 on Linux):

- Window → TabList (tabs + top-bar buttons), optional search/prompt
  text box or palette listbox, then **one Terminal node per visible
  pane** — each with per-row text runs (character lengths, word starts,
  character positions/widths), its own selection and caret, bounds
  offset to the pane's rect, and a polite live label
  ("Terminal pane X of Y, tab A of B").
- Tab/pane switches announce via focus moves and labels; content-change
  announcements are coalesced per output batch, never per character.
- Known limits are tracked in the audit (focus reset policy, word-start
  truncation past 255 chars/line, no scrollback exposure, no hyperlink
  nodes) — see [audit-2026-12-14.md](audit-2026-12-14.md) F-06..F-08.

## Rendering

- **Vulkan-first wgpu renderer** (`src/frontend/renderer.rs`,
  `grid.wgsl`): glyph atlas texture, instanced quads for cells/glyphs/
  cursor/dividers, per-frame damage via `dirty` flag (idle = no frames,
  no GPU usage).
- Adapter selection is a fallback chain: `WGPU_BACKEND` env →
  Vulkan+GL primary → GL → forced software adapter (llvmpipe/lavapipe),
  so the terminal renders on GPU-less machines. Adapter choice is
  logged at startup (name, backend, device type).
- Glyph shaping via rustybuzz, rasterization via fontdue; color emoji
  via embedded bitmap strikes. The former GSK/GLShader spike renderer
  was removed with the GTK frontend.
- Latency tooling: `--bench-latency` (20 warmup + 200 samples,
  PTY→present timings, percentile report).

## Lua actions

- `lua_actions = <path>` config points at a Lua 5.4 file (mlua, vendored).
  Define `actions.<name> = function(ctx) … end`; entries appear in the
  command palette as `Lua: <name>`.
- API (`pibble.*`): `new_tab()`, `close_tab()`, `split(vertical)`,
  `type(s)`, `find(s)`, `goto_command(back)`, `select_tab(n)`,
  `focus_pane(n)`; context `ctx.tab`, `ctx.tab_count`, `ctx.pane`,
  `ctx.pane_count`, `ctx.title`.
- The Lua file runs with the same trust as a shell rc file; it is not a
  sandbox and has no execution budget (see audit F-13).

## CLI and configuration

`pibble config` offers a logo toggle and theme presets (dark, light,
AMOLED, Solarized Dark, Solarized Light). Appearance → Colors edits each
theme color as a hex value. The config file accepts `logo = false`,
`theme = "solarized-dark"`, and `theme.bg = "#002b36"` style overrides.
Appearance settings update open windows automatically. Ctrl+Plus and
Ctrl+Minus change text size in the current Pibble process.

Pane header strips and visible split divider bars are removed. The
focused pane's thin outline remains.

CLI (`src/frontend/main.rs`):

- `pibble` — restore workspace or spawn the configured shell/SSH.
- `pibble <program> [args…]` / `pibble -- <program>…` — run a program in
  the first pane (new tabs/splits still use the configured shell).
- `pibble --session NAME`, `pibble config` (settings editor),
  `pibble --ssh-picker`, `pibble --sessions`, `pibble --smoke-test`
  (CI round-trip), `pibble --bench-latency`, `--latency-echo` (child).

Config (`$XDG_CONFIG_HOME/pibble/config.toml`): `font`, `columns` (80),
`rows` (24), `scrollback` (20000), `shell`, `ssh`, `clipboard_from_apps`
(false), `tmux` (true), `lua_actions`, `profile.<name> = host [port]`. Invalid values
fall back to defaults. Environment: `SHELL`/`PIBBLE_SHELL`,
`PIBBLE_PREVIEW_FONT` (font file override), `WGPU_BACKEND`.

## Scrollbar

Every pane with scrollback shows a scrollbar overlaid on its right edge
(track + thumb sized to the viewport fraction), in the focused pane's
accent when focused. It is driven by whichever layer owns the history:

- Direct-shell panes: the engine's own scrollback (`history_size` /
  `scroll_offset` from the snapshot).
- Tmux panes (the normal case): tmux's copy-mode position, queried via
  `display-message` (`history_size`, `scroll_position`,
  `pane_in_mode`, polled at 4 Hz). Dragging the thumb, clicking the
  track (page up/down), mouse wheel, and Shift+PageUp/PageDown enter
  copy mode and scroll it via batched `send-keys -X` commands; typing
  or reaching the bottom exits copy mode again. On the alternate
  screen with a direct shell, the scrollbar hides and the application
  draws its own.
- Accessibility: a `ScrollBar` node per pane with bounds, orientation,
  and numeric value (0 = oldest, 100 = live bottom).

## Clipboard and mouse

- Copy Ctrl+Shift+C / Ctrl+Shift+Insert; paste Ctrl+Shift+V /
  Shift+Insert (bracketed-paste aware, ESC-stripped when bracketed).
- Selection by drag (Shift bypasses application mouse reporting),
  double-click word selection in the GSK heritage behavior replaced by
  drag-only in the native frontend; click pane to focus.
- Wheel scrolls scrollback (or forwards to the application under mouse
  reporting); Shift+PageUp/PageDown and Shift+↑/↓ scroll when the
  application is not on the alternate screen.

## Packaging

- Cargo features: `native-ui` (default; winit/wgpu frontend),
  `vulkan-preview` deps are the same frontend stack under the old
  example name. `--no-default-features` builds the library only
  (terminal/pty/config) with no UI dependencies.
- `packaging/build-all.sh` builds all 8 release artifacts (Nix x, Debian,
  Fedora, Arch × amd64+arm64) in distro containers, with per-target
  content-hash build caching in `dist/.stamps/`; `build-distro.sh`
  derives versions from `Cargo.toml` at build time.
- Runtime deps of the shipped binary: a Wayland/X11 compositor, a
  Vulkan ICD or EGL (mesa llvmpipe suffices), fontconfig (`fc-match`)
  for font-family lookup, tmux when detachable sessions are enabled,
  OpenSSH for SSH panes.
