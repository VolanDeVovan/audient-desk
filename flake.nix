{
  # Optional: plain `cargo build` works without Nix on any distro that has
  # libusb, Wayland/X11 and Vulkan or GL libraries installed. The flake gives
  # a dev shell with those libraries for NixOS (where nothing sits in /usr/lib
  # for winit and wgpu to dlopen) and `nix build`, a package with them on its
  # rpath. Rust comes from rust-toolchain.toml in both.
  description = "audient-desk — mixer and monitor control for Audient iD interfaces";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      crane,
      rust-overlay,
      ...
    }:
    flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ] (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
        inherit (pkgs) lib;

        # What iced dlopens at run time: the display connection, the keymap
        # and the GPU (Vulkan, with GL as wgpu's fallback). The linker never
        # sees them, so they must be on the rpath or LD_LIBRARY_PATH.
        runtimeLibs = with pkgs; [
          wayland
          libxkbcommon
          vulkan-loader
          libGL
          libx11
          libxcursor
          libxi
          libxrandr
          libxcb
        ];

        craneLib = (crane.mkLib pkgs).overrideToolchain (
          p: p.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml
        );

        src = lib.fileset.toSource {
          root = ./.;
          fileset = lib.fileset.unions [
            ./Cargo.toml
            ./Cargo.lock
            ./src
            # Built in: the udev rule (`udev install`) and the descriptors
            # the simulator answers with.
            ./assets
            ./tests/fixtures
          ];
        };

        commonArgs = {
          inherit src;
          cargoExtraArgs = "--locked";
          strictDeps = true;
          # bindgen generates the libpipewire bindings at build time.
          nativeBuildInputs = [
            pkgs.pkg-config
            pkgs.rustPlatform.bindgenHook
          ];
          # libasound: the daemon subscribes to the card's ALSA controls;
          # libpipewire: it watches the graph and mutes Mix recording.
          buildInputs = runtimeLibs ++ [
            pkgs.alsa-lib
            pkgs.pipewire
          ];
        };

        audient-desk = craneLib.buildPackage (
          commonArgs
          // {
            cargoArtifacts = craneLib.buildDepsOnly commonArgs;
            # The unit, the udev rule, the desktop file, the icons (the tray's
            # four states among them), the WirePlumber rule and the DMS bar
            # plugin (spec §10). The PipeWire node config is the daemon's.
            postInstall = ''
              a=${./assets}
              install -Dm644 $a/systemd/audient-desk.service $out/lib/systemd/user/audient-desk.service
              substituteInPlace $out/lib/systemd/user/audient-desk.service --replace-fail @bindir@ $out/bin
              install -Dm644 $a/udev/70-audient-desk.rules $out/lib/udev/rules.d/70-audient-desk.rules
              install -Dm644 $a/audient-desk.desktop $out/share/applications/audient-desk.desktop
              install -Dm644 $a/audient-desk.svg $out/share/icons/hicolor/scalable/apps/audient-desk.svg
              install -Dm644 $a/audient-desk-symbolic.svg $out/share/icons/hicolor/symbolic/apps/audient-desk-symbolic.svg
              for s in normal dim cut disconnected; do
                install -Dm644 $a/tray-$s.svg $out/share/icons/hicolor/scalable/status/audient-desk-tray-$s.svg
              done
              install -Dm644 $a/wireplumber/50-audient-desk.conf $out/share/wireplumber/wireplumber.conf.d/50-audient-desk.conf
              for f in $a/dms/audient-desk/*; do
                install -Dm644 $f $out/share/audient-desk/dms/audient-desk/$(basename $f)
              done
            '';
            postFixup = ''
              patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/bin/audient-desk
            '';
            meta = {
              description = "Mixer and monitor control for Audient iD interfaces";
              license = lib.licenses.mit;
              mainProgram = "audient-desk";
              platforms = lib.platforms.linux;
            };
          }
        );
      in
      {
        packages = {
          default = audient-desk;
          inherit audient-desk;
        };

        checks.package = audient-desk;

        devShells.default = pkgs.mkShell {
          packages =
            (with pkgs; [
              pkg-config
              just
              usbutils
              wireshark-cli # usbmon captures: tshark -i usbmon<bus>
              alsa-lib
              pipewire
              # libclang and the libc headers for the libpipewire bindings.
              rustPlatform.bindgenHook
            ])
            ++ runtimeLibs;
          LD_LIBRARY_PATH = lib.makeLibraryPath (
            runtimeLibs
            ++ [
              pkgs.alsa-lib
              pkgs.pipewire
            ]
          );
          # Rust from rustup by the pin in rust-toolchain.toml, as outside
          # the shell.
          shellHook = ''
            export PATH="$HOME/.cargo/bin:$PATH"
          '';
        };
      }
    )
    // {
      # The package, the udev rule, the user unit started with the graphical
      # session, and the WirePlumber rule (spec §10).
      nixosModules.default =
        {
          config,
          lib,
          pkgs,
          ...
        }:
        let
          cfg = config.programs.audient-desk;
        in
        {
          options.programs.audient-desk = {
            enable = lib.mkEnableOption "audient-desk, the driver and mixer for Audient iD interfaces";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
              description = "The audient-desk package.";
            };
          };
          config = lib.mkIf cfg.enable {
            environment.systemPackages = [ cfg.package ];
            services.udev.packages = [ cfg.package ];
            systemd.packages = [ cfg.package ];
            systemd.user.services.audient-desk.wantedBy = [ "graphical-session.target" ];
            # The rule alone, not the package: WirePlumber's unit carries the
            # path, so a new build would restart WirePlumber on every switch.
            services.pipewire.wireplumber.configPackages = [
              (pkgs.runCommand "audient-desk-wireplumber" { } ''
                install -Dm644 ${./assets/wireplumber/50-audient-desk.conf} \
                  $out/share/wireplumber/wireplumber.conf.d/50-audient-desk.conf
              '')
            ];
          };
        };

      # For a user without the NixOS module: the package, the unit and the
      # DMS bar plugin. The udev rule needs the system (`audient-desk udev
      # install` prints it).
      homeManagerModules.default =
        {
          config,
          lib,
          pkgs,
          ...
        }:
        let
          cfg = config.programs.audient-desk;
        in
        {
          options.programs.audient-desk = {
            enable = lib.mkEnableOption "audient-desk, the driver and mixer for Audient iD interfaces";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
              description = "The audient-desk package.";
            };
            dms = lib.mkEnableOption "the DankMaterialShell bar plugin";
          };
          config = lib.mkIf cfg.enable {
            home.packages = [ cfg.package ];
            systemd.user.services.audient-desk = {
              Unit = {
                Description = "audient-desk driver for Audient iD interfaces";
                PartOf = [ "graphical-session.target" ];
                After = [ "graphical-session.target" "pipewire.service" "wireplumber.service" ];
              };
              Service = {
                ExecStart = "${cfg.package}/bin/audient-desk daemon";
                Restart = "on-failure";
                RestartSec = 2;
                # The mixer window opened from the tray is a child of the
                # driver: a restart of the driver must not close it.
                KillMode = "process";
                # A stop waits for a firmware update in progress.
                TimeoutStopSec = "5min";
              };
              Install.WantedBy = [ "graphical-session.target" ];
            };
            xdg.configFile."wireplumber/wireplumber.conf.d/50-audient-desk.conf".source =
              "${cfg.package}/share/wireplumber/wireplumber.conf.d/50-audient-desk.conf";
            xdg.configFile."DankMaterialShell/plugins/audient-desk" = lib.mkIf cfg.dms {
              source = "${cfg.package}/share/audient-desk/dms/audient-desk";
            };
          };
        };
    };
}
