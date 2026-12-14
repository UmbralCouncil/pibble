{
  description = "Pibble: an accessibility-first Linux terminal emulator";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in {
      packages = forAllSystems (pkgs: {
        # Phase 1 application (default).
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "pibble";
          version = "0.1.4";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = with pkgs; [ pkg-config makeWrapper ];
          buildInputs = with pkgs; [ wayland libxkbcommon ];
          postInstall = ''
            install -Dm644 assets/org.pibble.Pibble.desktop "$out/share/applications/org.pibble.Pibble.desktop"
            install -Dm644 assets/org.pibble.Pibble.png "$out/share/icons/hicolor/512x512/apps/org.pibble.Pibble.png"
            install -Dm644 assets/org.pibble.Pibble.png "$out/share/pixmaps/org.pibble.Pibble.png"
          '';
          postFixup = ''
            wrapProgram "$out/bin/pibble" \
              --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.tmux pkgs.fontconfig pkgs.dialog ]} \
              --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath (with pkgs; [ vulkan-loader libglvnd wayland libxkbcommon libx11 libxcursor libxi libxrandr ])}
          '';
          meta = {
            mainProgram = "pibble";
            description = "Accessibility-first terminal emulator";
            homepage = "https://github.com/UmbralCouncil/pibble";
            license = with pkgs.lib.licenses; [ mit asl20 ];
            platforms = [ "x86_64-linux" "aarch64-linux" ];
          };
        };

        # Phase 0 terminal-state spike, retained unchanged for reference.
        terminal-spike = pkgs.rustPlatform.buildRustPackage {
          pname = "pibble-terminal-spike";
          version = "0.0.0";
          src = ./spikes/terminal;
          cargoLock.lockFile = ./spikes/terminal/Cargo.lock;
        };
      });

      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.system}.default}/bin/pibble";
        };
        pibble = self.apps.${pkgs.system}.default;
      });

      checks = forAllSystems (pkgs: {
        # Building the package as a check proves the locked crate set builds
        # reproducibly; unit/integration tests run in its check phase.
        pibble = self.packages.${pkgs.system}.default;
      });

      devShells = forAllSystems (pkgs: {
        vulkan = pkgs.mkShell {
          packages = with pkgs; [ cargo rustc fontconfig tmux dialog ];
          shellHook = ''
            export PIBBLE_SHELL="${pkgs.bashInteractive}/bin/bash"
            export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath (with pkgs; [
              vulkan-loader wayland libxkbcommon libx11 libxcursor libxi libxrandr
            ])}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
          '';
        };
        default = pkgs.mkShell {
          shellHook = ''
            export GI_TYPELIB_PATH="${pkgs.at-spi2-core}/lib/girepository-1.0:${pkgs.gobject-introspection}/lib/girepository-1.0''${GI_TYPELIB_PATH:+:$GI_TYPELIB_PATH}"
          '';
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            tmux
            pkg-config
            at-spi2-core
            orca
            xdotool
            openbox
            xorg-server
            xprop
            dbus
            imagemagick
            (python3.withPackages (ps: [ ps.pyatspi ps.pygobject3 ]))
          ];
        };
      });
    };
}
