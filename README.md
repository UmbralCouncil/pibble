# Pibble

An accessibility-first terminal emulator for Linux. Rust + GTK 4 +
`alacritty_terminal`, with the logical terminal state kept independent of
rendering and of the PTY transport.

**Status: Phases 1–5 implemented (v1).** Pibble-owned terminal engine
(no Alacritty), tabs/splits, OSC 8/52/133 protocols, kitty keyboard
subset, Lua actions, SSH transport, workspace persistence, and an
AT-SPI accessible-text interface. See `docs/roadmap.md` for the phase
plan and `docs/implementation-status.md` for status/limitations.

## Build and run

With Nix (recommended):

```sh
nix build .#default && ./result/bin/pibble
nix develop            # dev shell with GTK, Orca, Xvfb, xdotool, …
cargo test             # unit + PTY integration tests (headless)
```

Without Nix you need a Rust toolchain, GTK ≥ 4.16 development libraries
(`gtk4`, `pango`, … — the `v4_16` gtk4-rs feature is used for accessible
text extents), and `pkg-config`:

```sh
cargo build --release && ./target/release/pibble
```

## Usage

- Type normally; Ctrl+C sends SIGINT to the foreground process (it does
  not copy — use Ctrl+Shift+C to copy, Ctrl+Shift+V to paste).
- Mouse drag selects text; double-click selects a word.
- Mouse wheel or Page Up/Page Down scrolls through scrollback.
- Close the window (or Alt+F4) to terminate the shell cleanly.

Configuration: `~/.config/pibble/config.toml` may set `font`, `shell`,
`columns`, `rows`, `scrollback`, `ssh`, `clipboard_from_apps`, and
`lua_actions` (see `src/config/mod.rs`). Shortcuts: Ctrl+Shift+T/W tabs,
Ctrl+Shift+S/H splits, Ctrl+Shift+F search, Ctrl+Shift+P palette,
Alt+Up/Down command navigation, Ctrl+Shift+C/V copy/paste.

Set `PIBBLE_DEBUG=1` for key/input diagnostics on stderr.

## Layout

| Path | Role |
| --- | --- |
| `src/terminal/` | Logical terminal state + text projections (no GTK/PTY) |
| `src/pty/` | PTY spawn, threaded reader/writer/waiter, resize, lifecycle |
| `src/render/` | Cell-run grouping + GTK snapshot painter |
| `src/accessibility/` | Pure text/offset helpers for `GtkAccessibleText` |
| `src/app/` | GTK application, terminal widget, key translation |
| `src/config/` | Minimal config loading |
| `src/terminal/pibble_engine.rs` | **Pibble-owned terminal engine** |
| `spikes/` | Phase 0 validation experiments (retained, not shipped) |
| `docs/` | Architecture proposal, validation records, Phase 1 status |
