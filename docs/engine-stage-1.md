# Engine Stage 1 — response/event pipeline (implemented)

Date: 2026-12-12. Basis: `docs/engine-replacement-assessment.md` §6 Stage 1.
Engine is still `alacritty_terminal`; no replacement has begun. Phase 1.1
hardening items remain paused except where Stage 1 overlaps (trait seam).

## What changed

`TerminalState` (in `src/terminal/mod.rs`) now sits behind a
`TerminalEngine` trait and returns typed events from `feed()`:

```text
PTY bytes
   │
   ▼
TerminalEngine::feed() ──► Vec<EngineEvent> ──► widget routing (policy)
   │                          │                      │
   └── Term side effects      ├─ PtyWrite ──────────► Session::write (PTY writer thread)
      (grid/modes)            ├─ Title/ResetTitle ──► GtkWindow title
                              ├─ Bell ──────────────► debug log (no audible bell yet)
                              └─ ClipboardStore/Load, ColorRequest,
                                 TextAreaSizeRequest ─► debug log, dropped by policy
```

Mechanism: a `CollectingListener` (shared `Arc<Mutex<Vec<EngineEvent>>>`)
is cloned into `Term` in place of `VoidListener`; `feed()` drains it after
each `advance()`. Previously every event was discarded by the null listener.

### Protocol ownership boundaries

| Concern | Owner | Notes |
|---|---|---|
| Deciding a reply is needed (CPR, DA, DECRQM, colour, size) | Engine | Upstream `Term` formats replies via formatter closures; we capture and re-expose them (`ColorFormatter`, `TextAreaSizeFormatter`) |
| Supplying reply *content* (palette colours, pixel sizes) | Widget | `ColorRequest`/`TextAreaSizeRequest` are surfaced, not auto-answered in Stage 1: policy currently drops them (logged). Answering them needs widget-supplied theme/cell metrics — designed-for, not yet wired |
| Transporting reply bytes to the process | PTY layer | `EngineEvent::PtyWrite` → existing bounded input channel (`Session::write`); engine never touches the PTY |
| Window title state | Widget | `Title`/`ResetTitle` → `GtkWindow` title; empty title treated as reset to "Pibble" (upstream reports OSC 0/2 empty as `Title("")`) |
| Clipboard policy | Widget (policy), engine (detection) | OSC 52 store/load currently **denied by default** and logged under `PIBBLE_DEBUG`. Granting either needs an explicit user-consent policy — applications must not silently read/write the user's clipboard. The format closures are retained in the events so a future allow-path needs no engine change |
| Bell | Widget | Logged only; audible/visual bell is a UI decision, not yet implemented |
| Child exit | PTY layer | Unchanged: waiter thread owns lifecycle (`SessionEvent::Exited`), not the engine |
| Grid/modes/scrollback semantics | Engine (alacritty today; Pibble-owned at Stage 2+) | Behind `TerminalEngine`; widget/renderer/a11y consume only `Snapshot`/text projections |

### `TerminalEngine` trait (the Stage 2 seam)

`feed, resize, columns, rows, history_size, total_lines, total_chars,
snapshot, all_text, line_text, line_char_len, char_offset,
position_of_offset, caret_offset, bracketed_paste` — exactly the surface
the widget already used. `TerminalState` keeps its inherent API (existing
tests/callers unchanged); the trait delegates to it. The widget holds
`Box<dyn TerminalEngine>` constructed via `new_alacritty_engine(...)`;
Stage 2 adds a second constructor and a config switch, no widget changes.

`feed()` signature changed from `()` to `Vec<EngineEvent>` — additive for
existing callers (return value may be ignored).

## Regression tests added (`tests/terminal_state.rs`)

Cursor-position report (`ESC[3;5R`), DA1/DA2 reply shapes, DECRQM mode
report (`?25;1$y`), window-title and bell events, OSC 52 store decoding,
colour-query formatter output, XTWINOPS text-area formatter output
(`ESC[4;384;640t` — pixel form), no spurious PTY writes on plain output,
and a trait-object smoke test (`new_alacritty_engine` → feed/query).

Known upstream-identity leak (documented, not hidden): DA2 currently
replies with the *upstream* secondary ID (`ESC[>0;2600;1c`). Identifying
as Pibble belongs to the engine-replacement stages; the test asserts
reply shape only.

## Licensing resolved (pre-vendoring gate)

No code has been vendored. The repository previously declared
`MIT OR Apache-2.0` in `Cargo.toml` but shipped no licence files. Now
present: `LICENSE-MIT`, `LICENSE-APACHE` (full texts), and `NOTICE`
attributing `alacritty_terminal`/`vte` (Apache-2.0), `portable-pty` (MIT),
gtk4-rs crates (MIT), `libc`. Any future vendoring must extend `NOTICE`
and mark modified files *before* landing (assessment §8).

## Not in Stage 1 (unchanged)

Engine replacement itself; answering colour/size queries; clipboard
consent UX; audible bell; Phase 1.1 items (benchmarks, remaining PTY/
correctness tests) — still paused in the working tree.
