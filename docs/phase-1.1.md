# Pibble Phase 1.1 — reliability and terminal correctness (record)

Date: 2026-12-12. Scope: hardening only, no new features. Builds on
Phase 1 + engine Stage 1. Some items were implemented in the Stage 1
commit (`1fdc66f`); this record covers their tests plus the remainder.

## PTY lifecycle and backpressure

Implemented (see `src/pty/mod.rs` module docs for the full model):

- Bounded channels both ways. Output: reader blocks when the 256-chunk
  event channel fills → PTY buffer fills → child blocks (true
  backpressure, no drops). Input: 64-message cap; `write()` never blocks,
  drops are counted (`dropped_input_bytes()`).
- **Ordering bug found and fixed by these tests:** reader and waiter were
  separate channel senders, so `Exited` could overtake buffered `Data`
  (tail loss under load, flaky failures in rapid-output/resize tests).
  The reader is now the sole sender and emits `Exited` last, after a
  final drain; it polls with a 20 ms timeout so child exit is noticed
  even if a grandchild holds the slave open.
- Termination signals the descendant tree (`/proc` walk) + process group:
  SIGHUP+SIGTERM now, SIGKILL after 300 ms grace.

Tests (`tests/pty_session.rs`, all passing, PTY suite repeated 3× stable):
blocked-consumer input drops counted without blocking; 3 MB rapid output
under deliberately slow consumption arrives with **zero lines lost**
(exact count: 300,000 `floodline` lines; raw bytes exceed 3 MB due to
PTY ONLCR `\n`→`\r\n` expansion); grandchild (`sleep 60 &`) is reaped by
`terminate()`; resize-while-output-arriving keeps grid size and tail
content (`line-3999` present).

## Terminal correctness tests added

Split-feed multibyte completion; truncated UTF-8 held pending (not yet
U+FFFD — current engine behaviour, pinned by test); ZWJ sequence current
behaviour (two wide cells, cursor +4, scalars preserved in text);
wide char at last column wraps to next line; alt-screen parks main grid
*and* its history (history reads 0 inside alt, restored on exit);
resize-mid-output reflow keeps caret offset addressing the cursor in the
new projection; wrapped-line selection (`"de\nfg"` across the soft wrap —
physical newline in projection is a documented limitation); historical
(scrollback) selection offsets; caret unaffected by viewport scrolling.

## Rendering benchmarks (release build, Ryzen 9 5900X, `examples/bench.rs`)

CPU workloads (`bench cpu`, release):

| Workload | Result |
|---|---|
| feed 1 line + snapshot + group_runs (80×24, ~1k history) | 1.60 ms/iter simple, 1.57 ms/iter unicode-heavy |
| feed 100,000 lines (20k cap) | 65.8 ms total (~79 MiB/s output) |
| snapshot at 20k history, cached (repeat) | 0.061 ms |
| snapshot first-after-feed at 20k (derived: 50-iter avg 0.609 ms minus 49 cached) | ≈ 27 ms |
| `all_text()` at 20k lines | 46.4 ms |
| `total_chars()` at 20k lines | 27.9 ms |
| resize storm (200× resize+feed+snapshot) | 0.48 ms/iter |

Frame throughput (`bench frames`, Xvfb, 3 s): 179 paints ≈ 59.7 fps in
**both** cache and nocache modes, paint-interval p50 ≈ 16.66 ms,
p95 ≈ 17.0 ms, **0 presentation timestamps** (Xvfb has no vsync/presentation
feedback — this measures the 60 Hz frame-clock pipeline, not display
presentation). Direct paint-loop node assembly: 0.003 ms (cache) vs
0.004 ms (nocache) per paint.

Findings, stated plainly:

- **Layout cache: no measurable benefit in this harness.** Pango shaping
  is deferred to render time inside GSK, which Xvfb cannot measure, and
  at 80×24 both modes are frame-bound. The cache is kept (bounded,
  harmless) but **no speedup is claimed**. A real verdict needs a
  presentation-timestamp-capable compositor (presentation timing remains open).
- **Snapshot-after-feed at full 20k scrollback (≈27 ms release) is the
  real cost**, because `feed()` conservatively invalidates the
  line-length cache. Mitigation landed: generation-keyed line-length
  cache makes repeat snapshots (scroll/repaint without output) ~0.06 ms.
  Remaining optimisation (incremental prefix sums / dirty-line tracking
  from the engine) belongs with Phase 2's own grid, where damage info
  will exist. Until then, heavy output at max scrollback can drop frames.
- `all_text()` at 20k lines costs ~46 ms; the widget's text cache rebuilds
  it once per output batch when AT-SPI is queried. Acceptable for
  Phase 1.1; a windowed/incremental projection is future work.

## Accessibility stability

- Sustained-output test: 3,000-line PTY flood into `TerminalState`
  (poll-style batching); caret ends after the last line and
  `contents_at(Line)` at the last line returns `"line-2999"` exactly.
- Caret/selection offset correctness after scroll (view-only, caret
  unaffected — tested) and after resize (reflow-consistent — tested;
  live selection is dropped on resize rather than mis-sliced).
- **Orca compatibility still not claimed** (Phase 5 gate). AT-SPI via
  pyatspi was verified in Phase 1.

## Verification

`cargo test` (25 unit + 10 PTY + 23 terminal-state = 58 tests), clippy
and fmt clean, `nix build .#default` green, Xvfb GUI smoke on the
Nix-built binary (type/execute/title-change/close, no orphan).
Numbers above are from this host, release profile, single runs unless
noted — treat as orders of magnitude, not guarantees.
