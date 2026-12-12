#!/bin/sh
# Build all 8 Pibble release artifacts:
#   NixOS x86_64, NixOS aarch64,
#   Debian amd64, Debian arm64,
#   Fedora/RHEL amd64, Fedora/RHEL aarch64,
#   Arch amd64, Arch ARM aarch64
# Usage: packaging/build-all.sh [target ...]   (default: all)
# Native builds are fast;foreign-arch builds run under qemu-user
# emulation (binfmt_misc on the host) and take substantially longer.
set -u
cd "$(dirname "$0")/.."
OUT="$PWD/dist"
mkdir -p "$OUT"

build_nix() {
  case "$1" in
    x86_64)  nix build .#default --out-link "$OUT/nix-x86_64" ;;
    aarch64) nix build --system aarch64-linux .#packages.aarch64-linux.default --out-link "$OUT/nix-aarch64" ;;
  esac
}

build_debian() {
  case "$1" in
    amd64) PLATFORM=linux/amd64 ./packaging/build-distro.sh debian ;;
    arm64) PLATFORM=linux/arm64 ./packaging/build-distro.sh debian ;;
  esac
}

build_fedora() {
  case "$1" in
    amd64) PLATFORM=linux/amd64 ./packaging/build-distro.sh fedora ;;
    arm64) PLATFORM=linux/arm64 ./packaging/build-distro.sh fedora ;;
  esac
}

build_arch() {
  case "$1" in
    amd64) PLATFORM=linux/amd64 ./packaging/build-distro.sh arch ;;
    arm64) PLATFORM=linux/arm64 ./packaging/build-distro.sh arch ;;
  esac
}

# Remove this target's previous artifacts first. Without this, a failed
# rebuild leaves last run's packages in place (same versioned filenames),
# and downstream consumers globbing dist/ cannot tell fresh from stale.
clean_target_artifacts() {
  case "$1" in
    nix-x86_64)   rm -f "$OUT/nix-x86_64" ;;
    nix-aarch64)  rm -f "$OUT/nix-aarch64" ;;
    debian-amd64) rm -f "$OUT"/debian/pibble_*_amd64.deb ;;
    debian-arm64) rm -f "$OUT"/debian/pibble_*_arm64.deb ;;
    fedora-amd64) rm -f "$OUT"/fedora/*.x86_64.rpm ;;
    fedora-arm64) rm -f "$OUT"/fedora/*.aarch64.rpm ;;
    arch-amd64)   rm -f "$OUT"/arch/*-x86_64.pkg.tar.zst ;;
    arch-arm64)   rm -f "$OUT"/arch/*-aarch64.pkg.tar.zst ;;
    *)            : ;;
  esac
}

run_target() {
  clean_target_artifacts "$1"
  echo "=== building $1 ==="
  case "$1" in
    nix-x86_64)    build_nix x86_64 ;;
    nix-aarch64)   build_nix aarch64 ;;
    debian-amd64)  build_debian amd64 ;;
    debian-arm64)  build_debian arm64 ;;
    fedora-amd64)  build_fedora amd64 ;;
    fedora-arm64)  build_fedora arm64 ;;
    arch-amd64)    build_arch amd64 ;;
    arch-arm64)    build_arch arm64 ;;
    *) echo "unknown target: $1" >&2; exit 2 ;;
  esac
  # Preserve the build's real exit status: without this the trailing echo
  # masks failures (including Ctrl-C interruptions) as success, and
  # callers go on to package whatever stale artifact was already in dist/.
  _status=$?
  if [ "$_status" -ne 0 ]; then
    echo "=== FAILED $1 (exit $_status) ===" >&2
    return "$_status"
  fi
  echo "=== done $1 ==="
}

if [ $# -eq 0 ]; then
  set -- nix-x86_64 debian-amd64 fedora-amd64 arch-amd64 \
         nix-aarch64 debian-arm64 fedora-arm64 arch-arm64
fi
failed=0
for t in "$@"; do
  if ! run_target "$t"; then
    echo "FAILED target: $t (continuing with remaining targets)" >&2
    failed=1
  fi
done
if [ "$failed" -eq 0 ]; then
  echo "All requested artifacts are in $OUT"
else
  echo "Some requested artifacts failed to build (see FAILED lines above)" >&2
fi
echo "Current dist/ contents (may include artifacts from previous runs):"
find "$OUT" -maxdepth 2 -name "*.deb" -o -maxdepth 2 -name "*.rpm" -o -maxdepth 2 -name "*.pkg.tar.*" 2>/dev/null | sort
exit $failed
