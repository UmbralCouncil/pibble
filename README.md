# Pibble

An accessibility-first terminal emulator for Linux. Rust + GTK 4 with a
**Pibble-owned terminal engine** (`src/terminal/pibble_engine.rs` — grid,
scrollback, modes, reflow and response generation; the `vte` crate is
used only as the byte-stream parser behind a replaceable interface).
Logical terminal state is kept independent of rendering, accessibility,
and the PTY transport.

**Status: Phases 1–5 implemented (v1).** Tabs and nested split panes,
workspace persistence, search, command palette, Lua actions, SSH
transport, OSC 8/52/133 protocols, kitty keyboard subset, and an
AT-SPI accessible-text interface. See `docs/roadmap.md` for the phase
plan, `docs/implementation-status.md` for status, and
`docs/packaging.md` for distro shipping. Known open items: full
Orca acceptance run and graphics-protocol rendering (payloads are
safely ignored for now). Windows and macOS builds are deferred.

<img src="assets/org.pibble.Pibble.png" alt="Pibble icon" width="128">

## Features

- Own engine: VT100/xterm semantics, alternate screen, scroll regions,
  256/RGB colour, wide + combining Unicode, resize reflow with
  wrapline joining, device replies (CPR/DA/DECRQM)
- Tabs (dynamic titles from the foreground process or OSC title) and
  nested split panes (depth ≤ 2, ≤ 3 panes per tab), persisted layout
- Accessibility-first: `GtkAccessibleText` (contents, caret, selection,
  extents), coalesced change announcements, tab/pane announcements
  via standard AT-SPI paths, focus-highlighted panes
- Protocols: OSC 8 hyperlinks (Ctrl+click opens), OSC 52 clipboard
  (deny-by-default, opt-in), OSC 133 shell integration with command
  navigation, kitty keyboard disambiguation, synchronized output,
  mouse reporting forwarding (SGR/X10) for TUIs
- Lua actions (`pibble.*` API) from the command palette; SSH panes
  via the system OpenSSH client; bounded PTY queues with backpressure
  and process-tree termination (no orphaned shells)

## Build and run

With Nix (recommended):

```sh
nix build .#default && ./result/bin/pibble
nix run .#default          # or just run the built binary
nix develop                # dev shell: GTK, Orca, Xvfb, xdotool, …
cargo test                 # unit, PTY integration, differential/golden tests
```

Without Nix you need a Rust toolchain (≥ 1.85), GTK ≥ 4.16 development
libraries (`gtk4`, `pango`, … — the `v4_16` gtk4-rs feature is used for
accessible text extents), and `pkg-config`:

```sh
make install PREFIX=/usr   # builds release binary + installs desktop/icon/docs
# or: cargo build --release && ./target/release/pibble
```

### Distro packages

Native packages are built per-distro in containers (the only way to
get glibc-compatible artifacts):

```sh
./packaging/build-distro.sh debian   # .deb
./packaging/build-distro.sh fedora   # .rpm (Fedora/RHEL)
./packaging/build-distro.sh arch     # .pkg.tar.zst
./packaging/build-all.sh             # all 8: Nix/Debian/Fedora/Arch x amd64+arm64
```

See `docs/packaging.md` for details and current build status, and
`ship.zsh --all-distros-pibble` (in `~/Projects/UmbraProject`) for the
full release flow.

## Usage

Run a command in the first pane with `pibble zsh` or `pibble htop`.
Arguments are passed directly to the command, so `pibble zsh -l` starts a
login shell. New tabs and splits still use the configured shell.

For a terminal that survives closing Pibble, run `pibble --session work`.
This creates or reattaches the named tmux session. Use tmux's `Ctrl+B`, then
`D` to detach; launch the same command to reattach. tmux must be available
when running an unpackaged development binary. Pibble's Nix and distro
packages include it.

Pibble paints text and backgrounds as GTK/GSK render nodes. GTK selects its
available GPU renderer (OpenGL or Vulkan) and falls back when needed;
`GSK_RENDERER` can override that selection for diagnostics.

For a deterministic software-rendering run, set `PIBBLE_RENDERER=software`.
This disables Pibble's optional shader path and selects GSK's Cairo renderer
(unless `GSK_RENDERER` was explicitly set). The terminal model and snapshot
construction are unchanged, so this mode is useful for fallback testing and
systems without working GPU acceleration.

Pibble is single-instance by default. Use `pibble --new-window` to launch an
independent process and window when separate workspaces are required.

- Type normally; Ctrl+C sends SIGINT to the foreground process.
- **Copy/paste:** Ctrl+Shift+C / Ctrl+Shift+V (Shift+Insert also pastes).
- **Scrollback:** mouse wheel, Shift+PageUp/PageDown (page),
  Shift+Up/Shift+Down (line by line). On the alternate screen these
  keys and the wheel go to the application instead (TUI scrollback).
- **Clicks:** mouse events are forwarded to applications that enable
  mouse reporting (e.g. OpenCode, htop). Shift+click/drag selects text
  on our side; double-click selects a word; Ctrl+click opens links.
- Close the window (or Alt+F4) to terminate all shells cleanly —
  no orphaned processes.

### Vulkan preview

Run the experimental Vulkan terminal from the source tree:

```sh
nix develop .#vulkan -c cargo run --no-default-features --features vulkan-preview --example vulkan-preview
```

The preview opens a live terminal. Append `-- COMMAND [ARGS...]` to launch
a program or `-- --session NAME` to attach to a persistent tmux session.
Set `PIBBLE_PREVIEW_FONT` to use a specific font file. Pass `-- --smoke-test`
to exit after drawing output from a PTY input and output round trip.

Click `+` or press Ctrl+Shift+T to open a tab. Use Ctrl+Tab and
Ctrl+Shift+Tab to switch tabs, and Ctrl+Shift+W to close the focused tab.
Each tab has its own shell and scrollback.

Splits, workspace restoration, and search are available in the GTK frontend.
The Vulkan preview exposes its tabs and visible terminal text through AccessKit.

### Shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+Shift+T / W | New tab / close tab (× on each tab too) |
| Ctrl+Tab | Next tab (announced to screen readers) |
| Ctrl+Shift+S / H | Split side-by-side / stacked (nests, max depth 2, max 3 panes) |
| Ctrl+Arrow | Move focus between panes |
| Ctrl+Alt+W | Close focused pane |
| Ctrl+Shift+F | Search scrollback |
| Ctrl+Shift+P | Command palette |
| Alt+Up / Alt+Down | Previous / next command (OSC 133) |
| Ctrl+Shift+C / V | Copy / paste |

### Configuration

See the [configuration guide](docs/configuration.md) for supported settings,
SSH setup, clipboard policy, Lua actions, and current limitations.
Layout (tabs/splits) persists separately in `workspace.toml`.
Set `PIBBLE_DEBUG=1` for key/input diagnostics on stderr.

## Layout

| Path | Role |
| --- | --- |
| `src/terminal/pibble_engine.rs` | **Pibble-owned terminal engine** (grid, scrollback, modes, reflow, replies) |
| `src/terminal/` | `TerminalEngine` trait, snapshots, text projections, events |
| `src/pty/` | PTY spawn, threaded reader/writer/waiter, bounded queues, process-tree lifecycle |
| `src/render/` | Cell-run grouping + GTK snapshot painter (GSK/Pango) |
| `src/accessibility/` | Pure text/offset helpers for `GtkAccessibleText` |
| `src/app/` | GTK application, workspace (tabs/panes), widget, Lua actions, keys |
| `src/config/` | Minimal config + workspace persistence |
| `examples/bench.rs` | CPU + frame-throughput benchmarks (`bench cpu` / `bench frames`) |
| `packaging/` | Makefile-driven distro recipes (PKGBUILD, Debian, RPM spec) |
| `spikes/` | Phase 0 validation experiments (retained, not shipped) |
| `docs/` | Architecture, roadmap, per-phase records, packaging |

## License

Dual-licensed under MIT or Apache-2.0, at your option. See
`LICENSE-MIT`, `LICENSE-APACHE`, and `NOTICE` for full texts and
third-party attributions.
