# Phase 3 — modern terminal protocols (record)

Date: 2026-12-12. On top of Phase 2 (own engine, alacritty removed).

## Implemented

- **OSC 133 shell integration**: the Pibble engine intercepts
  `ESC ] 133 ; A/B/C/D` at feed boundaries (the `vte` Handler never sees
  OSC 133; the scanner is split-feed safe via an 8 KiB pending cap) and
  emits `EngineEvent::SemanticMarker` with exit code and an
  *untrimmed-coordinate* char offset (stable under later appends — the
  trimmed projection clamps trailing-space cursor positions at record
  time, which shifted ranges; found by test). The app-side
  `CommandBlocks` index (`src/app/command_blocks.rs`, pure + unit-tested)
  turns markers into prompt/command/output ranges with exit codes.
  Known limit: offsets go stale when scrollback eviction drops lines
  (line-anchored index is Phase 4 work).
- **OSC 8 hyperlinks**: stored per-cell in the engine, surfaced in
  `CellSnap.hyperlink`, underlined by the renderer, Ctrl+click opens
  http/https/file URIs via `xdg-open` (whitespace/control chars refused).
- **Clipboard policy**: OSC 52 store/load are denied by default;
  `clipboard_from_apps = true` in config enables them (store writes the
  GTK clipboard; load reads it async and replies through the retained
  formatter). Denials are logged under `PIBBLE_DEBUG`.
- **Kitty keyboard protocol (subset)**: engine tracks mode flags
  (push/pop/set via CSI >/</= u; verified in tests). When disambiguate
  (bit 0) or report-all (bit 3) is active, the widget encodes ambiguous
  keys (Esc, Ctrl/Alt combos, modified Enter/Backspace/Tab) as
  `CSI code;modifiers u`; plain text stays legacy unless report-all.
- **Synchronized output (mode 2026)**: tracked; the vte Processor
  buffers output until ESU (verified: text appears after `?2026l`).
- **Graphics protocols are inert by design for now**: Sixel DCS, kitty
  APC graphics, and iTerm2 OSC 1337 payloads are consumed and dropped
  (tested with multi-KB hostile payloads — grid unaffected, engine
  keeps working). Actual rendering lands in a later graphics milestone
  behind per-protocol caps.

## Tests

`tests/protocols.rs` (8): OSC 133 order/exit codes, split-feed markers,
end-to-end command-block slicing, OSC 8 cell surfacing, kitty mode
push/pop/replace tracking, synchronized output, hostile graphics
payloads, OSC 52 load formatter shape. Plus unit tests in
`command_blocks`, `keys` (kitty encoding), and `config` (policy parse).

## Not yet

Audible bell; answering colour/size queries from the widget (events
available); hyperlink hover UI; graphics rendering; OSC 133 `aid`
parameter capture (ignored beyond kind/exit code).
