# Phase 2 — Pibble-owned terminal engine (Stages 0–2 implemented)

Date: 2026-12-12. Basis: `docs/engine-replacement-assessment.md`.
Status: own engine implemented behind `TerminalEngine`, **not yet the
default** (default remains alacritty until the Stage 3 gates below pass).
Select with `PIBBLE_ENGINE=pibble`.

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

## Remaining gates before default swap (Stage 3)

1. External conformance: `vttest` + esctest run *inside* Pibble (both
   engines) with results recorded; divergences triaged into the corpus.
2. Fuzz pass: arbitrary bytes → no panic, grid invariants hold
   (spacer pairing, cursor bounds, offset consistency).
3. Soak: interactive daily use of `PIBBLE_ENGINE=pibble` (vim/less/tmux,
   resize storms, rapid output) without crashes or corruption.
4. Corpus growth: real-app recordings (sanitised) added as traces.
5. Only then: flip default in `new_engine`, demote alacritty to
   dev-dependency oracle (Stage 3), later remove (Stage 5).
   Hand-written parser remains a separate Stage 4 decision.

## Licensing

New direct deps: `vte 0.15` (Apache-2.0 OR MIT), `unicode-width 0.2`
(MIT OR Apache-2.0), `base64 0.22` (MIT OR Apache-2.0) — all permissive,
all already in the tree transitively via alacritty. `NOTICE` updated.
No code vendored or copied from any implementation; grid semantics were
matched by observed behaviour through the differential oracle and the
published DEC/xterm behaviour, per assessment §8.
