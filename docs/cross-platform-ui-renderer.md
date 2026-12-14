# Cross-platform UI and renderer plan

Pibble is moving toward a GTK-independent frontend while preserving its
branding, layout, terminal state model, and accessibility requirements.

## Target stack

- `winit` for native windows, events, input, clipboard, and HiDPI metrics.
- `wgpu` for Vulkan, Direct3D 12, Metal, and compatibility backends.
- Pango/HarfBuzz/font discovery for shaping, fallback, ligatures, and metrics.
- AccessKit for AT-SPI, UI Automation, and NSAccessibility integration.
- A Pibble-owned scene/layout layer for the header, tabs, panes, search,
  palette, menus, focus rings, and scrollbars.

## Invariants

The terminal model remains authoritative and renderer-independent. Rendering,
accessibility, command blocks, selection, and session management consume
snapshots or explicit events. No graphics backend owns terminal contents.

Branding is theme data (colors, spacing, typography, and icons), not GTK
widget identity, so the current visual design can be preserved.

## Migration sequence

1. Extract a frontend-neutral view model from the current GTK widget.
2. Add a parallel `winit`/`wgpu` window using the existing terminal pipeline.
3. Port pane layout, tabs, input, clipboard, scrolling, and search.
4. Build the AccessKit tree and validate real Orca workflows.
5. Add Windows UI Automation and macOS accessibility validation.
6. Retire GTK only after the replacement passes the Linux acceptance gate.

Linux remains first: Vulkan is preferred, OpenGL is a compatibility option,
and software rendering remains available for diagnostics.
