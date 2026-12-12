"""Check that AT-SPI focus follows tab and pane navigation under Xvfb.

Manual test (not wired into cargo/Nix checks — it needs a display):

    nix shell nixpkgs#python3Packages.pyatspi nixpkgs#xdotool nixpkgs#xorg-server \\
        -c xvfb-run -a python3 tests/atspi_pane_focus.py <path-to-pibble-binary>

Verifies the stable pane labels emitted by `sync_pane_labels` track tab
and split navigation and that AT-SPI focus follows keyboard focus.
"""

import os
import subprocess
import sys
import tempfile
import time

import pyatspi


def terminals(node):
    if node.getRoleName() == "terminal":
        yield node
    for child in node:
        if child:
            yield from terminals(child)


def focused_terminal():
    for app in pyatspi.Registry.getDesktop(0):
        if app and "pibble" in app.name.lower():
            for term in terminals(app):
                if term.getState().contains(pyatspi.STATE_FOCUSED):
                    return term.name
    return None


def wait_for(label):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        name = focused_terminal()
        if name and label in name:
            return
        time.sleep(0.15)
    raise AssertionError(f"expected focused {label!r}; got {focused_terminal()!r}")


def main():
    binary = sys.argv[1] if len(sys.argv) > 1 else "target/debug/pibble"
    with tempfile.TemporaryDirectory() as config:
        env = os.environ.copy()
        env["GTK_A11Y"] = "atspi"
        env["GDK_BACKEND"] = "x11"
        env["XDG_CONFIG_HOME"] = config
        app = subprocess.Popen([binary], env=env)
        try:
            wait_for("pane 1 of 1, tab 1 of 1")
            window = subprocess.check_output(
                ["xdotool", "getwindowfocus"], text=True
            ).strip()
            subprocess.run(["xdotool", "windowfocus", "--sync", window], check=True)
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+t"], check=True)
            wait_for("pane 1 of 1, tab 2 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+Tab"], check=True)
            wait_for("pane 1 of 1, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+s"], check=True)
            wait_for("pane 1 of 2, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+Right"], check=True)
            wait_for("pane 2 of 2, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+alt+w"], check=True)
            wait_for("pane 1 of 1, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+s"], check=True)
            wait_for("pane 1 of 2, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+s"], check=True)
            wait_for("pane 1 of 1, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+s"], check=True)
            wait_for("pane 1 of 2, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+alt+w"], check=True)
            wait_for("pane 1 of 1, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+s"], check=True)
            wait_for("pane 1 of 2, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+h"], check=True)
            wait_for("pane 1 of 3, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+alt+w"], check=True)
            wait_for("pane 2 of 2, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+alt+w"], check=True)
            wait_for("pane 1 of 1, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+s"], check=True)
            wait_for("pane 1 of 2, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+h"], check=True)
            wait_for("pane 1 of 3, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+h"], check=True)
            wait_for("pane 1 of 2, tab 1 of 2")
            subprocess.run(["xdotool", "key", "--window", window, "ctrl+shift+s"], check=True)
            wait_for("pane 1 of 1, tab 1 of 2")
            print("AT-SPI pane focus passed")
        finally:
            app.terminate()
            try:
                app.wait(timeout=3)
            except subprocess.TimeoutExpired:
                app.kill()
                app.wait()


if __name__ == "__main__":
    main()
