# Pibble Phase 0.7 integration validation

Date: 2026-12-10. Isolated experiments only; no production application implementation. This record extends the [Phase 0.5 record](phase-0.5-validation.md).

## Test environment and reproducibility

- Host: x86_64, AMD Ryzen 9 5900X, 24 logical CPUs; Wayland desktop with an X11 display available. The flake provides GTK 4.24.1, Pango 1.58.2, Orca 51.1 and Rust tooling. GPU model/driver and compositor presentation timestamps were not captured.
- Terminal: `nix build .#default && ./result/bin/pibble-terminal-spike`. The isolated source is [`spikes/terminal/src/main.rs`](../spikes/terminal/src/main.rs).
- Rendering: in `nix develop`, compile `spikes/rendering/bench.c` with `cc -O2 ... $(pkg-config --cflags --libs gtk4)`, then run `GSK_RENDERER={cairo,gl,vulkan} /tmp/pibble-render-bench 40 {1,4} {1,2,3}`. Mode 1 scrolls generated text, mode 2 shapes multilingual text, mode 3 scrolls text plus 16 64×64 RGBA textures. Each requests 120 frames with a 16 ms timer. `spikes/rendering/font-fallback.c` is compiled with `pkg-config pangocairo`.
- Accessibility: compile `spikes/accessibility/terminal.c` with `pkg-config gtk4`; run `/tmp/pibble-accessibility-spike two-panes` with `orca --debug-file=...` in the existing Wayland session. `spikes/accessibility/query.py` inspects AT-SPI. The Xvfb keyboard and isolated-bus scripts remain diagnostic experiments; the isolated bus could not activate its accessibility registry.

## PTY and terminal state

`portable-pty` 0.9.0 created a real PTY. The spike launched Bash and Zsh, wrote `hello` to the PTY, read `PTY:hello` from the shell, resized to 31×91 and read `31 91` from `stty size`, fed the returned bytes into `alacritty_terminal::Term`, and observed successful exit. A separate `sleep 30` child was killed and reaped with an unsuccessful exit status. Fish was absent on this host. This validates basic local process lifecycle, PTY I/O, resize propagation and parser integration. It does **not** validate foreground job control, SIGINT/SIGWINCH delivery to interactive programs, shell startup files, or clean cancellation of a whole process group. The spike's `Child::kill()` test is termination, not a comprehensive signal test.

The state assertions from Phase 0.5 still pass: visible cells, scrollback, alternate screen, and terminal resize. For sustained parser load, the spike fed 100,000 lines (5,200,000 bytes) to a 80×24 `Term` with a 20,000-line history cap. One run took 0.071 s, about 70.02 MiB/s, and retained exactly 20,000 history rows. This is parser/grid throughput in memory; it excludes PTY I/O, UI updates, GPU work and accessibility projection. It is a single-run observation, not a statistically stable performance target.

## Unicode behavior

| Input | Observed logical state | Assessment |
| --- | --- | --- |
| `界` | Wide-cell flag, cursor advances 2 columns | Pass for this CJK sample |
| `e` + combining acute | Base `e`, accent in cell's zero-width list, cursor advances 1 | Pass for this sample; renderer/AT-SPI mapping still needed |
| `😀` | Wide-cell flag, cursor advances 2 | Pass for this sample |
| `👩‍💻` | Woman and laptop occupy two wide cells; ZWJ stored in first cell's zero-width list; cursor advances 4 | **Not a joined two-cell emoji cluster** in this engine state; shaping and cursor policy need design |
| Hebrew `אב` | Logical order preserved, cursor advances 2 | Bidi *visual* reordering not provided by the grid; rendering and selection mapping need validation |
| `A` + invalid UTF-8 byte + `B` | `A�B`, cursor advances 3 | Replacement behavior observed |

Pango font matching for `ASCII 界 😀 👩‍💻 עברית` chose DejaVu Sans Mono, Noto Sans Mono CJK KR, Noto Color Emoji and FreeMono in separate runs. This validates font fallback selection on this host, not visual glyph quality or cell alignment.

## GTK rendering baseline

GTK instantiated the requested `GskCairoRenderer`, `GskGLRenderer`, and `GskVulkanRenderer`. Values below are one local run. Snapshot time is CPU time building GTK render nodes, averaged per paint. Paint interval is between GDK `after-paint` callbacks; it is **not** display presentation latency. All runs reported zero usable `GdkFrameTimings` presentation timestamps.

| Backend | Workload | Snapshot avg, ms | Paint interval p50 / p95, ms |
| --- | --- | ---: | ---: |
| Cairo | 40 scrolling rows | 0.644 | 16.642 / 17.192 |
| Cairo | 40 Unicode-heavy rows | 4.053 | 16.660 / 17.275 |
| Cairo | 40 rows + 16 textures | 0.635 | 16.663 / 17.053 |
| Cairo | Four panes × 40 scrolling rows | 2.409 | 16.648 / 17.173 |
| OpenGL | 40 scrolling rows | 0.664 | 16.664 / 16.779 |
| OpenGL | 40 Unicode-heavy rows | 3.943 | 16.672 / 17.205 |
| OpenGL | 40 rows + 16 textures | 0.675 | 16.666 / 16.814 |
| OpenGL | Four panes × 40 scrolling rows | 2.518 | 16.675 / 17.226 |
| Vulkan | 40 scrolling rows | 0.674 | 16.646 / 16.958 |
| Vulkan | 40 Unicode-heavy rows | 3.788 | 16.659 / 16.739 |
| Vulkan | 40 rows + 16 textures | 0.740 | 16.641 / 17.134 |
| Vulkan | Four panes × 40 scrolling rows | 2.466 | 16.659 / 17.156 |

The 16 ms timer dominates paint intervals; these data cannot rank GPU backends. Unicode-heavy layout construction costs about six times the simple scrolling text path, making shaped-run caching important. The test does not measure actual screen presentation, GPU command time, input-to-photon latency, protocol image decoding, or rendering a 20,000-line history. The large history test above measures terminal storage only. A better benchmark needs presentation feedback from a supported compositor/driver or external frame capture and a bounded update queue from the real terminal state to multiple widgets.

## Orca acceptance evidence

The nested X11 environment had an active X window but its isolated AT-SPI bus could not activate `org.a11y.atspi.Registry`. The existing Wayland session resolved that test environment failure. Orca's debug log on Wayland reported the custom `terminal` object, active terminal script, focus events, caret and text-change events, and speech dispatch. The `pyatspi` client independently retrieved text, caret and selection from the widget.

| Criterion | Evidence | Result |
| --- | --- | --- |
| Focus terminal | Orca received focused state and made the terminal its locus of focus | Pass in Wayland run |
| Read contents | Orca issued speech for `current: café 世界 😀` | Pass for current line |
| Track caret | Orca processed caret offsets 65/76 and later history offsets | Pass for event tracking; detailed character review untested |
| Navigate selections | AT-SPI reported one selection after real X11 `xdotool` Shift+Left; Wayland Orca said `selected` after a timed selection action | Partial: selection text and combined keyboard+Orca workflow untested |
| Useful output changes | Orca spoke the changed current line plus `new output` | Partial: output is heard, but it repeated the line; announcement policy needed |
| Historical output | Timed Page Up actions moved the caret into history; an explicit GTK announcement made Orca speak `history: second command` and braille log showed that line | Partial: real keyboard navigation and Orca review were verified separately, not in one workflow |
| Multiple panes | A second terminal object gained focus; Orca issued speech for its current line | Pass for programmatic pane focus; keyboard pane switching untested |

No human listener or braille device verified the sound/tactile result; the evidence is Orca's speech and braille debug output. The probe's Page Up history announcement is deliberate and limited to a navigation action; production policy must avoid announcing every character or output byte. The probe still lacks full word/sentence granularity, text extents, offset-at-point, selection text review, and efficient large-scrollback exposure. **Orca compatibility remains conditional**, despite successful focus and speech in the Wayland test.

## Integration and technology assessment

The terminal engine and renderer are independent in these spikes, but have not yet been connected with a real versioned state handoff. A production design should give one owner exclusive mutable access to `Term`, publish bounded immutable snapshots/damage records, and let GTK rendering and accessibility consume the same revision. Avoid holding a terminal lock during Pango shaping or AT-SPI calls; either can block. Multiple views need per-view scroll position and damage cursors without duplicating mutable terminal authority. Resize/reflow must invalidate visual and accessibility offset maps atomically. Backpressure is needed when PTY output exceeds render or AT-SPI update throughput.

`alacritty_terminal` 0.26.0 (Apache-2.0) and its `vte` 0.15.0 dependency (Apache-2.0 OR MIT) are suitable candidates for baseline state and parsing. `portable-pty` 0.9.0 (MIT) passed basic local PTY tests. GTK 4.24.1/GSK/Pango proved custom widget rendering and AT-SPI export; GTK/GSK are LGPL-2.1-or-later. No project license or full transitive license audit has been selected. Retain the provisional stack, with **no architectural approval yet**. Required gates are a full Orca keyboard workflow (including selections/history), real presentation measurements, PTY job-control and signal tests, and a shared-state multi-view integration test.
