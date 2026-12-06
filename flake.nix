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
          ];
        };

        commonArgs = {
          inherit src;
          cargoExtraArgs = "--locked";
          strictDeps = true;
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = runtimeLibs;
        };

        audient-desk = craneLib.buildPackage (
          commonArgs
          // {
            cargoArtifacts = craneLib.buildDepsOnly commonArgs;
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

        devShells.default = pkgs.mkShell {
          packages =
            (with pkgs; [
              pkg-config
              just
              usbutils
              wireshark-cli # usbmon captures: tshark -i usbmon<bus>
            ])
            ++ runtimeLibs;
          LD_LIBRARY_PATH = lib.makeLibraryPath runtimeLibs;
          # Rust from rustup by the pin in rust-toolchain.toml, as outside
          # the shell.
          shellHook = ''
            export PATH="$HOME/.cargo/bin:$PATH"
          '';
        };
      }
    );
}
