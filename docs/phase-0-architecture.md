# Pibble: Phase 0 architecture assessment

Status: proposed. Updated 2026-12-10. Isolated Phase 0.5 and 0.7 spikes exist; no application implementation has begun. See the [Phase 0.7 validation record](phase-0.7-validation.md).

## 1. Repository assessment

The repository contains only a newly initialized `.git` directory. There are no tracked files, language, build system, tests, or existing architecture to preserve. The initial branch is `master` and has no commits. On the inspected host, Rust 1.98.1 and Cargo 1.98.1 are installed; `pkg-config` is absent, and Orca is installed. Consequently, native GTK build and real Orca integration have **not** been validated here.

## 2. Recommendation and decision gates

Use Rust for the application and terminal state, GTK 4 with gtk4-rs for the Linux window and accessibility tree, and an adapted `alacritty_terminal` engine for VT state. Use a custom GTK terminal widget whose logical state is owned outside GTK rendering. Start graphics with GTK snapshots, Pango shaping, and GSK's GPU renderers; retain GSK Cairo as the software path. This is a **provisional** stack, subject to the spikes below. Do not start Phase 1 until the accessibility and rendering spikes pass.

GTK 4.14 is the proposed minimum because `GtkAccessibleText` was introduced there. The packaging plan must state that baseline clearly; older distribution releases will need a newer GTK runtime or cannot run Pibble. `GtkAccessibleText` exposes text, caret, selection, attributes, and text change notifications, while GTK's accessibility layer exports objects to AT-SPI. Some interface methods, including setting the caret and selection through the interface, appeared only in GTK 4.22; Pibble's own keyboard review commands must work on the 4.14 baseline. [GTK AccessibleText](https://docs.gtk.org/gtk4/iface.AccessibleText.html), [GTK accessibility](https://docs.gtk.org/gtk4/section-accessibility.html)

**Required pre-implementation spikes** (small, disposable prototypes, with findings in the validation record):

1. Build a Rust GTK 4.14 custom widget implementing `GtkAccessibleText`; verify text, caret, selection, focus, and change events with AT-SPI inspection and real Orca on Wayland and X11. Test whether gtk4-rs subclassing exposes every needed virtual method without unsafe glue.
2. Render a representative 100k-line workload using GTK snapshots and Pango under GSK OpenGL/Vulkan and Cairo. Measure input latency, frame time, memory, scaling, emoji, and ligatures. Check whether GSK's glyph caching and partial redraw are sufficient; GSK does not offer Pibble direct glyph-atlas control.
3. Wrap `alacritty_terminal` behind Pibble-owned state and feed malformed and ordinary VT traces. Verify stable line identity, scrollback/reflow behavior, and a useful damage/event API for both rendering and accessibility. Audit upstream API and protocol gaps.

If GTK's custom accessible text path fails the Orca gate, evaluate a small C/GTK shim or Qt 6's `QAccessibleTextInterface` before choosing a GUI foundation. If GSK misses measured rendering targets, retain the same state/view contracts and evaluate a dedicated GPU path (for example OpenGL via `GtkGLArea`, or wgpu with a GTK-compatible presentation path). That path would require explicit atlas, composition, and Cairo fallback work. A standalone wgpu/winit UI is lower priority because it requires a separate Linux accessibility integration. Qt has a mature text accessibility interface but brings a C++/Rust binding and packaging boundary. [Qt text interface](https://doc.qt.io/qt-6/qaccessibletextinterface.html), [wgpu backends](https://docs.rs/wgpu/latest/wgpu/struct.Backends.html)

## 3. Subsystem architecture

```mermaid
flowchart LR
    PTY[Local PTY / future transport] --> IO[Session I/O actor]
    IO --> VT[VT engine adapter]
    VT --> STATE[Logical terminal model]
    STATE --> RENDER[Renderer projection]
    STATE --> A11Y[Accessible text projection]
    STATE --> BLOCKS[Command block index]
    STATE --> SEARCH[Search / selection]
    RENDER --> GTK[GTK window and pane widget]
    A11Y --> GTK
    BLOCKS --> GTK
    CONFIG[Config and actions] --> GTK
    MUX[Workspace manager] --> IO
    MUX --> GTK
```

The **logical terminal model** owns primary and alternate grids, scrollback, cell attributes, cursor, selections, hyperlink spans, image references, stable logical line IDs, terminal modes, and semantic markers. It exposes immutable, versioned snapshots plus bounded change records. The renderer consumes those records and may discard/rebuild caches; it never owns terminal contents. Accessibility and search read the same model through projections. The UI thread owns GTK objects; PTY reading and parsing happen off the UI thread, with bounded batches and backpressure. A transport interface later covers local PTY, SSH, Unix socket, and serial streams without giving each a different terminal state model.

Proposed Rust workspace boundaries, created only when implementation starts:

| Component | Responsibility | Key boundary |
| --- | --- | --- |
| `pibble-core` | VT adapter, grid, scrollback, modes, semantic events | No GTK or GPU dependency |
| `pibble-session` | PTY, process lifecycle, transport I/O | Bytes in/out; resize and exit events |
| `pibble-renderer` | Font shaping, scene/cache, damage, software path | Read-only state snapshots |
| `pibble-accessibility` | Text projection, offsets, announcements, review navigation | Read-only state and explicit actions |
| `pibble-ui` | GTK windows, pane widget, input, menus | Composes services; owns GTK thread |
| `pibble-mux` | Tabs, layout tree, workspace metadata, save/restore | Session IDs, never live process serialization |
| `pibble-config` | Typed settings, themes, keybindings, reload | Validated configuration revisions |
| Later optional crates | Shell integration, remote, scripting, images, Umbra bridge | Feature gated and separately tested |

Avoid creating every crate up front. Start with `core`, `session`, `renderer`, `accessibility`, and `ui`; split further when a real boundary needs it. Record an architecture decision before changing the state ownership or GUI toolkit.

## 4. Dependency evaluation

| Need | Candidate and decision | Why / limit |
| --- | --- | --- |
| VT parser and grid | **Adapt `alacritty_terminal`** | It supplies a `Term`, grid, selection, PTY loop pieces and `vte` parser. Pibble must own a stable model API and add semantic/image support; upstream internals and upgrade cost are risks. [API](https://docs.rs/alacritty_terminal/latest/alacritty_terminal/) |
| Parser alone | `vte` | Good fallback if the engine cannot satisfy semantics, but it only parses bytes and would force Pibble to build the entire terminal model. [API](https://docs.rs/vte/latest/vte/) |
| Complete GTK terminal | GNOME VTE / `vte4` | Strong compatibility, PTY and accessibility baseline, useful as a comparison oracle. Its internal model/rendering are widget owned, so it cannot supply Pibble's shared structured state and independent renderer as proposed. [VTE API](https://gnome.pages.gitlab.gnome.org/vte/gtk4/class.Terminal.html), [Rust bindings](https://docs.rs/vte4/latest/vte4/) |
| PTY | **Evaluate `portable-pty` first** | Spawn, resize, child lifecycle, and serial abstraction exist. Verify Linux controlling terminal, signal handling, file-descriptor closure, and child reaping before adoption. [API](https://docs.rs/portable-pty/latest/portable_pty/) |
| GUI and a11y | **GTK 4.14+ / gtk4-rs** | Native Wayland/X11 and GTK accessible objects; custom text projection still must be proven with Orca. [GTK API](https://docs.gtk.org/gtk4/iface.AccessibleText.html) |
| Rendering and fonts | **GSK + Pango/Fontconfig** | GSK has OpenGL, Vulkan and Cairo renderers; Pango handles shaping, fallback and font features. GTK owns GPU glyph caching, so explicit atlas control would be a later custom renderer task if profiling warrants it. [GSK](https://docs.gtk.org/gtk4/drawing-model.html), [Pango](https://docs.gtk.org/Pango/pango_rendering.html) |
| Config | TOML + Serde (proposed) | Typed, human-readable static settings; atomic validated reload is Pibble code. Lua is later and separate from baseline config. |
| Scripting | `mlua` with Lua 5.4 (candidate) | Runtime bindings exist, including memory limits; restricting APIs and execution time is Pibble's responsibility. A Lua sandbox is not a process security boundary. [mlua source/API](https://docs.rs/mlua/latest/src/mlua/state.rs.html) |
| SSH | OpenSSH subprocess first (candidate) | Reuses established config, agent and host-key handling. Evaluate UX and PTY behavior before considering an embedded SSH library. No listener by default. |

Do not lock dependency versions or claim licenses are cleared until the first Cargo manifest and license audit. The Rust crates named above are candidates, not installed dependencies.

## 5. Terminal emulation strategy

The adapter owns VT actions and replies, including CSI/OSC/SGR, alternate screen, mouse modes, bracketed paste, cursor, resize, Unicode width, and color. Keep a reference corpus for xterm behavior and compare against established terminals for ambiguous sequences. Add protocol conformance fixtures, fuzz parser input, and set caps for scrollback, image bytes, OSC payloads, and pending updates. Test resize/reflow, wide and combining glyphs, full-screen applications, and malformed sequences. `TERM` must reflect only supported capabilities; publish a terminfo entry when Pibble-specific features require one.

Selections anchor to stable logical lines and cell/grapheme positions, not pixel coordinates. A projection maps cells to Unicode text and accessible character offsets. Screen clearing and alternate-screen switching must have explicit effects on saved selection and command marks. Terminal control sequences are untrusted input: title, hyperlink, clipboard, notifications, and image operations require bounds and policy controls. Graphics protocols are later adapters that update image references in the model rather than paint directly.

## 6. Accessibility implementation strategy

Create one accessible object per focusable pane, plus GTK-native tab, search, command list, and status controls. The pane implements `GtkAccessibleText` against a versioned text projection. Provide text by character, word and line; caret, selection, attributes, extents, and offset mapping. Keep the currently visible screen immediately available and expose bounded scrollback through explicit review navigation or a separate history view, so huge buffers do not become a single expensive AT-SPI string. Define whether offsets are Unicode character offsets at the GTK/AT-SPI boundary, and test emoji, combining marks, wide characters, and reflow. [GTK AccessibleText](https://docs.gtk.org/gtk4/iface.AccessibleText.html), [AT-SPI Text](https://gnome.pages.gitlab.gnome.org/at-spi2-core/libatspi/iface.Text.html)

Emit coalesced content changes and meaningful caret/focus changes; do not announce every PTY byte. Default speech policy: user-initiated focus, tab/pane changes, search results, command completion/failure, and optional selected output summaries. Provide quiet/standard/verbose profiles, an explicit review mode, and user override of announcement categories. Accessible command blocks should provide prompt, command, output and status as navigable items; provide keyboard actions to move among blocks and return to live input. Use the same command index for visual and Orca workflows. Orca consumes AT-SPI and supports line/word/character review, so automated interface checks alone are insufficient. [Orca overview](https://gnome.pages.gitlab.gnome.org/orca/help/index.html), [Orca review commands](https://gnome.pages.gitlab.gnome.org/orca/help/howto_documents.html)

**Acceptance gate:** a tester using Orca can launch a shell, read current line and prior output, track the cursor, select/copy text, switch tabs and panes, search history, and navigate command results without visual inspection. Run on Wayland and X11. Include rapid output, full-screen apps, resize, alternate screen, and multilingual text. Record speech and braille behavior where hardware is available. Accessibility availability and failures must be visible in diagnostics, not silently ignored.

## 7. Rendering strategy

The initial renderer builds bounded row/segment render nodes from model snapshots. It caches shaped runs by font, size, DPI scale, text, style, and fallback face, invalidating affected rows on damage and scroll. Pango supplies shaping and font fallback, including ligatures and emoji font selection; a fixed terminal cell grid still determines cursor and selection geometry. Test ligatures that span cells, combining clusters, emoji sequences, Nerd Font glyphs, mixed scripts, and HiDPI changes. [Pango fonts and glyphs](https://docs.gtk.org/Pango/pango_fonts.html)

GTK snapshots feed GSK's OpenGL or Vulkan renderer and its Cairo fallback. Rendering must be tested on real drivers, software rasterizers, Wayland and X11; selecting a GPU backend is a deployment choice, not a terminal-state choice. A configuration switch can force Cairo for diagnosis if the installed GTK supports it. GTK's renderer selection is documented through `GSK_RENDERER`. [GTK drawing model](https://docs.gtk.org/gtk4/drawing-model.html), [GTK renderer selection](https://docs.gtk.org/gtk4/running.html)

Target measurements, to be set from a reference machine before implementation: keystroke-to-frame latency, 99th-percentile frame time under scroll and resize, CPU/GPU usage at idle, memory per scrollback line, and fallback correctness. If GSK text-node overhead or cache behavior misses targets, benchmark `GtkGLArea`/OpenGL and wgpu/Vulkan against the same scene and accessibility projection before replacing the backend. Direct glyph-atlas management, image composition, and software blitting would then be Pibble-owned work; there is no claim that GSK already satisfies the atlas requirement.

## 8. Structured command blocks and session semantics

Implement Bash, Zsh and Fish hooks that emit OSC 133 A/B/C/D markers, with an opt-in or clearly documented launch policy. These delimit prompt, command entry, output and completion; `D` can carry exit status. Store monotonic timestamps locally for approximate duration. Preserve stable line ranges and command text captured at execution time. Validate marker ordering and size; if hooks are absent or invalid, treat content as ordinary terminal text and offer heuristic navigation only when labeled as such. [OSC 133 reference](https://iterm2.com/3.6/documentation-escape-codes.html)

**Output stream limit:** a conventional PTY merges stdout and stderr into one byte stream. OSC 133 does not identify which bytes came from which stream. The base command block therefore has one combined output field. Separate stderr requires a different execution/instrumentation model and cannot be promised for arbitrary interactive programs. Likewise, exit status is reliable only when a trusted shell hook reports it. Remote reconnection requires a persistent server-side mux or a managed remote agent; reconnecting SSH alone does not recover a terminated shell.

Persist **workspace layout and launch recipes**, not process memory, credentials, inherited environment, or live PTY state. Restore prompts for remote authentication through the existing agent/credential mechanism. A crash can restore panes and show prior saved non-sensitive layout metadata; exact running-process recovery is a separate feature with explicit process-domain design. Store session files with restrictive permissions and an allowlist of serializable fields.

## 9. Feature dependency graph

```mermaid
flowchart TD
    S[Phase 0 spikes and decisions] --> C[Core VT model + tests]
    S --> A[Accessible widget proof]
    S --> R[Renderer proof]
    C --> P[Local PTY terminal]
    C --> R
    C --> A
    P --> UI[Input, resize, selection, clipboard]
    R --> UI
    A --> UI
    UI --> M[Tabs, splits, workspaces]
    UI --> Q[Search and command palette]
    C --> H[OSC 133 shell hooks]
    H --> B[Structured command blocks]
    B --> Q
    B --> A
    M --> SP[Safe layout persistence]
    C --> IMG[Image protocols]
    R --> IMG
    P --> REM[Optional SSH, socket, serial]
    M --> REM
    M --> LUA[Permissioned Lua actions]
    UI --> U[Optional Umbra integration]
    SP --> U
```

## 10. Development milestones and verification

| Milestone | Deliverable | Exit test |
| --- | --- | --- |
| 0A | GTK accessible text + Orca prototype | Wayland/X11 Orca reads, caret and selection work; toolkit decision recorded |
| 0B | GSK/Pango and core adapter benchmarks | GPU/Cairo rendering and engine integration measured; decisions recorded |
| 1 | Single-window local terminal | Bash/Zsh/Fish, `vim`/`less`/`tmux`, resize, scrollback, Unicode, paste, selection, child cleanup; automated VT tests |
| 2 | Production renderer | GPU and Cairo paths, font fallback, emoji, ligatures, HiDPI, damage and performance gates |
| 3 | Accessible terminal | AT-SPI text, review, focus, selection and policy; real Orca acceptance matrix |
| 4A | Tabs, splits and workspaces | Keyboard-only management, labeled panes, layout save/restore, crash tests |
| 4B | Search and command blocks | OSC 133 hooks, navigation/copy/export, failure/status, Orca command workflow |
| 5 | Optional advanced protocols and extension | Each graphics/remote/script feature behind its own compatibility and security tests |
| 6 | Umbra packaging and integration | Independent Linux package still runs; Nix/Umbra interfaces documented |
| 7 | Stabilization and release | Compatibility, fuzz, profiling, Orca, security, documentation and reproducible build gates |

Phase 1 is not an excuse to defer accessibility design: milestone 0A is a prerequisite, and every subsequent UI feature needs an accessible acceptance criterion. `vtebench`-style throughput alone is insufficient; measure latency and idle use too.

## 11. Risks and mitigations

| Risk | Severity | Mitigation / decision trigger |
| --- | --- | --- |
| Custom GTK text interface does not behave well with Orca | Critical | Milestone 0A first; switch toolkit or add minimal bridge before main implementation |
| Engine internals cannot expose stable semantic line IDs or image anchors | High | Adapter spike and upstream audit; fork with tracked patches or move to parser-plus-model only if needed |
| GSK text rendering misses performance/atlas goals | High | Benchmark 0B; retain renderer interface; evaluate GLArea/wgpu with measured evidence |
| GTK 4.14 baseline excludes older distributions | Medium | Publish baseline; package newer GTK where feasible; test distro matrix |
| Accessibility events overwhelm speech or UI thread | High | Coalescing, bounded queues, user policies, stress and Orca tests |
| Unicode shaping diverges from cell geometry | High | Cluster/width mapping tests, ligature policy, font fallback tests |
| Graphics payloads exhaust memory or trigger parser bugs | High | Byte/dimension/time caps, isolation of decoders, fuzzing, protocol by protocol rollout |
| Shell markers are absent/spoofed/partial | Medium | Treat markers as untrusted hints; degrade gracefully; never infer stderr or status without evidence |
| Workspace restoration leaks secrets or implies process recovery | High | Allowlisted layout metadata, restrictive files, explicit relaunch/reconnect semantics |
| Lua/plugins gain ambient authority | High | Capability API, no default filesystem/process/session-content access, limits and permission review; true hostile-code isolation may need separate processes |
| Remote transport broadens attack surface | High | Optional feature, OpenSSH first, host-key validation, no listener by default |

## 12. Library versus Pibble-owned work

**Reuse:** VT parsing and baseline emulation (`alacritty_terminal`), PTY primitives (`portable-pty` if verified), GTK windowing and AT-SPI bridge, Pango font matching/shaping, GSK GPU/Cairo backends, Lua runtime, and OpenSSH transport. Compare GNOME VTE as a compatibility and accessibility reference.

**Build:** stable shared terminal-state API and semantic events; accessible text offset/scrollback projection and announcement policy; pane renderer cache/damage logic and any explicit atlas if required; command block index and shell hooks; layout tree and safe persistence; action/permission API; protocol adapters for images; Umbra integration via documented interfaces; conformance, fuzz, performance and real Orca test suites.

## 13. Decisions still open

- Confirm GTK 4.14 custom `GtkAccessibleText` interoperability with Orca on the target systems.
- Confirm whether `alacritty_terminal` supports the needed semantic hooks without a long-lived fork.
- Define numeric performance targets and reference hardware from the 0B benchmark.
- Decide the project license before importing code or publishing packages; audit all chosen dependencies.
- Define a supported distribution and GTK version matrix, plus Nix packaging strategy.
- Decide exact shell-hook activation policy and how remote hosts receive it.

This document authorizes no foundational implementation. The next action after review is the focused Phase 0 spikes and decision records, then Phase 1 only after their gates pass and the architecture is approved.

## Phase 0.7 architecture update

Real Bash and Zsh PTY sessions now pass basic input/output, resize and child lifecycle tests through `portable-pty`, with their output fed into `alacritty_terminal::Term`. A 100,000-line parser run respected a 20,000-line scrollback cap. The proposed terminal adapter remains suitable, but job control, signals beyond child termination, and stable line identity still need tests. Fish was unavailable. [Detailed evidence](phase-0.7-validation.md)

The custom GTK text widget worked with Orca in the existing Wayland session: focus, current-line speech, output-change events, an announced historical line, and focus into a second pane were observed in Orca's debug log. The history and pane actions were timed probe actions; full keyboard and selection review remain an acceptance gate. The original nested X11 failure was tied to its inaccessible AT-SPI registry. The rendering probe ran under Cairo, OpenGL and Vulkan, but supplied no presentation timestamps; its CPU snapshot and frame-clock paint intervals cannot establish GPU performance. Preserve the provisional stack and the pre-implementation decision gates.
