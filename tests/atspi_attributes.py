"""Smoke test for the AT-SPI text attribute query Orca makes on focus.

Run from the development shell: python3 tests/atspi_attributes.py target/debug/pibble
"""

import os
import subprocess
import sys
import time

import pyatspi


def terminals(node):
    if node.getRoleName() == "terminal":
        yield node
    for child in node:
        if child:
            yield from terminals(child)


def main():
    binary = sys.argv[1] if len(sys.argv) > 1 else "target/debug/pibble"
    env = os.environ.copy()
    env["GTK_A11Y"] = "atspi"
    app = subprocess.Popen([binary], env=env)
    try:
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            if app.poll() is not None:
                raise RuntimeError(f"Pibble exited before AT-SPI query: {app.returncode}")
            for candidate in pyatspi.Registry.getDesktop(0):
                if not candidate or "pibble" not in candidate.name.lower():
                    continue
                for terminal in terminals(candidate):
                    text = terminal.queryText()
                    defaults = text.getDefaultAttributes()
                    assert defaults, "terminal returned null default attributes"
                    text.getAttributeRun(0, True)
                    assert app.poll() is None, "Pibble crashed during attribute query"
                    print("AT-SPI terminal attribute query passed")
                    return
            time.sleep(0.2)
        raise RuntimeError("Pibble terminal did not appear on AT-SPI")
    finally:
        app.terminate()
        try:
            app.wait(timeout=3)
        except subprocess.TimeoutExpired:
            app.kill()
            app.wait()


if __name__ == "__main__":
    main()
