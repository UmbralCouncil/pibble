# Phase 0.5 validation record

Date: 2026-12-10. Status: incomplete; no technology is validated for production.

## Terminal engine

`alacritty_terminal` 0.26.0 source is cached locally. Its manifest declares Apache-2.0. API documentation exposes `Term`, `Grid`, parser integration, selection, and PTY/event-loop modules: https://docs.rs/alacritty_terminal/latest/alacritty_terminal/ . The isolated proof of concept is in `spikes/terminal/`. `nix build .#default && ./result/bin/pibble-terminal-spike` passes assertions for visible cells, one scrollback row, alternate-screen isolation, and resize. This validates basic `Term` state integration through `vte::ansi::Processor`. Event processing, Unicode edge cases, sustained scrollback/reflow, PTY integration, and stable semantic line IDs remain untested. The alternate-screen test revealed cursor position is retained rather than reset to the origin; consumers must use the actual cursor/grid state. Upstream's 0.26.0 release and API documentation show current maintenance activity, but this is not a compatibility guarantee.

## Rendering and accessibility

The `nix develop` shell resolves GTK 4.24.1, Pango 1.58.2, and Orca 51.1. The host is x86_64 with an AMD Ryzen 9 5900X (24 logical CPUs). `spikes/rendering/bench.c` implements a custom GTK widget that snapshots 40 Pango text rows for 120 frames. Built with `cc -O2` and `pkg-config gtk4` in the dev shell, it ran under `GSK_RENDERER=cairo`, `gl`, and `vulkan`; GTK reported `GskCairoRenderer`, `GskGLRenderer`, and `GskVulkanRenderer` respectively. Results from one local run: Cairo 40 rows 2.706 ms average snapshot construction, GL 40 rows 2.602 ms, Vulkan 40 rows 2.632 ms, Cairo 160 rows 10.718 ms. This is a CPU-side full-redraw baseline, not GPU frame time, scrolling throughput, glyph-atlas performance, or a four-pane benchmark. The benchmark redraws static text each frame and does not test incremental damage or scrolling. It verifies Unicode and emoji reach Pango's layout path, not that their rendered appearance is correct.

### Accessibility and Orca

`spikes/accessibility/terminal.c` is a custom GTK widget with the `TERMINAL` accessible role and a `GtkAccessibleText` implementation over a simulated buffer. It implements contents, line/character retrieval, caret, selection, keyboard Left/Right/Page Up navigation, and text/caret/selection change notifications. A `pyatspi` client (`spikes/accessibility/query.py`) queried the live object on the current accessibility bus and retrieved the full text, including `café 世界 😀`, caret offset 65, and then the updated text and caret offset 76 after a simulated output append. In an Xvfb keyboard run, `xdotool` sent Page Up and Shift+Left; AT-SPI reported caret offset 22 and one selection. This confirms the GTK interface is backed by the custom widget's logical buffer and accepts keyboard navigation.

Orca 51.1 was run with a debug log against the custom widget. Its log identified the `terminal` object and received `object:text-changed:insert` and `object:text-caret-moved` events. However, in the nested X11 setup Orca reported `Cannot open display ":97"` in some runs and could not identify an active window, even after adding Openbox and forcing the X11 GTK backend; one event was explicitly skipped because there was no locus of focus. Therefore **Orca operation is not validated**: there is no evidence yet of spoken focus, line review, selection review, or reliable interaction. GTK provides AT-SPI export and change-event plumbing; Pibble must implement the text projection, caret/selection mapping, review navigation, announcement policy, and likely more complete text interface methods (`get_extents`, offset mapping, word granularity) before the Orca acceptance gate can pass. The probe should be rerun in a clean desktop session with speech/braille output observed by a tester.

Reproduction commands: `nix build .#default && ./result/bin/pibble-terminal-spike`; `nix develop -c sh -c 'cc -O2 spikes/rendering/bench.c -o /tmp/pibble-render-bench $(pkg-config --cflags --libs gtk4); GSK_RENDERER=cairo /tmp/pibble-render-bench 40'`; compile `spikes/accessibility/terminal.c` similarly and run `nix develop -c spikes/accessibility/run-keyboard.sh` or `run-orca.sh`. The accessibility scripts use `/tmp` logs and Xvfb display `:97`.

## Integration assessment

The proposed shared model remains appropriate as an untested design: one parser owner produces versioned snapshots and bounded change batches; renderer and accessibility consume read-only snapshots; GTK work stays on the UI thread. Multiple views can share an immutable snapshot. Risks include stale snapshots during resize, long-held locks, event queue growth under rapid output, and inconsistent text offsets after reflow. A future spike must measure these with a real parser, widget, and Orca, rather than assume them solved.

## Dependencies, licensing, and next gate

Local crate manifests declare `alacritty_terminal` 0.26.0 as Apache-2.0, `vte` 0.15.0 as Apache-2.0 OR MIT, and candidate `portable-pty` 0.9.0 as MIT. GTK/GSK are LGPL-2.1-or-later and GNOME VTE is LGPL-3.0-or-later per their upstream API documentation. The eventual project license and complete transitive audit remain undecided. The current spike uses no `portable-pty` or GNOME VTE code.

Retain Rust + `alacritty_terminal` + GTK/GSK/Pango as provisional only. The Nix flake now supplies build inputs. Next validate PTY/event/Unicode behavior, scrolling and multi-pane end-to-end rendering, and a focused Orca workflow. Record raw frame timing and speech/braille observations. Do not approve foundational implementation based on this record.
