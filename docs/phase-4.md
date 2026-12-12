# Phase 4 — terminal environment (record)

Date: 2026-12-12. Tabs, splits, workspace persistence, search,
command navigation, command palette, Lua actions. One split level per
tab in this iteration (arbitrary recursive split trees are future work).

## Implemented

- **Tabs**: `GtkNotebook`, Ctrl+Shift+T new, Ctrl+Shift+W close,
  Ctrl+Tab next; header buttons mirror the shortcuts. Closing the last
  tab closes the window; all shell children are terminated on close.
- **Splits**: one `GtkPaned` per tab — Ctrl+Shift+S side-by-side,
  Ctrl+Shift+H stacked, toggle off by repeating. (Reparenting must
  unparent the primary from the notebook first; found via smoke test.)
- **Workspace persistence**: layout only (`workspace.toml` in the config
  dir: tab count + split orientation per tab) — saved on every
  structural change, restored at startup. No process state, credentials,
  or environment are persisted.
- **Search**: Ctrl+Shift+F (or Search button) opens a search bar;
  typing jumps to the next match (wrapping), Previous/Next buttons,
  Enter = next, Escape closes and refocuses the terminal. Matches
  select the text (visible highlight + AT-SPI selection) and scroll it
  into view.
- **Command navigation**: Alt+Up/Down jump between OSC 133 prompt
  starts (the Phase 3 index), selecting the prompt line and announcing
  line number + exit code to assistive tech.
- **Command palette**: Ctrl+Shift+P / Commands button — builtin actions
  plus Lua actions, keyboard navigable.
- **Lua actions** (`mlua`, vendored Lua 5.4): config key
  `lua_actions = /path/to/actions.lua`; file defines
  `actions.<name> = function() ... end`. API: `pibble.new_tab()`,
  `pibble.close_tab()`, `pibble.split(vertical)`, `pibble.type(text)`,
  `pibble.goto_command(backwards)`, `pibble.find(needle)`. Actions
  appear in the palette as `Lua: <name>`. io/os/debug/package globals
  are removed as defence-in-depth, but this is trusted user config
  code with the same trust as a shell rc file — not a sandbox boundary.

Two layout bugs were found by the Xvfb smoke test and fixed: terminals
in a notebook/box need expand flags (height was allocated 0), and
pre-realize cell measurement must be retried (not clamped to 1x1)
after realize.

## Verification

- Xvfb smoke (debug binary): Ctrl+Shift+T spawns a second shell
  (child count 1→2), Ctrl+Shift+S spawns a third (→3) with both panes
  rendering (screenshot), search bar finds text, Alt+F4 exits with all
  children gone. Workspace file observed on disk
  (`tab0=none`, `tab1=horizontal`).
- Lua smoke (isolated XDG config): palette lists `Lua: hello` /
  `Lua: splitter`; activating `hello` types and executes
  `echo lua-action-ran` in the shell (screenshot).
- Full test suite, clippy, fmt, `nix build` green (see commit).

## Not yet

Recursive/arbitrary split trees; tab drag-reorder/tearing; session
restore of running processes (impossible by design — layout only);
Lua hot-reload; OSC 133 `aid` capture.
