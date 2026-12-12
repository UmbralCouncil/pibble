%global cargo_version 0.1.1

Name:           pibble
Version:        0.1.1
Release:        1%{?dist}
Summary:        Accessibility-first terminal emulator

License:        MIT OR Apache-2.0
URL:            https://github.com/UmbralCouncil/pibble
Source0:        https://github.com/UmbralCouncil/pibble/archive/refs/tags/v%{version}/%{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  pkgconf
BuildRequires:  gtk4-devel
BuildRequires:  pango-devel
BuildRequires:  cairo-devel
BuildRequires:  gdk-pixbuf2-devel
BuildRequires:  graphene-devel
BuildRequires:  at-spi2-core-devel
BuildRequires:  make
Requires:       gtk4
Requires:       hicolor-icon-theme
Requires:       tmux

%description
Pibble is a GPU-accelerated, accessibility-first terminal emulator
built with Rust and GTK 4, with a Pibble-owned terminal engine,
AT-SPI accessible text, tabs/splits, and Lua actions.

%prep
%autosetup

%build
cargo build --release --locked

%install
make install DESTDIR=%{buildroot} PREFIX=%{_prefix}
install -Dm644 LICENSE-MIT %{buildroot}%{_licensedir}/%{name}/LICENSE-MIT
install -Dm644 LICENSE-APACHE %{buildroot}%{_licensedir}/%{name}/LICENSE-APACHE
install -Dm644 NOTICE %{buildroot}%{_licensedir}/%{name}/NOTICE
# Makefile also installs licences to the doc dir; the licensedir copies
# above are the canonical ones for RPM purposes.
rm -f %{buildroot}%{_docdir}/%{name}/LICENSE-MIT %{buildroot}%{_docdir}/%{name}/LICENSE-APACHE %{buildroot}%{_docdir}/%{name}/NOTICE

%files
%license LICENSE-MIT LICENSE-APACHE NOTICE
%doc README.md
%{_bindir}/%{name}
%{_datadir}/applications/org.pibble.Pibble.desktop
%{_datadir}/icons/hicolor/512x512/apps/org.pibble.Pibble.png
%{_datadir}/pixmaps/org.pibble.Pibble.png

%changelog
* Sat Dec 12 2026 Pibble Contributors <taptsecd@proton.me> - 1.0.0-1
- Add command launch, persistent tmux sessions, and accessible pane focus.

* Sat Dec 12 2026 Pibble Contributors <taptsecd@proton.me> - 0.1.0-1
- Initial release: Phases 1-5 (terminal foundation, own engine, modern
  protocols, tabs/splits/Lua, SSH transport).
