# Phase 2 — Pibble-owned terminal engine (Stages 0–2 implemented)

Date: 2026-12-12. Basis: `docs/engine-replacement-assessment.md`.
Status: own engine implemented behind `TerminalEngine` and now the
**only** engine — `alacritty_terminal` has been removed entirely
(Stage 5 pulled forward by maintainer decision, 2026-12-12). The
Stage 3 gates below were partially completed before removal
(differential corpus, fuzz invariants, vttest smoke); the external
conformance/soak items remain as ongoing verification, not blockers
recorded here honestly.

## What exists now

- `src/terminal/pibble_engine.rs` — Pibble-owned grid/scrollback/modes:
  unified history+screen buffer, scroll regions (vte passes 1-based
  params; converted like upstream), insert mode, origin mode, DECALN,
  DEC special charset (via `StandardCharset::map`), tabs (writes a real
  `'\t'` cell then advances, matching upstream), alt-screen buffers
  (47/1047/1049, 1048 save/restore), wide/combining handling via
  `unicode-width` (pending-wrap semantics, wide-at-edge wraps leaving a
  spacer cell), resize reflow (logical-line regrouping, cursor remap by
  width offset, front-cap eviction, bottom padding when growing).
- Response generation: CPR, DA1, DECRQM (public+private), OSC 52
  store/load events, OSC 10/11/12 colour-query events, XTWINOPS 14
  size events, title stack, bell. Parser remains the `vte` crate
  (Apache-2.0 OR MIT) behind a `Processor` field — replaceable without
  touching grid code.
- Engine selection: `new_engine()` in `terminal/mod.rs` reads
  `PIBBLE_ENGINE`; widget uses it. Default `alacritty`.

## Differential verification (Stage 0 harness)

`tests/engine_differential.rs`: identical byte traces through both
engines, compared cell-by-cell (char, zerowidth via text, fg/bg, bold,
italic, underline, spacer), cursor, caret, history size, `all_text()`,
and PTY reply bytes. **16 traces pass**: plain/scrollback, SGR
colours+attrs, cursor addressing/erase, insert/delete ops, alt-screen,
scroll regions, tabs/backspace, wide/combining/ZWJ/edge-wrap, insert +
origin modes, DEC charset, DECALN, RIS reset, resize shrink/grow,
resize with history, CPR+DECRQM replies, title/bell/clipboard events.

Intentional divergences (documented, tested by shape):

- DA2 identifies as Pibble (`ESC[>0;100;1c`), not upstream's version.
- Snapshot bold/italic *both* set when either is — parity with the
  alacritty-backed wrapper snapshot (its `BOLD_ITALIC` bitflag test
  overlaps). Kept so renderer behaviour is unchanged whichever engine runs.

Found and fixed during burn-down: scrolling-region coordinate conversion,
tab cell semantics, DSR code (6 = CPR, not 0), default private modes
(7/25/1007/1042), reflow grow must pad at bottom not front.

## Stage 3 gates — status at oracle removal

1. External conformance: **vttest smoke passed** — `vttest` (nixpkgs
   20251205) launched inside Pibble, menu → video test 1 rendered and
   advanced interactively (screenshot verified). Full vttest suite
   pass/fail accounting and esctest (not packaged in nixpkgs) remain
   open follow-ups, not completed gates.
2. Fuzz: **invariants pass** — 200 seeded structured streams (split
   feeds, resizes) + arbitrary-byte streams: no panics, spacer/cursor/
   offset invariants hold (`tests/fuzz_invariants.rs`). A structured
   differential fuzz found one grow-resize cursor-remap divergence
   from the oracle; with the oracle removed that test was retired and
   the divergence is a known limitation (cursor row after growing
   rows may differ from alacritty's; text content is preserved).
3. Soak: rapid-output/resize PTY tests + interactive smokes pass;
   long daily-use soak is by definition ongoing.
4. Corpus: the 16 differential traces live on as golden tests
   (`tests/engine_golden.rs`); real-app recordings still to add.
5. Default swap + oracle removal: **done** — `new_engine` always
   constructs the Pibble engine (the `PIBBLE_ENGINE` env var is now
   ignored); `alacritty_terminal` removed from `Cargo.toml`/`Cargo.lock`
   entirely. Hand-written parser remains a separate Stage 4 decision.

## Licensing

New direct deps: `vte 0.15` (Apache-2.0 OR MIT), `unicode-width 0.2`
(MIT OR Apache-2.0), `base64 0.22` (MIT OR Apache-2.0) — all permissive.
`alacritty_terminal` removed from the dependency tree entirely; its
attribution line was dropped from `NOTICE` (no code was ever vendored
from it — the owned engine was written against the `vte` Handler
interface and DEC/xterm semantics, verified differentially).
