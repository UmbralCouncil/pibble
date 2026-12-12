# Pibble — canonical install layout used by all distro packages.
PREFIX ?= /usr
DESTDIR ?=
CARGO ?= cargo
VERSION := $(shell sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -1)

.PHONY: all build install uninstall check clean
all: build

build:
	$(CARGO) build --release --locked

install: build
	install -Dm755 target/release/pibble "$(DESTDIR)$(PREFIX)/bin/pibble"
	install -Dm644 assets/org.pibble.Pibble.desktop "$(DESTDIR)$(PREFIX)/share/applications/org.pibble.Pibble.desktop"
	install -Dm644 assets/org.pibble.Pibble.png "$(DESTDIR)$(PREFIX)/share/icons/hicolor/512x512/apps/org.pibble.Pibble.png"
	install -Dm644 assets/org.pibble.Pibble.png "$(DESTDIR)$(PREFIX)/share/pixmaps/org.pibble.Pibble.png"
	install -Dm644 LICENSE-MIT "$(DESTDIR)$(PREFIX)/share/doc/pibble/LICENSE-MIT"
	install -Dm644 LICENSE-APACHE "$(DESTDIR)$(PREFIX)/share/doc/pibble/LICENSE-APACHE"
	install -Dm644 NOTICE "$(DESTDIR)$(PREFIX)/share/doc/pibble/NOTICE"
	install -Dm644 README.md "$(DESTDIR)$(PREFIX)/share/doc/pibble/README.md"

uninstall:
	rm -f "$(DESTDIR)$(PREFIX)/bin/pibble"
	rm -f "$(DESTDIR)$(PREFIX)/share/applications/org.pibble.Pibble.desktop"
	rm -f "$(DESTDIR)$(PREFIX)/share/icons/hicolor/512x512/apps/org.pibble.Pibble.png"
	rm -f "$(DESTDIR)$(PREFIX)/share/pixmaps/org.pibble.Pibble.png"
	rm -rf "$(DESTDIR)$(PREFIX)/share/doc/pibble"

check:
	$(CARGO) test --locked

clean:
	$(CARGO) clean
