# Pibble implementation status

Updated 2026-12-12.

| Area | Status | Evidence |
| --- | --- | --- |
| Phase 0 repository assessment and architecture proposal | Drafted | [Phase 0 architecture](phase-0-architecture.md) |
| GTK/Orca accessibility feasibility spike | Partial acceptance in Wayland session | Orca focused, spoke text/output/history, and followed second-pane focus; combined keyboard review and selection text remain untested |
| Renderer benchmark spike | CPU snapshot and paint interval baselines | Cairo/GL/Vulkan, scrolling, Unicode, textures, four panes; no presentation timestamps or real GPU latency |
| Terminal engine and PTY spike | Basic state, Bash/Zsh PTY, Unicode and bounded history passed | `nix build .#default` and `./result/bin/pibble-terminal-spike`; Fish, job control and ZWJ cluster handling unresolved |
| Phase 1 application foundation | Implemented (single-window terminal) | Root crate (`src/…`); `nix build .#default` builds `./result/bin/pibble`; GUI smoke-tested under Xvfb; AT-SPI text/caret verified via pyatspi. See [Phase 1 record](phase-1.md). Orca acceptance gate still open. |
| Phase 5 accessibility/remote | Partial | SSH transport implemented+smoke-verified. Orca isolated attempt: title events reach Orca but focus locus never established in nested Xvfb — **gate not passed**, real-session run still required. See [Phase 5 record](phase-5.md). |
| Phase 4 terminal environment | Implemented (v1) | Tabs, one-level splits, workspace_layout persistence, search, OSC 133 navigation, palette, Lua actions. See [Phase 4 record](phase-4.md). |
| Phase 3 modern protocols | Implemented (subset) | OSC 133 + command index, OSC 8 hyperlinks, clipboard policy, kitty keyboard subset, sync output; graphics payloads inert. See [Phase 3 record](phase-3.md). |
| Phase 2 engine Stages 0–2 | Implemented (not default) | Pibble-owned grid/engine is the only engine (alacritty removed). See [Phase 2 record](phase-2.md). |
| Phase 1.1 hardening | Implemented | Bounded PTY channels + ordering fix, descendant termination, correctness test expansion, snapshot line-length cache, bench numbers recorded. See [Phase 1.1 record](phase-1.1.md). Layout cache: no measurable benefit claimed. |
| Engine replacement Stage 1 (trait + event pipeline) | Implemented | `TerminalEngine` trait, collecting listener replacing `VoidListener`; replies/title routed; 10 new regression tests. See [Stage 1 record](engine-stage-1.md). Full engine swap not begun. |
| Phases 2–7 | Not started | Renderer productionisation, full a11y, multiplexing, search/blocks, packaging per architecture doc |

See the [Phase 0.7 validation record](phase-0.7-validation.md) for Phase 0 evidence and the [Phase 1 record](phase-1.md) for Phase 1 scope, verification, and limitations.

Phase 1 is the first production application code; Phases 2–7 are not started. Spike results do not substitute for end-to-end integration tests.
