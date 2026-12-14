# Packaging / shipping Pibble

One source tree, native builds per distro. The canonical install
layout (binary, desktop file, hicolor icon, licences) is defined once
in the `Makefile` (`make install DESTDIR=... PREFIX=/usr`); every
distro recipe is a thin wrapper around it.

## Distribution matrix

| Target | Artifact | Recipe | Status |
|---|---|---|---|
| NixOS / Nix | flake `.#default` (+ `nix run`) | `flake.nix` | **Built & tested here** |
| Any distro (manual) | `make install` | `Makefile` | **Tested** (DESTDIR staging verified) |
| Debian / Ubuntu | `.deb` | `packaging/debian/` + container build | **Built & inspected** (`dist/debian/*.deb`, dpkg-deb contents verified) |
| Fedora / RHEL | `.rpm` | `packaging/rpm/pibble.spec` | **Built** in Fedora 42 container (`pibble-0.1.0-1.fc42.x86_64.rpm`) |
| Arch | `.pkg.tar.zst` | `packaging/PKGBUILD` | **Built** via makepkg in container. Note: PKGBUILD unsets makepkg's CFLAGS/LDFLAGS — with them set, the vendored Lua lib fails to link (undefined `lua_*`); unset, it links cleanly (verified) |

## Why containers (and the glibc trap)

A binary built against this host's Nix glibc (2.44) will not run on
Debian 12 (glibc 2.36) or current Fedora — distro packages must be
built *inside* the target distro. `packaging/build-distro.sh` does
exactly that with stock distro containers (Docker/Podman), which is
also what CI uses. NixOS microVMs would work too (KVM is available
here) but weigh gigabytes per image; containers give the same
build fidelity for packaging purposes.

Distro builds run with `--network host`: sandboxed bridge DNS was
unavailable in this environment, which broke `apt-get update`.

The Debian build caught a real bug the host toolchain hid:
`u16::is_multiple_of` is unstable on Debian trixie's rustc 1.85.
Fixed; `rust-version = "1.85"` is now declared in `Cargo.toml`.

## Building each package

Windows and macOS builds are deferred. They are not accepted by
`packaging/build-all.sh` or included in the release flow. Re-enable those
targets only after the PTY, frontend, rendering, accessibility, and native
packaging paths have been implemented and validated on each platform.

```sh
# NixOS / Nix (also: nix run .#default)
nix build .#default

# Debian (.deb) — container, artifacts in dist/debian/
./packaging/build-distro.sh debian

# Fedora/RHEL (.rpm) — artifacts in dist/fedora/
./packaging/build-distro.sh fedora

# Arch (.pkg.tar.zst) — artifacts in dist/arch/
./packaging/build-distro.sh arch

# Manual install to a prefix (any distro)
make install DESTDIR=/tmp/stage PREFIX=/usr
```

Requires Docker (or Podman) for the containerised builds.
Upstream tarball for the spec/PKGBUILD source URLs is produced
locally by the script from the working tree
(`dist/pibble-<version>.tar.gz`); for a real release, tag `v<version>`
(`git archive`) and point the recipes' source URLs at the GitHub
archive for that tag.

## Honest limitations

- The `.deb` is an *upstream-style* binary package (hand-written
  control + `dpkg-deb`), not a Debian-archive source package:
  `debian/` targets `dh` for the eventual archive submission, but
  Rust dependencies are vendored by Cargo (`--locked`), not
  Debian-packaged `librust-*` crates as the Debian Rust team requires.
- The RPM spec is a plain `rpmbuild` spec (no `%cargo` helper macros
  beyond a direct cargo invocation); Fedora review would want the
  `rust-packaging` macros and bundled-dependency licensing audit
  (`cargo vendor` license list) before inclusion.
- The PKGBUILD is a standard upstream makepkg recipe (tested via
  container build); AUR submission would need the same care.
- Only x86_64 has been built so far; recipes declare `aarch64`
  where the distro supports it, untested.

### ARM64 status

Built: Nix aarch64, Debian arm64. In progress: Fedora aarch64.
**Arch ARM64 is blocked upstream**: Arch Linux ARM (ALARM) mirrors
currently present expired/mismatched TLS certificates and the
rootfs tarball is stale (pacman keyring/packages from that era will
not validate against today's mirrors). The build script attempts
the import (download-then-verify) but expect it to fail until ALARM
publishes a fresh rootfs; there is no official Arch ARM container
image on Docker Hub. The other seven targets are unaffected.

## Release flow (`ship.zsh --all-distros-pibble`)

The Umbra-wide release script `~/Projects/UmbraProject/ship.zsh`
drives Pibble end-to-end (alongside UmbraStudio/Note/GWD):

```sh
ship.zsh --all-distros-pibble
# build: Nix x86_64+aarch64 and Linux distro packages (Debian, Fedora, Arch)
# commit+pin: prompt for Pibble message + release number, commit, push,
#             tag v<number>, gh release create with Linux artifacts attached
#             (.deb/.rpm/.pkg.tar.zst + Nix binaries as tar.zst per arch)
# pin_in_umbra: Pibble is pinned in the UmbraOS flake by commit hash
#             (source build), independent of the release assets
```

Arch ARM64 may fail (stale ALARM mirrors, see above). If a requested
build fails, the release flow stops before publishing the Pibble release;
it does not publish a partial distro set.
