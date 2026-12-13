#!/bin/sh
# Build Pibble distro packages (Debian .deb, Fedora/RHEL .rpm, Arch
# .pkg.tar.zst) inside stock distro containers via Docker.
# NixOS is covered by the flake (`nix build .#default`).
#
# Usage: packaging/build-distro.sh <debian|fedora|arch> [...]
# Artifacts land in dist/<distro>/.
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -1)
# Container egress proxy (host mm-tun0 drops large transfers; the LAN
# proxy at 192.168.49.1:8228 serves http/https/socks5h reliably).
PROXY=${PIBBLE_PROXY:-http://192.168.49.1:8228}
export http_proxy="$PROXY" https_proxy="$PROXY" HTTP_PROXY="$PROXY" HTTPS_PROXY="$PROXY"
OUT="$PWD/dist"
mkdir -p "$OUT"

# Tarball of the working tree (top dir pibble-<version>/) for rpm/makepkg.
make_tarball() {
  tarball="$OUT/pibble-$VERSION.tar.gz"
  stage=$(mktemp -d)
  mkdir -p "$stage/pibble-$VERSION"
  tar --exclude=.git --exclude=target --exclude=dist --exclude=result -cf - . | tar -xf - -C "$stage/pibble-$VERSION"
  tar -czf "$tarball" -C "$stage" "pibble-$VERSION"
  rm -rf "$stage"
  echo "$tarball"
}

build_debian() {
  mkdir -p "$OUT/debian"
  docker run --rm --network host -e http_proxy -e https_proxy -e HTTP_PROXY -e HTTPS_PROXY ${PLATFORM:+--platform "$PLATFORM"} -e VERSION="$VERSION" -v "$PWD:/src" -v "$OUT/debian:/out" debian:trixie sh -c '
    set -eu
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq cargo rustc pkgconf libgtk-4-dev libpango1.0-dev \
      libcairo2-dev libgdk-pixbuf-2.0-dev libgraphene-1.0-dev libatspi2.0-dev dpkg-dev
    cd /src
    cargo build --release --locked
    rm -rf /tmp/pkg && make install DESTDIR=/tmp/pkg PREFIX=/usr
    mkdir -p /tmp/pkg/DEBIAN
    arch=$(dpkg --print-architecture)
    cat > /tmp/pkg/DEBIAN/control <<EOF
Package: pibble
Version: '"$VERSION"'
Section: utils
Priority: optional
Architecture: $arch
Maintainer: Pibble Contributors <taptsecd@proton.me>
Depends: libgtk-4-1, libpango-1.0-0, libcairo2, libgdk-pixbuf-2.0-0, libgraphene-1.0-0, libatspi2.0-0t64, libglib2.0-0, hicolor-icon-theme, tmux
Homepage: https://github.com/UmbralCouncil/pibble
Description: Accessibility-first terminal emulator
 Pibble is a GPU-accelerated, accessibility-first terminal emulator
 built with Rust and GTK 4, with a Pibble-owned terminal engine,
 AT-SPI accessible text, tabs/splits, and Lua actions.
EOF
    dpkg-deb --build --root-owner-group /tmp/pkg "/out/pibble_${VERSION}_${arch}.deb"
    dpkg-deb --info "/out/pibble_${VERSION}_${arch}.deb" | head -12
    dpkg-deb -c "/out/pibble_${VERSION}_${arch}.deb" | head -20
  '
}

build_fedora() {
  tarball=$(make_tarball)
  mkdir -p "$OUT/fedora"
  docker run --rm --network host -e http_proxy -e https_proxy -e HTTP_PROXY -e HTTPS_PROXY ${PLATFORM:+--platform "$PLATFORM"} -e VERSION="$VERSION" -v "$PWD:/src" -v "$tarball:/tmp/pibble.tar.gz:ro" -v "$OUT/fedora:/out" fedora:42 sh -c '
    set -eu
    dnf install -y -q cargo rust pkgconf gtk4-devel pango-devel cairo-devel \
      gdk-pixbuf2-devel graphene-devel at-spi2-core-devel rpm-build make gcc tar gzip
    mkdir -p /tmp/rpmbuild/SOURCES /tmp/rpmbuild/SPECS
    cp /tmp/pibble.tar.gz /tmp/rpmbuild/SOURCES/pibble-$VERSION.tar.gz
    cp /src/packaging/rpm/pibble.spec /tmp/rpmbuild/SPECS/
    # Cargo.toml is the single version source of truth: normalize the
    # spec to $VERSION so a stale cargo_version cannot mismatch the tarball.
    sed -i "s/^%global cargo_version .*/%global cargo_version $VERSION/" /tmp/rpmbuild/SPECS/pibble.spec
    sed -i "s/^Version:.*/Version:        $VERSION/" /tmp/rpmbuild/SPECS/pibble.spec
    # The spec builds from the tarball; source tree for cargo is inside it.
    rpmbuild -bb --define "_topdir /tmp/rpmbuild" /tmp/rpmbuild/SPECS/pibble.spec
    cp /tmp/rpmbuild/RPMS/*/*.rpm /out/
    ls -la /out/
  '
}

build_arch() {
  tarball=$(make_tarball)
  mkdir -p "$OUT/arch"
  image=${ARCH_IMAGE:-archlinux:latest}
  case "${PLATFORM:-}" in
    *arm64*|*aarch64*)
      image=${ARCH_IMAGE:-archlinuxarm:local}
      if ! docker image inspect "$image" >/dev/null 2>&1; then
        # NOTE: Arch Linux ARM (ALARM) mirrors currently serve proof-of-
        # expiry TLS certs and a stale rootfs; download with -k to a
        # temp file (no masked pipe failures), sanity-check size, import.
        echo "Importing Arch Linux ARM rootfs as $image (one-time download)..." >&2
        tmp_tarball=$(mktemp)
        curl -fkL -o "$tmp_tarball" https://os.archlinuxarm.org/os/ArchLinuxARM-aarch64-latest.tar.gz
        size=$(stat -c %s "$tmp_tarball")
        if [ "$size" -lt 100000000 ]; then
          echo "ALARM tarball suspiciously small ($size bytes); upstream may be stale/unavailable" >&2
          exit 1
        fi
        docker import --platform linux/arm64 "$tmp_tarball" "$image"
        rm -f "$tmp_tarball"
      fi
      ;;
  esac
  docker run --rm --network host -e http_proxy -e https_proxy -e HTTP_PROXY -e HTTPS_PROXY -e CARGO_BUILD_JOBS="$(nproc)" ${PLATFORM:+--platform "$PLATFORM"} -e VERSION="$VERSION" -v "$PWD:/src" -v "$tarball:/tmp/pibble.tar.gz:ro" -v "$OUT/arch:/out" -v pibble-cargo-cache:/home/builder/.cargo "$image" sh -c '
    set -eu
    case "$(uname -m)" in
      x86_64) sed -i "1i Server = https://geo.mirror.pkgbuild.com/\$repo/os/\$arch" /etc/pacman.d/mirrorlist ;;
      # The ALARM main mirror redirects package files through an https->http
      # downgrade chain that pacman fails on (404); go straight to a
      # regional mirror that serves files directly.
      *) sed -i "1i Server = https://mi.us.mirror.archlinuxarm.org/\$arch/\$repo" /etc/pacman.d/mirrorlist ;;
    esac
    pacman-key --init >/dev/null 2>&1 || true
    pacman-key --populate archlinuxarm >/dev/null 2>&1 || true
    pacman -Syu --disable-sandbox --noconfirm --needed base-devel cargo gtk4 pango cairo \
      gdk-pixbuf2 graphene at-spi2-core glib2 pkgconf hicolor-icon-theme tmux >/dev/null 2>&1 \
      || pacman -Syu --disable-sandbox --noconfirm --needed base-devel cargo gtk4 pango cairo \
      gdk-pixbuf2 graphene at-spi2-core glib2 pkgconf hicolor-icon-theme tmux >/dev/null
    useradd -m builder
    chown -R builder:builder /home/builder/.cargo 2>/dev/null || true
    mkdir -p /tmp/pkgbuild && tar -xzf /tmp/pibble.tar.gz -C /tmp/pkgbuild
    cp /src/packaging/PKGBUILD /tmp/pkgbuild/pibble-$VERSION/PKGBUILD
    # Point source at the local tarball instead of the GitHub release URL.
    cp /tmp/pibble.tar.gz /tmp/pkgbuild/pibble-$VERSION/pibble-$VERSION.tar.gz
    sed -i "s|source=.*|source=(\"pibble-$VERSION.tar.gz\")|" /tmp/pkgbuild/pibble-$VERSION/PKGBUILD
    sed -i "s|sha256sums=.*|sha256sums=(\"SKIP\")|" /tmp/pkgbuild/pibble-$VERSION/PKGBUILD
    sed -i "s/^pkgver=.*/pkgver=$VERSION/" /tmp/pkgbuild/pibble-$VERSION/PKGBUILD
    chown -R builder /tmp/pkgbuild
    su builder -c "cd /tmp/pkgbuild/pibble-$VERSION && makepkg --clean --noconfirm"
    cp /tmp/pkgbuild/pibble-$VERSION/*.pkg.tar.* /out/
    ls -la /out/
  '
}

case "${1:-}" in
  debian) build_debian ;;
  fedora) build_fedora ;;
  arch) build_arch ;;
  all) build_debian; build_fedora; build_arch ;;
  *) echo "usage: $0 <debian|fedora|arch|all>" >&2; exit 2 ;;
esac
