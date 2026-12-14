# Pibble-owned terminal engine: replacement assessment

Date: 2026-12-12. Status: assessment only — no code was changed for this
document. Context: Phase 1 application is working (see `phase-1.md`);
Phase 1.1 hardening is paused mid-implementation in the working tree.

## Executive summary

Replacing `alacritty_terminal` with a Pibble-owned engine is **feasible
without destabilizing the application**, because the dependency is already
confined to a single file and everything downstream consumes our own
snapshot/text types. It is a **large** project, not a parser-writing weekend:
the parser is the easy 20%; the long tail is grid semantics (scrollback,
reflow, wide-char invariants), device replies, and conformance testing.

Recommended path: **staged extraction behind a `TerminalEngine` trait**,
replacing the grid/model first while retaining the `vte` parser crate
(Apache-2.0 OR MIT — permissive, same ecosystem), using
`alacritty_terminal` as a *test oracle only* (dev-dependency) during
migration, with a differential corpus as the parity gate. A fully
hand-written parser (no `vte`) is a later, separately-gated decision —
the state machine is well-specified (DEC VT500 parser diagram / vt100.net),
but conformance, not the DFA tables, is the cost.

Verdict: **proceed staged, with a decision gate after the trait extraction
and a grid-model prototype.** Do not attempt a flag-day rewrite.

---

## 1. Every `alacritty_terminal` API currently used

All usage is in `src/terminal/mod.rs` (imports at lines 12–18) plus the
exact pin `alacritty_terminal = "=0.26.0"` (`Cargo.toml:17`). Nothing else
in `src/` or `tests/` imports it (verified by grep).

| API | Used for | Location |
|---|---|---|
| `term::Term<VoidListener>` | The grid/state owner | `terminal/mod.rs` (`TerminalState.term`) |
| `term::Config { scrolling_history }` | Scrollback cap (default 20,000) | `TerminalState::new` |
| `term::test::TermSize` | (wraps cols/rows for `Term::new`/`resize`) | `new`, `resize` |
| `event::VoidListener` | Null event sink — see §2 gap | `Term` type param |
| `vte::ansi::{Processor, StdSyncHandler}` | Byte parser driver; `advance(&mut term, bytes)` in `feed()` | `feed` |
| `grid::Dimensions` (`columns()`, `screen_lines()`) | Size queries | throughout snapshot/projection code |
| `grid().history_size()` | Scrollback length | `total_lines`, `snapshot`, `char_offset` |
| `grid()[Line(n)][Column(m)]` indexing, negative lines = history | Cell access incl. scrollback | `cell_at` |
| `grid().cursor.point` (`line.0`, `column.0`) | Caret position (`cursor_abs`, `caret_offset`, snapshot cursor) | several |
| `term::cell::Cell { c, fg, bg, flags }` | Char + colours + attributes | `snapshot`, `cell_text` |
| `Cell::zerowidth()` | Combining-char storage (cell extra) | `cell_text` |
| `term::cell::Flags` (`INVERSE BOLD ITALIC BOLD_ITALIC UNDERLINE DOUBLE_UNDERLINE WIDE_CHAR_SPACER LEADING_WIDE_CHAR_SPACER HIDDEN`) | Style + wide-cell invariants | `snapshot`, `is_spacer` |
| `vte::ansi::Color::{Named, Spec(Rgb), Indexed}`, `NamedColor::*` (incl. Dim/Bright variants) | Colour resolution to our `Rgb` | `resolve_color` (256-palette computed by us) |
| `term::TermMode::BRACKETED_PASTE` via `term.mode()` | Paste wrapping decision | `bracketed_paste()` |
| `term.resize(TermSize)` | Grid resize (engine reflows) | `resize` |

Widget-facing surface of our wrapper (what any replacement must provide):
`feed`, `resize`, `columns`, `rows`, `history_size`, `total_lines`,
`total_chars`, `snapshot(scroll)`, `all_text`, `line_text`, `line_char_len`,
`char_offset`, `position_of_offset`, `caret_offset`, `bracketed_paste`
— consumed by `src/app/terminal_widget.rs` (poll loop, snapshot paint,
a11y vfuncs, resize) and by tests.

## 2. Responsibilities currently delegated to alacritty_terminal (+ vte)

Upstream sizes for scale: `alacritty_terminal` ≈ 11,700 lines
(`term/mod.rs` 3,302 is the `Handler` impl; `grid/` ≈ 2,500 incl. resize
reflow and storage), `vte` parser ≈ 4,100 lines.

Delegated, in whole or part:

1. **Byte-stream parser** (`vte`): ground/escape/CSI/OSC/DCS/APC/PM/SOS
   state machine, parameter/intermediate/private-marker handling, overflow
   policy, UTF-8 decoding with replacement, malformed-sequence recovery.
2. **Grid + scrollback**: ring-buffer storage, scroll up/down, history cap
   eviction, **resize reflow** (lines rewrap on column change —
   nontrivial, and our text offsets depend on its semantics).
3. **Screen modes**: primary/alternate screen switch + cursor save/restore,
   insert mode, origin mode + scroll regions (DECSTBM), autowrap
   (DECAWM) + pending-wrap state, DECBKM, LNM, cursor-keypad/
   application-cursor, relative/absolute origin interactions.
4. **Cursor movement & editing ops**: CUU/CUD/CUF/CUB/CUP/HVP/VPA/CHA,
   ECH/IL/DL/ICH/DCH, erase display/line (ED/EL), scroll up/down (SU/SD),
   tab stops (default 8 + set/clear), backspace/tab handling.
5. **Character attributes & colours**: SGR (bold/italic/underline styles
   and colours, blink, inverse, dim, hidden, strikeout), 256-colour and
   RGB, default-colour reporting inputs; DEC special-graphics charset
   substitution; G0/G1 locking shifts (SI/SO).
6. **Unicode**: width table (wide/fullwidth = 2 cells + spacer invariant),
   combining/zero-width attachment to cells, ZWJ handling *as-is*
   (stored in zerowidth; not cluster-joined in the current engine tests).
7. **Device replies & side-effect events** — **currently dropped**:
   `Term` emits `Event::PtyWrite` (cursor-position report, DA1/DA2,
   DECRQM mode reports, colour replies, window-size replies),
   `Event::Title/ResetTitle`, `Event::ClipboardStore/Load` (OSC 52),
   `Event::Bell`, `Event::CursorBlinkingChange`, `Event::TextAreaSizeRequest`
   to its `EventListener`. Pibble passes `VoidListener`, whose
   `send_event` is a no-op — so today applications that query cursor
   position or device attributes get **no reply**, titles never reach the
   window, OSC 52 is ignored, bell is silent. Fixing this is Stage 1 of
   the migration (cheap, independent of engine choice) and should land
   regardless.
8. **Mode state we read but do not act on fully**: mouse-reporting modes
   (`MOUSE_REPORT_CLICK/MOTION/DRAG`, `SGR_MOUSE`, `UTF8_MOUSE`,
   `ALTERNATE_SCROLL`), focus reporting, kitty-keyboard flags
   (`DISAMBIGUATE_ESC_CODES`, `REPORT_*`). `Term` tracks them;
   Pibble's input side encodes only plain keys (no mouse reports, no
   kitty encoding) — replacement must at least *track and expose* them.
9. **Not used at all by Pibble** (upstream provides, we bypass): damage
   tracking, internal selection model, search, vi mode, hyperlink
   storage (OSC 8 is parsed into cell extras upstream; we never read it).

## 3. Modules already independent of the engine

- `src/pty/` — `portable-pty` + std threads only. Zero engine coupling.
- `src/render/` — consumes only our `Snapshot`/`CellSnap`/`Rgb`. Zero coupling.
- `src/accessibility/` — pure `&str` helpers. Zero coupling.
- `src/config/` — zero coupling.
- `src/app/keys.rs` — pure key translation. Zero coupling.
- `src/app/terminal_widget.rs` — coupled only to *our* `TerminalState`
  concrete type (field type + method calls listed in §1), never to
  `alacritty_terminal` directly. This is the one seam to trait-ify.
- `tests/terminal_state.rs` — uses our wrapper API only; survives a swap.
- `spikes/terminal/` — uses the engine directly; explicitly out of scope
  (retained as Phase 0 evidence; may keep its own pin forever).

Net: the blast radius of a replacement is `src/terminal/mod.rs` plus the
widget's field type. This is unusually favourable for a swap.

## 4. Work required for a Pibble-owned engine

Estimates are rough person-weeks for one experienced engineer, assuming
the differential corpus (§7) exists. Confidence is low-medium; the
conformance tail dominates everything.

| Subsystem | Work | Est. |
|---|---|---|
| Engine trait + event/reply plumbing (Stage 1, engine unchanged) | `TerminalEngine` trait; `feed() -> Vec<EngineEvent>` (PtyWrite→PTY writer, Title→window, Bell, ClipboardStore→policy); collect from a real listener instead of `VoidListener` | 0.5–1 wk |
| Grid storage + scrollback + resize reflow | Ring buffer w/ stable absolute lines; wrap flags; reflow semantics matching oracle (the single hardest behavioural area — must decide: replicate alacritty reflow exactly, or define Pibble semantics and accept divergence) | 2–4 wk |
| Parser integration (retain `vte`) | `Handler`/`Performer` impl mapping dispatch → grid ops per §2 items 3–6; charset tables; save/restore cursor | 2–3 wk |
| Hand-written parser (optional, later gate) | DFA per DEC VT500 diagram; fuzz hardening; overflow/edge conformance | +3–5 wk beyond the above |
| Device replies + OSC/DCS surface | CPR, DA1/DA2 (must match what we *claim* in `TERM`/DA — lie consistently), DECRQM, DECRQSS if adopted, XTWINOPS subset, OSC 4/10/11/12 query+set, OSC 8 hyperlinks, OSC 52 policy hook | 1–2 wk |
| Unicode width + grapheme policy | Width table (generated from Unicode data at build time — pin version), combining attachment, wide-spacer invariants, ZWJ policy decision (store-as-is vs cluster cell) | 0.5–1 wk |
| Mouse/keyboard mode tracking + future encoding hooks | Mode bits + exposure; encoding itself is app-side (later phase) | 0.5 wk |
| Differential corpus + parity burn-down | Recordings, oracle harness, failure triage (§7) | 2–4 wk, overlapping |
| **Total to parity (with `vte` retained)** | | **≈ 8–14 person-weeks** |
| **Total with hand-written parser** | | **≈ 11–19 person-weeks** |

Explicitly *not* in this estimate: renderer damage tracking (we repaint
whole viewport), selection/search inside the engine (app-side, offsets
model already exists), kitty/Sixel graphics (later milestone), synchronized
output (mode 2026 — neither current upstream nor required for parity;
add when apps need it), Unicode *shaping* correctness beyond width
(a11y offsets vs Pango clusters — renderer-side, ongoing).

## 5. Compatibility requirements

**Must (parity with today's application behaviour):**
VT100 base + xterm extensions as currently exercised: CSI cursor/editing/
scroll ops, SGR incl. 256/RGB, scroll regions + origin mode, alt screen
(1049/47/1047 semantics incl. cursor save), scrollback with cap, DECAWM
wrap + pending wrap, insert mode, tab stops, DEC special graphics,
application cursor/keys modes (input side), bracketed-paste *state*,
CJK wide + combining + invalid-UTF-8 replacement, resize reflow,
device replies once Stage 1 lands (CPR/DA at minimum).

**Should (common apps expect; upstream partially provides):**
OSC 0/2 title (surface to window), OSC 8 hyperlinks (store per-cell;
click/open is app policy), OSC 52 clipboard load/store behind explicit
policy (never silent), DECRQM mode reports, XTWINOPS title-stack/size
subset, mouse modes tracked+exposed (encoding when app-side mouse
reporting lands), focus-in/out state tracking, kitty keyboard mode
*flags* tracked (encoding later), underline styles/colours (upstream:
basic), DECALN/reset (RIS/DECSTR) correctness.

**Deferrable without destabilizing:** DCS queries beyond DECRQSS
(upstream alacritty 0.26 does not implement DECRQSS handling — parity
means also not implementing it initially), synchronized output,
modifyOtherKeys encoding, APC graphics protocols (already a later
milestone), OSC 133/633 semantic markers (Phase 4B in architecture doc),
legacy charset national variants beyond DECNRCM basics.

`TERM` and DA responses must stay truthful: whatever the new engine
implements, `TERM=xterm-256color` + DA strings must not advertise more.
Publish/adjust `TERM` only with capability changes.

## 6. Migration strategy (application never destabilizes)

- **Stage 0 — oracle harness (no prod change).** Test-only harness that
  feeds recorded byte streams to current `TerminalState` and snapshots
  `CellSnap` grids + cursor + text. Becomes the parity target. *(1 wk)*
- **Stage 1 — trait extraction + event plumbing (behaviour-improving, engine unchanged).**
  Introduce `TerminalEngine` trait wrapping current `TerminalState`
  internals; shared text-projection code (`line_text`, `char_offset`,
  `position_of_offset`, `total_chars`) moves onto trait accessors so both
  engines reuse it. Replace `VoidListener` with a collecting listener:
  `feed()` returns events; widget routes `PtyWrite`→PTY input channel,
  `Title`→window title, `Bell`→(log/no-op for now),
  `ClipboardStore`→dropped+logged pending policy. App behaviour improves
  (replies start working) with zero engine risk. **Gate: full test suite
  + GUI smoke green.**
- **Stage 2 — own grid/model behind the trait, `vte` retained.**
  Implement `PibbleEngine` (grid/scrollback/reflow/modes/attrs/replies)
  driven by `vte` dispatch. Alacritty engine remains selectable via
  config/env for A/B and instant rollback. **Gate: differential corpus
  parity (see §7) on the MUST list + interactive smoke (shell, vim, less,
  tmux) under the new engine.**
- **Stage 3 — default swap.** `PibbleEngine` becomes default;
  `alacritty_terminal` moves to dev-dependencies as oracle only.
  **Gate: two weeks of daily use / soak + fuzz run clean.**
- **Stage 4 — parser decision gate.** Either (a) keep `vte` long-term
  (recommended default: permissive licence, actively maintained,
  conformance-proven; "Pibble-owned engine" = owned grid/semantics,
  parser is a commodity lexer — same argument as using `portable-pty`),
  or (b) commission the hand-written DFA parser as a drop-in
  `Performer` source with the same corpus as gate. Decide with data,
  not ideology.
- **Stage 5 — remove oracle dependency** once corpus + external
  conformance (vttest/esctest under a real PTY) pass without it.

GTK app, PTY layer, renderer, accessibility: untouched in every stage
except Stage 1's widget event routing (additive).

Rollback at every stage is a config/env switch or a one-line default
flip; the working Phase 1 binary remains buildable from git history
(`615da92` and successors) throughout.

## 7. Testing requirements

1. **Differential oracle testing (primary gate).** Feed identical byte
   streams to Pibble engine and alacritty (dev-dependency) and compare,
   cell-by-cell: char + zerowidth, fg/bg, flags, cursor, history size,
   mode bits, and emitted replies/events. Corpus sources:
   - hand-written targeted traces per §5 MUST item;
   - upstream's ref recordings as *behavioural reference* (they cover
     vttest origin-mode etc.) — generate our own recordings by driving
     the oracle rather than copying fixture files wholesale (see §8);
   - captured real-app sessions (bash/zsh/fish, vim, less, tmux, htop,
     `top`, `git log` pager) — sanitize (no secrets/paths) before commit.
2. **External conformance:** `vttest` and esctest (Paul Williams) run
   *inside* Pibble under a PTY, results recorded per-version. These are
   the industry-standard probes; passing them is evidence, not vibes.
3. **Fuzzing:** arbitrary bytes → parser+grid must never panic, must
   maintain invariants (no spacer without wide predecessor, cursor in
   bounds, offset maps consistent). `cargo fuzz`-style target or a
   seeded PRNG loop in tests if tooling is unavailable.
4. **Property tests:** resize+feed commutativity properties that should
   hold regardless of engine (text content preserved across resizes for
   non-wrapping content; caret offset always lands on the cursor cell).
5. **Regression policy:** every divergence found during burn-down becomes
   a corpus entry *before* the fix. Existing Phase 1/1.1 test suites
   (terminal model, PTY integration, accessibility offsets) must pass
   against both engines during Stages 2–3 — they are engine-agnostic by
   construction (§3), which is precisely why they are the safety net.
6. **Soak:** rapid-output + resize-storm + scrollback-saturation runs
   (extends Phase 1.1 Priority 3 harness) on the new engine.

## 8. Licensing and attribution

Current dependency chain (verify at adoption time; crates.io was
unreachable during this assessment, so candidate licences below marked
*verify*):

- `alacritty_terminal 0.26` — **Apache-2.0**. `vte` (its parser, re-exported
  as `alacritty_terminal::vte`) — **Apache-2.0 OR MIT** (dual; choose per-use).
- Obligations if we *fork/vendor* alacritty code: include Apache licence +
  NOTICE attribution, mark modified files, no trademark use. Permitted.
  Obligations if we merely *link* it (today): include licence text in
  distributions. Either way attribution is required — budget for a
  `LICENSE`/`NOTICE` in-repo (currently **absent**: `Cargo.toml` declares
  `MIT OR Apache-2.0` but no licence files exist — fix before any vendoring).
- **GPL/LGPL hazard:** GNOME VTE is LGPL-3.0+ — do not copy its
  implementation code into Pibble (or link it in a way that imposes LGPL
  obligations we haven't chosen). Using VTE/xterm as *behavioural oracles*
  (differential testing, reading specs) is fine; translating its code is not.
  xterm (MIT/X11-style) and esctest/vttest have their own terms — verify
  before including any test data verbatim.
- **Other Rust candidates** (evaluate at Stage 2 spike, licences *verify
  before adoption*): `vte` (above), `vt100` crate, WezTerm's `termwiz`
  (larger surface than needed; full cell/surface model). Prefer the
  smallest permissive dependency that fits the trait.
- **Clean-room note for a hand-written parser:** implementing the DEC
  VT500 state diagram from the published specification is standard
  practice; keep notes citing the spec, avoid translating any specific
  implementation's tables/comments.
- Project licence decision interacts: MIT-or-Apache (declared) is
  compatible with Apache-2.0-derived code (with notices) and with
  MIT/Apache candidates. A future move to GPL would be one-way from
  Apache-2.0 (GPLv3-compatible only) — decide before vendoring, not after.

## 9. Risks and recommendation

- **Biggest risk is reflow semantics**, not parsing: alacritty's resize
  reflow defines our current text-offset behaviour. The differential
  corpus must pin resize cases early, or Stage 2 will thrash.
- **Conformance tail is unbounded** if scope creeps ("just also support
  kitty graphics while we're in here"). The MUST/SHOULD/defer list in §5
  is the control.
- **Bus-factor swap:** we trade upstream maintenance for our own. That is
  the *point* of the request, but it converts a dependency into a
  permanent workstream (~ownership of §7 suite forever). Accept explicitly.
- **Recommendation:** approve Stages 0–2 as a bounded programme with the
  stated gates; defer the hand-written-parser decision to Stage 4 data.
  Expected total to a default-swapped, oracle-verified own engine:
  **≈ 8–14 person-weeks** (vte retained). The working application is
  preserved at every step by construction (§3, §6).

*Phase 1.1 hardening remains paused; this assessment changes no code.
Stage 1 (trait extraction + event plumbing) is the natural resumption
point since it fixes the dropped-replies gap independently of the swap.*
