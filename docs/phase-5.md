# Phase 5 — accessibility completion and remote capabilities (record)

Date: 2026-12-12. Status: SSH transport implemented; Orca acceptance
gate attempted in isolation and later partially validated in Wayland; braille
and remote-session persistence remain open by design/hardware.

## SSH transport (implemented)

Config key `ssh = user@host`: panes spawn the system OpenSSH client in
the PTY (`ssh <host>`) instead of a local shell, reusing the existing
PTY lifecycle, resize, and termination (tree kill reaches ssh and any
local children). Host-key checking, agent, and config all come from
OpenSSH — no embedded SSH stack, no listener. Verified by smoke test
with an unresolvable host: ssh's error renders in the pane, the
process-exited banner shows, close is clean with no orphans.

Reconnect persistence is **not** claimed: if ssh drops, the pane's
process is gone. Keeping a remote session alive across disconnects
requires a server-side mux (e.g. tmux/screen on the remote — which
works over this transport today) or a future Pibble remote agent.

## Orca acceptance attempt (historical isolated Xvfb, 2026-12-12)

Method: Xvfb + Openbox + `dbus-run-session`, Orca 51.1 with
`--debug-file`, Pibble focused via xdotool, typed `echo orca-smoke`.
The host Wayland session was deliberately not used (screen-reader
speech over the user's active desktop).

Findings from Orca's debug log:

- Orca started, registered text/caret/focus listeners, and enumerated
  the Pibble objects (30 mentions).
- Orca received our window-title changes as
  `object:property-change:accessible-name` events carrying the shell
  prompt title — the Stage 1 title pipeline demonstrably reaches Orca.
- Orca **never established a locus of focus** in this nested Xvfb
  environment (81× `Locus of focus is None`, dead-object focus events).
  This is the same nested-X11 focus failure recorded in the historical validation;
  it is an environment limitation, not evidence about the widget on a
  real desktop session.
- No speech dispatch of terminal content was observed in this run.
  The strongest accessibility evidence remains Phase 1: pyatspi on the
  host Wayland session retrieving role `terminal`, label, full text
  (incl. live prompt), caret and selection from the real widget.

That isolated test did not pass because its AT-SPI registry/focus setup
was not representative. A later Wayland-session run reached the
terminal, spoke current and historical output, announced selection, and
followed focus into a second pane. The full acceptance gate remains open
until a human verifies the complete keyboard review workflow and braille
output where available. Do not describe this as complete Orca support.

## Plugins

Implemented as Lua actions (Phase 4): user-configured `.lua` files,
palette-invoked, `pibble.*` API. No other plugin interface exists;
capability-gated expansion (filesystem/process access for plugins)
remains future design work, per architecture §11 (a Lua sandbox is
not a security boundary; hostile-code isolation would need separate
processes).

## Umbra integration

None, deliberately: Pibble runs standalone on stock Linux; Umbra
packaging is a Phase 6/7 item in the architecture milestone list.
No Umbra-specific dependencies were introduced.
