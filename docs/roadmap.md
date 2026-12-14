# Pibble roadmap

Status as of 2026-12-12. Phase 1 (single-window terminal foundation) and
engine-replacement Stage 1 (trait seam + response/event pipeline) are
complete and pushed (`615da92`, `1fdc66f`). This roadmap sequences the
remaining work; each phase has an exit gate — do not start a phase's
headline features until the previous phase's gate passes.

## Phase 1.1 — Reliability and terminal correctness (complete 2026-12-12, see `phase-1.1.md`)

Finish hardening the Phase 1 application. No new features.

Already in tree (committed in `1fdc66f`, needs its tests):

- Bounded PTY channels: output backpressure by reader blocking; input
  drops counted (`dropped_input_bytes`) instead of unbounded queue growth.
- Shutdown terminates the whole descendant tree (`/proc` walk +
  process group, SIGHUP/SIGTERM → SIGKILL escalation).
- `total_chars()` fast path (no double `all_text()` builds per poll batch);
  AT-SPI contents slice from cache without cloning the projection.
- Selection invalidated on resize (offsets are pre-reflow coordinates).
- Pango layout cache in the painter (env `PIBBLE_NO_LAYOUT_CACHE=1` disables).

Remaining to close 1.1:

1. PTY tests: blocked-consumer input drops, rapid-output no-loss under
   backpressure, descendant-kill on terminate, resize-while-output-arriving
   (PTY + `TerminalState` combined).
2. Correctness tests: split-feed multibyte, truncated UTF-8, ZWJ current
   behaviour, wide char at last column, alt-screen history preservation,
   resize-mid-output caret consistency, wrapped/historical selection offsets.
3. Benchmarks (`examples/bench.rs`): CPU workloads (scroll, unicode,
   20k scrollback, resize storm) and frame-throughput under Xvfb with
   cache on/off. Record real numbers; Xvfb has no presentation timestamps.
4. Accessibility-under-load test: sustained PTY flood → caret/contents-at
   still correct. Orca acceptance remains a Phase 5 gate (not claimed).
5. `docs/phase-1.1.md` record with numbers; status update; nix smoke.

Exit gate: full suite + clippy/fmt + `nix build` green; bench numbers recorded.

## Phase 2 — Pibble terminal engine (Stages 0–5 done: own engine is the only engine; vttest/fuzz/soak follow-ups remain — see `phase-2.md`)

Replace `alacritty_terminal` with a Pibble-owned engine behind the
`TerminalEngine` trait (Stage 1 seam), per
`docs/engine-replacement-assessment.md` Stages 2–5:

- Own grid/cell model, scrollback storage, line wrapping, resize reflow
  (semantics pinned by the differential corpus — replicate oracle
  behaviour or explicitly redefine, per corpus).
- Cursor/mode state machine, charset handling, SGR/colour model.
- Response generation (CPR/DA/DECRQM/colour/size) identifying as Pibble.
- Parser: retain `vte` initially behind the trait; hand-written parser
  only via the Stage 4 conformance gate (own DFA vs corpus + fuzz).
- `alacritty_terminal` becomes dev-only differential oracle, then removed.

Exit gate: differential corpus parity on the MUST list (assessment §5),
`vttest`/esctest smoke inside Pibble, soak (flood + resize storm) clean,
app behaviour unchanged (existing engine-agnostic suites pass on both).

## Phase 3 — Modern terminal protocols (done 2026-12-12 — see `phase-3.md`; graphics rendering itself deferred)

On top of the owned engine (protocol hooks belong in the engine; policy
in the app):

- OSC 8 hyperlinks (per-cell storage exists in design; click/hover policy app-side).
- OSC 133 shell integration → command-block index (feeds Phase 4 navigation).
- Clipboard integration with explicit consent UX (OSC 52 allow/deny per
  session/request); audible/visual bell.
- Kitty Graphics, Sixel, iTerm2 images — each behind its own parser caps
  (byte/dimension/time limits), conformance tests, fallback rendering.
- Kitty keyboard protocol encoding, synchronized output (mode 2026),
  DECRQSS and other DCS queries as apps require.

Exit gate per protocol: capability-advertisement truthfulness (TERM/DA),
caps enforced, no unbounded allocations from protocol payloads (fuzzed).

## Phase 4 — The actual terminal environment (done 2026-12-12 v1 — see `phase-4.md`)

The multiplexed workspace (our `pibble-mux` from the architecture doc):

- Tabs, arbitrary split layouts, workspaces; per-pane engine instances
  behind the same trait (multi-view state ownership per architecture §3).
- Session persistence: layout/recipes only, never process memory or secrets.
- Searchable history, command navigation/copy/export (OSC 133 index),
  command palette.
- Lua scripting (capability API, no ambient authority; sandbox is not a
  security boundary — see architecture §11).

Exit gate: keyboard-only management of tabs/splits, restore-after-crash
shows layout (not fake processes), Orca-navigable pane/tab controls.

## Phase 5 — Accessibility completion and remote capabilities (SSH done; Orca partially validated — see `phase-5.md`)

- Full Orca acceptance matrix (architecture §6 gate): focus/caret/word/
  line review, selection review, braille, on Wayland and X11.
- SSH transport (OpenSSH subprocess first), remote multiplexing
  (persistent server-side mux for reconnect semantics, architecture §8).
- Plugin interfaces (capability-gated), Umbra packaging last — the
  application must remain independently usable on stock Linux throughout.

Exit gate: a tester with Orca completes the §6 acceptance workflow
without visual inspection; remote session survives disconnect/reconnect
by explicit design, not by accident.

## Cross-platform frontend migration

The GTK-independent frontend direction is documented in
[Cross-platform UI and renderer plan](cross-platform-ui-renderer.md). It will
be developed in parallel until the new AccessKit and renderer paths pass
acceptance testing.

## Cross-phase rules

- Spikes in `spikes/` are evidence, never shipped code; preserve them.
- No vendoring third-party code without licence verification + `NOTICE`
  update first (assessment §8). GPL/LGPL code (e.g. GNOME VTE) may be a
  test oracle, never a source to copy.
- New engine/protocol behaviour lands with regression tests first.
- Benchmark claims require recorded numbers and stated methodology.
