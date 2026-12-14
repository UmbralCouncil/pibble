# Pibble implementation status

Updated 2026-12-13.

| Area | Status | Evidence |
| --- | --- | --- |
| Phase 0 repository assessment and architecture proposal | Drafted | [Phase 0 architecture](phase-0-architecture.md) |
| GTK/Orca accessibility | Partial acceptance in Wayland session | Orca focused, spoke current/output/history text, announced selection, and followed second-pane focus; full manual review and braille remain open |
| Rendering | GTK baseline with explicit software mode plus experimental Vulkan preview | `PIBBLE_RENDERER=software` forces GSK Cairo rasterization; default GSK/GL snapshots and `wgpu` Vulkan smoke test pass; presentation latency and atlas scaling remain open |
| Terminal engine and PTY spike | Basic state, Bash/Zsh PTY, Unicode and bounded history passed | `nix build .#default` and `./result/bin/pibble-terminal-spike`; Fish, job control and ZWJ cluster handling unresolved |
| Phase 1 application foundation | Implemented (single-window terminal) | Root crate (`src/…`); `nix build .#default` builds `./result/bin/pibble`; GUI smoke-tested under Xvfb; AT-SPI text/caret verified via pyatspi. See [Phase 1 record](phase-1.md). Orca acceptance gate still open. |
| Phase 5 accessibility/remote | Partial | SSH transport is smoke-tested; Orca is partially validated in Wayland and remains gated for full acceptance. See [Phase 5 record](phase-5.md). |
| Phase 4 terminal environment | Implemented (v1) | Tabs, one-level splits, workspace_layout persistence, search, OSC 133 navigation, palette, Lua actions. See [Phase 4 record](phase-4.md). |
| Phase 3 modern protocols | Implemented (subset) | OSC 133 + command index, OSC 8 hyperlinks, clipboard policy, kitty keyboard subset, sync output; graphics payloads inert. See [Phase 3 record](phase-3.md). |
| Phase 2 engine Stages 0–2 | Implemented (not default) | Pibble-owned grid/engine is the only engine (alacritty removed). See [Phase 2 record](phase-2.md). |
| Phase 1.1 hardening | Implemented | Bounded PTY channels + ordering fix, descendant termination, correctness test expansion, snapshot line-length cache, bench numbers recorded. See [Phase 1.1 record](phase-1.1.md). Layout cache: no measurable benefit claimed. |
| Engine replacement Stage 1 (trait + event pipeline) | Implemented | `TerminalEngine` trait, collecting listener replacing `VoidListener`; replies/title routed; 10 new regression tests. See [Stage 1 record](engine-stage-1.md). Full engine swap not begun. |
| Vulkan preview | Experimental | Tabs, panes, AccessKit tree, Vulkan rendering and PTY smoke test; not the production UI |
| Remaining roadmap | In progress / gated | Renderer productionisation, full accessibility acceptance, protocol breadth, packaging and Umbra integration remain open |
| GTK-independent frontend | Planned | `winit`/`wgpu`/AccessKit migration is documented but not implemented; GTK remains current production frontend |

The old Phase 0.5 and Phase 0.7 spike notes were superseded and removed. Current limitations belong in the phase records above.
