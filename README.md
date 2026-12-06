# audient-desk

A Linux driver daemon and mixer for Audient iD USB audio interfaces. The
first supported model is the iD14 MKII. Unofficial.

One binary: a daemon that owns the card, a mixer window (iced), a tray icon,
a DankMaterialShell bar widget and a CLI.

## Build

Rust comes from [rustup](https://rustup.rs); `rust-toolchain.toml` pins the
version, and cargo fetches it on first build.

The build needs pkg-config, libclang (bindgen generates the libpipewire
bindings) and the ALSA and PipeWire headers. The window needs Wayland or X11,
libxkbcommon and a Vulkan or GL driver at run time.

| Distro | Packages |
|---|---|
| Debian, Ubuntu | `build-essential pkg-config libclang-dev libasound2-dev libpipewire-0.3-dev libxkbcommon0` |
| Fedora | `gcc pkgconf clang-devel alsa-lib-devel pipewire-devel libxkbcommon` |
| Arch | `base-devel clang alsa-lib pipewire libxkbcommon` |

```sh
cargo build --release
cargo run -- daemon                      # the driver
cargo run -- mixer                       # the window
cargo run -- status                      # the CLI; also watch, set, volume, firmware
AUDIENT_DESK_SIM=1 cargo run -- daemon   # against a simulated card
just check                               # fmt, clippy, tests: run before a commit
```

## Install

```sh
just install                             # into ~/.local and ~/.config, for this user
sudo audient-desk udev install           # lets your user open the card
systemctl --user enable --now audient-desk
```

`just uninstall` removes it.

### Nix

The flake is one more way to build and deploy:

- `nix develop` — a dev shell with the libraries (on NixOS nothing sits in
  `/usr/lib` for the window to load);
- `nix build` — the package with the libraries on its rpath;
- NixOS: `nixosModules.default` with `programs.audient-desk.enable`;
  home-manager: `homeManagerModules.default`.

## Docs

- [`docs/spec.md`](docs/spec.md) — what the product does
- [`docs/protocol-id14mk2.md`](docs/protocol-id14mk2.md) — the iD14 MKII
  control protocol
- [`docs/profiles.md`](docs/profiles.md) — device profiles
- [Window mockup](https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs) — a
  claude.ai artifact; the reasons behind it are in `docs/spec.md` §8.11
