#!/bin/sh
set -eu
Xvfb :97 -screen 0 1280x800x24 >/tmp/pibble-xvfb.log 2>&1 &
xvfb_pid=$!
trap 'kill "$xvfb_pid" 2>/dev/null || true' EXIT
sleep 1
DISPLAY=:97 WAYLAND_DISPLAY= /tmp/pibble-accessibility-spike >/tmp/pibble-accessibility-app.log 2>&1 &
app_pid=$!
sleep 2
window_id=$(DISPLAY=:97 xdotool search --name 'Pibble AT-SPI spike' | head -1)
DISPLAY=:97 xdotool windowfocus "$window_id"
DISPLAY=:97 xdotool key --window "$window_id" Page_Up
DISPLAY=:97 xdotool key --window "$window_id" shift+Left
python3 spikes/accessibility/query.py
wait "$app_pid"
