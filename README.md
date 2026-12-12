# Pibble

An accessibility-first terminal emulator for Linux. Rust + GTK 4 +
`alacritty_terminal`, with the logical terminal state kept independent of
rendering and of the PTY transport.

**Status: Phase 1 foundation.** A single graphical terminal window with a
real interactive shell, scrollback, selection/clipboard, resize, and an
AT-SPI accessible-text interface. No multiplexing, scripting, or remote
sessions yet — see `docs/phase-1.md` for what works and what does not, and
`docs/implementation-status.md` for the overall status.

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

Configuration is minimal for now: `~/.config/pibble/config.toml` may set
`font`, `shell`, `columns`, `rows`, `scrollback` (see `src/config/mod.rs`).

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
| `spikes/` | Phase 0 validation experiments (retained, not shipped) |
| `docs/` | Architecture proposal, validation records, Phase 1 status |
