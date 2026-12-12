#!/bin/sh
set -eu
Xvfb :97 -screen 0 1280x800x24 >/tmp/pibble-xvfb.log 2>&1 &
xvfb_pid=$!
trap 'kill "$xvfb_pid" 2>/dev/null || true' EXIT
sleep 1
export XDG_SESSION_TYPE=x11 GDK_BACKEND=x11
unset WAYLAND_DISPLAY
DISPLAY=:97 openbox >/tmp/pibble-openbox.log 2>&1 &
wm_pid=$!
sleep 1
DISPLAY=:97 orca --debug-file=/tmp/pibble-orca-debug.log >/tmp/pibble-orca-stdout.log 2>&1 &
orca_pid=$!
sleep 2
DISPLAY=:97 /tmp/pibble-accessibility-spike >/tmp/pibble-accessibility-app.log 2>&1 &
app_pid=$!
sleep 1
window_id=$(DISPLAY=:97 xdotool search --name 'Pibble AT-SPI spike' | head -1)
DISPLAY=:97 xdotool windowfocus "$window_id"
DISPLAY=:97 xdotool key --window "$window_id" shift+Left
wait "$app_pid"
kill "$orca_pid" 2>/dev/null || true
kill "$wm_pid" 2>/dev/null || true
