# audient-desk

A Linux driver for the Audient iD14 MKII USB audio interface: the mixer,
routing, monitor control and metering that the vendor ships only for Windows
and macOS. One binary holds a background driver, a mixer window, a tray icon,
a bar widget for DankMaterialShell and a command line.

![The mixer: input strips for Mix A, the outputs and the monitor section](docs/screenshots/mixer.png)

<table>
  <tr>
    <td><img src="docs/screenshots/matrix.png" alt="The matrix: every input against every mix"></td>
    <td><img src="docs/screenshots/inputs.png" alt="Inputs: names in PipeWire, stereo pairs, polarity and boost"></td>
  </tr>
  <tr>
    <td align="center">Matrix: every input in every mix</td>
    <td align="center">Inputs: names apps see, pairs, boost</td>
  </tr>
</table>

The screenshots are rendered from the simulated card
(`cargo run --example shot`).

The project is unofficial and not affiliated with Audient. "Audient" and
"iD14" are trademarks of their owner.

> **Vibe-coded.** This project was written by an AI coding agent under the
> author's direction and tested on one real card. Read the code before you
> trust it with your hardware.

## Status and limits

- **One card only: the iD14 MKII on firmware 1.1.2.** No other iD model is
  supported. On any other firmware the card is read-only: the meters work
  and nothing is written until you update (see Firmware update).
- **No warranty.** The card's control protocol is not published. audient-desk
  sends only requests it has verified and refuses the rest, but a request
  the firmware does not expect can stop the card's control until its USB
  cable is replugged. The firmware updater writes the card's flash: use it
  only if you accept that risk.

## How it works: a userspace driver

audient-desk is not a kernel module. The sound itself stays with the
kernel's `snd-usb-audio` and PipeWire, which already play and record on the
card; audient-desk controls the card's mixer beside them, from userspace:

- the driver is a user systemd service that talks to the card's control
  interface over USB, which no kernel driver holds;
- it holds the mixer state and writes it back after a replug, sleep or power
  loss, since the card forgets it;
- it does not depend on the kernel version and needs no DKMS or rebuild
  after a kernel update.

Living in userspace has a few side effects:

- **A udev rule** (`audient-desk udev install`) lets the logged-in user open
  the card; that is the only step that needs root.
- **WirePlumber and PipeWire.** A WirePlumber rule gives the card the Pro
  Audio profile, and the driver writes PipeWire nodes with readable names
  (Computer 1–2, Mic 1, Mix recording). PipeWire reads them only when it
  starts, so a rename takes effect after a PipeWire restart. The driver never
  restarts PipeWire on its own, because that briefly cuts all sound and
  moves playing apps to the default output: the window offers a Restart
  PipeWire button, or run `systemctl --user restart wireplumber pipewire`.
- **One controller at a time.** Only one program can drive the card: quit
  the vendor's app (in Wine or a VM) while the driver runs.
- **The kernel's own mixer controls** (bus masters, boost, polarity, clock)
  write the same registers. When `alsamixer` or WirePlumber changes them, the
  window shows "Changed outside audient-desk" with Restore and Accept.

## Requirements

- Linux with PipeWire and WirePlumber, and a user systemd session.
- For the window: Wayland or X11, libxkbcommon, a Vulkan or GL driver.
- To build: Rust (from [rustup](https://rustup.rs); `rust-toolchain.toml`
  pins the version), curl, pkg-config, libclang, and the ALSA and PipeWire
  headers:

| Distro | Packages |
|---|---|
| Debian, Ubuntu | `build-essential curl pkg-config libclang-dev libasound2-dev libpipewire-0.3-dev libxkbcommon0` |
| Fedora | `gcc curl pkgconf clang-devel alsa-lib-devel pipewire-devel libxkbcommon` |
| Arch | `base-devel curl clang alsa-lib pipewire libxkbcommon` |

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/VolanDeVovan/audient-desk/main/install.sh | bash
```

Or `./install.sh` from a checkout. The script, as your own user:

- builds the source with cargo, in `~/.cache/audient-desk` when it
  downloads it; it stops and names the packages if a build dependency is
  missing;
- installs the binary, the desktop file and the icons into `~/.local`; the
  systemd unit, a WirePlumber rule and the bar plugin into `~/.config`.
  `~/.local/bin` must be on your `PATH` for the bar widget and the commands
  below;
- asks for sudo once to write the udev rule,
  `/etc/udev/rules.d/70-audient-desk.rules`. No replug is needed;
- restarts WirePlumber, which applies the Pro Audio profile and cuts the
  sound for a moment, then enables and starts the driver.

To update, run it again.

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
module or `udev install`. Nix is optional: plain cargo builds on any distro.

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

The Device page, the tray and `audient-desk firmware check` show what the
vendor's index offers; `audient-desk firmware update --yes` or the Update
button installs it. The file is downloaded and checked before the card is
touched, and the card restarts on the new firmware in about a minute. Do not
unplug it meanwhile. `firmware revert --yes` returns to the factory
firmware.

## Uninstall

```sh
curl -fsSL https://raw.githubusercontent.com/VolanDeVovan/audient-desk/main/install.sh | bash -s -- --uninstall
```

It removes what the install put in place, the udev rule included, and
leaves your settings in `~/.config/audient-desk`.

## Troubleshooting

| What you see | What to do |
|---|---|
| "No access to the interface" | `sudo ~/.local/bin/audient-desk udev install` |
| "Interface is used by ..." | another program controls the card (the vendor's app in Wine or a VM); quit it |
| "Interface stopped responding" | replug the card's USB cable; the driver sends it nothing until then |
| "Update the firmware to use the mixer" | see Firmware update |
| "Driver is not running" | `systemctl --user start audient-desk` |
| No named channels (Computer 1–2, Mic 1) in the system | restart WirePlumber, then PipeWire: `systemctl --user restart wireplumber pipewire` |
| A renamed channel keeps its old name | the same PipeWire restart, or Device → Names in the system → Restart PipeWire |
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
touches a real one.

- [`docs/spec.md`](docs/spec.md) — what the product does, and how the code
  is laid out
- [`docs/protocol-id14mk2.md`](docs/protocol-id14mk2.md) — the iD14 MKII's
  control protocol
- [`docs/profiles.md`](docs/profiles.md) — the file that describes a model
- [`AGENTS.md`](AGENTS.md) — rules for coding agents and for work on a real
  card

## License

MIT, see [`LICENSE`](LICENSE). The bundled fonts, Inter and JetBrains Mono,
are under the SIL Open Font License 1.1: `assets/fonts/Inter-OFL.txt` and
`assets/fonts/JetBrainsMono-OFL.txt`.
