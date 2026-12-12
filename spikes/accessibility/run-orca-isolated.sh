#!/bin/sh
set -eu
Xvfb :98 -screen 0 1280x800x24 >/tmp/pibble-xvfb98.log 2>&1 &
xvfb_pid=$!
trap 'kill "$xvfb_pid" 2>/dev/null || true' EXIT
sleep 1
DISPLAY=:98 XDG_SESSION_TYPE=x11 GDK_BACKEND=x11 dbus-run-session -- sh -c '
  unset WAYLAND_DISPLAY
  export DISPLAY=:98 XDG_SESSION_TYPE=x11 GDK_BACKEND=x11 NO_AT_BRIDGE=0
  atspi_launcher=$(find /nix/store -path "*/libexec/at-spi-bus-launcher" -print -quit 2>/dev/null)
  "$atspi_launcher" --launch-immediately --screen-reader=1 >/tmp/pibble-atspi-launcher.log 2>&1 &
  openbox >/tmp/pibble-openbox98.log 2>&1 &
  sleep 2
  orca --debug-file=/tmp/pibble-orca-isolated.log >/tmp/pibble-orca-isolated.out 2>&1 &
  orca_pid=$!
  sleep 2
  /tmp/pibble-accessibility-spike >/tmp/pibble-accessibility-isolated.log 2>&1 &
  app_pid=$!
  sleep 2
  window_id=$(xdotool search --name "Pibble AT-SPI spike" | head -1)
  xdotool windowfocus "$window_id"
  xdotool key --window "$window_id" Page_Up shift+Left
  xprop -root _NET_ACTIVE_WINDOW > /tmp/pibble-active-window.txt
  python3 spikes/accessibility/query.py >/tmp/pibble-atspi-isolated-query.txt 2>&1 || true
  wait "$app_pid"
  kill "$orca_pid" 2>/dev/null || true
'
