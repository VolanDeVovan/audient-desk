# audient-desk

A driver and mixer for the Audient iD14 MKII USB audio interface on Linux:
the routing, monitor control and metering of the vendor's app, which has no
Linux version. One binary holds a background driver, a mixer window, a tray
icon, a bar widget for DankMaterialShell and a command line.

It supports the iD14 MKII on firmware 1.1.2 and no other model. The sound
itself stays with the kernel's `snd-usb-audio` and PipeWire; audient-desk
controls the card's mixer beside them.

The project is unofficial and not affiliated with Audient. "Audient" and
"iD14" are trademarks of their owner.

## Warning

The control protocol is not published: it was worked out from the card and
from the vendor's software. audient-desk sends only requests it has verified
and refuses the rest, but it comes with no warranty. A request the firmware
does not expect can stop the card's control until its USB cable is replugged.
The firmware updater writes the card's flash: use it only if you accept that
risk.

## Requirements

- Linux with PipeWire and WirePlumber, and a user systemd session.
- For the window: Wayland or X11, libxkbcommon, a Vulkan or GL driver.
- To build: Rust (from [rustup](https://rustup.rs); `rust-toolchain.toml`
  pins the version), [just](https://github.com/casey/just), pkg-config,
  libclang, and the ALSA and PipeWire headers:

| Distro | Packages |
|---|---|
| Debian, Ubuntu | `build-essential pkg-config libclang-dev libasound2-dev libpipewire-0.3-dev libxkbcommon0` |
| Fedora | `gcc pkgconf clang-devel alsa-lib-devel pipewire-devel libxkbcommon` |
| Arch | `base-devel clang alsa-lib pipewire libxkbcommon` |

## Install

```sh
just install
sudo ~/.local/bin/audient-desk udev install
systemctl --user restart wireplumber
systemctl --user enable --now audient-desk
```

- `just install` builds and installs for the current user: the binary, the
  desktop file and the icons into `~/.local`; the systemd unit, a
  WirePlumber rule and the bar plugin into `~/.config`. `~/.local/bin` must
  be on your `PATH` for the bar widget and the commands below.
- `udev install` writes `/etc/udev/rules.d/70-audient-desk.rules`, which
  lets the logged-in user open the card. No replug is needed.
- The WirePlumber rule gives the card the Pro Audio profile, which the
  named channels need; the restart applies it and cuts the sound for a
  moment.

### Nix

The flake has a package (`nix build`), a NixOS module and a home-manager
module:

```nix
imports = [ audient-desk.nixosModules.default ];
programs.audient-desk.enable = true;
```

The NixOS module installs the package, the udev rule, the unit and the
WirePlumber rule. `homeManagerModules.default` installs the package, the
unit and the WirePlumber rule for one user, and the bar plugin with
`programs.audient-desk.dms = true`; the udev rule still needs the NixOS
module or `udev install`.

## Use

The driver starts at login and puts an icon in the tray. A click on it opens
the mixer; so does `audient-desk mixer` or the desktop entry. The first run
asks what is connected and writes nothing to the card until you confirm.

```sh
audient-desk                              # what plays where, and why not
audient-desk get output.speakers          # settings as `path value`
audient-desk set output.speakers.volume -3     # a step; -30dB sets a level
audient-desk set output.speakers.dim toggle
audient-desk set output.phones.source a
audient-desk preset load Everyday
audient-desk watch                        # every change, one line each
```

`audient-desk get` lists every setting with its value; `set` takes the same
text. `audient-desk --help` lists the commands; all of them and every path
are in [`docs/spec.md`](docs/spec.md) §8.10.

Speaker and headphone volume belong to the knob on the unit: audient-desk
never restores them. Settings and presets are in `~/.config/audient-desk/`.

## Firmware update

On firmware other than 1.1.2 the card is read-only: the meters work and
nothing is written. The Device page, the tray and `audient-desk firmware
check` show what the vendor's index offers; `audient-desk firmware update
--yes` or the Update button installs it. The file is downloaded and checked
before the card is touched, and the card restarts on the new firmware in
about a minute. Do not unplug it meanwhile. `firmware revert --yes` returns
to the factory firmware.

## Uninstall

```sh
just uninstall
```

It leaves your settings (`~/.config/audient-desk`) and the udev rule, and
prints how to remove them.

## Troubleshooting

| What you see | What to do |
|---|---|
| "No access to the interface" | `sudo ~/.local/bin/audient-desk udev install` |
| "Interface is used by ..." | another program controls the card (the vendor's app in Wine or a VM); quit it |
| "Interface stopped responding" | replug the card's USB cable; the driver sends it nothing until then |
| "Update the firmware to use the mixer" | see Firmware update |
| "Driver is not running" | `systemctl --user start audient-desk` |
| No named channels (Computer 1–2, Mic 1) in the system | restart WirePlumber, then PipeWire: `systemctl --user restart wireplumber pipewire` |
| No tray icon | the tray needs a StatusNotifierItem host in your panel |

The driver's log: `journalctl --user -u audient-desk`, or the Device page.
`RUST_LOG=debug` in the unit's environment makes it detailed.

## Development

```sh
AUDIENT_DESK_SIM=1 cargo run -- daemon   # the driver on a simulated card
AUDIENT_DESK_SIM=1 cargo run -- mixer    # the window against it
just check                               # fmt, clippy, tests: before a commit
```

Everything is developed against the simulated card; nothing in the tests
touches a real one. On NixOS work inside `nix develop`.

- [`docs/spec.md`](docs/spec.md) — what the product does, and how the code
  is laid out
- [`docs/protocol-id14mk2.md`](docs/protocol-id14mk2.md) — the iD14 MKII's
  control protocol
- [`docs/profiles.md`](docs/profiles.md) — the file that describes a model
- [`AGENTS.md`](AGENTS.md) — the rules for work on a real card

## License

MIT, see [`LICENSE`](LICENSE). The bundled fonts, Inter and JetBrains Mono,
are under the SIL Open Font License 1.1: `assets/fonts/Inter-OFL.txt` and
`assets/fonts/JetBrainsMono-OFL.txt`.
