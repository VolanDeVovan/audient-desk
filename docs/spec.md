# audient-desk — spec

What the product does. Related documents:

- [`protocol-id14mk2.md`](protocol-id14mk2.md) — the iD14 MKII on the wire:
  every request, the safe list, the verification status of each code;
- [`profiles.md`](profiles.md) — the profile file that describes a model.

Everything here is settled except statements marked **assumption**. A wrong
assumption is corrected here in the same commit as the code, with the reason
in the commit message.

## 1. What it is

audient-desk is a driver and mixer for Audient iD USB audio interfaces on
Linux. It supports one model, the **iD14 MKII**, on firmware 1.1.2. The
project is unofficial.

The main quality criterion: at first glance it is clear what plays in the
headphones, what plays in the speakers, what goes to the recording and why
something is silent. At the same time a pro gets full control over the
hardware.

## 2. Principles

1. **Only requests from the safe list and only verified codes go to the
   card.** A request outside the list can stop control of the card until
   power is removed (protocol §3). In the model's profile every code has a
   verification status, a test on the card or a proof from the firmware and
   app code, and a value range; the daemon writes only verified codes,
   inside their range.
2. **The safety of ears and speakers comes before convenience** (§6.2).
3. **The interface shows where a value comes from:** from the hardware, set
   by the app, or unknown.
4. **Silence is always explained.** A silent output has one short reason
   next to it.
5. **Human words first, hardware names small beside them.**
6. **The daemon holds the sound**; the window is only a control surface.

## 3. Glossary

The same words in the UI, the CLI, the documentation and the code. The keys
come from the model's profile.

| Concept | In the UI | In code and CLI | Hardware name |
|---|---|---|---|
| Audio interface | interface | `device` | iD14 MKII |
| Mixer stereo buses | Main mix, Mix A, Mix B (renamable) | `main`, `a`, `b` | Main, Cue A, Cue B |
| Physical outputs | Speakers, Second speakers, Headphones | `speakers`, `alt`, `phones` | Line 1/2, Line 3/4, Phones |
| Inputs | Mic 1, Mic 2, Digital 1–8, Computer 1–6 (renamable) | `mic1`, `digi1`, `computer1` … | Mic/Line 1, 2, ADAT 1–8, DAW 1–6 |
| Input pairs | Mics, Digital 1–2 …, Computer 1–2 … | `mics`, `digi12`, `computer12` … | |
| Recording to the computer | To the computer | `record` | USB in 1–12, loop-back |
| Monitor section | Speakers, Headphones, Talkback | `monitor` | monitor section |
| DIM / CUT / ALT | Quieter / Mute speakers / Second speakers | `dim`, `cut`, `alt` | DIM, CUT, ALT |
| What Main mix is checked as | Main mix check: Stereo / Mono / Mono left / Mono right / Difference | `listen` | mono, mono mode, Mono + Polarity |
| Mix solo | Solo on the Mix A / Mix B master | `solo` | cue solo |
| Clock | Preferred clock: Internal / Optical 1 | `clock` | clock selector |
| Saved setup | preset | `preset` | |
| Background process | driver | `daemon` | |

## 4. Features

Everything the official Audient iD app offers for the iD14 MKII is here;
audient-desk adds the matrix view, any Computer pair on any output, undo,
built-in presets, the knob-bypass guard, the CLI and the tray.

| Feature | Where in the UI | Protocol |
|---|---|---|
| Input sends to three mixes: level, pan | Mixer, input strips | matrix `0x3c` |
| Channel mute; solo in Main mix, additive or exclusive | Mixer, input strips | daemon model → matrix |
| Stereo pair, Sum to mono | Inputs | daemon model → matrix |
| Mix A / Mix B master | Mixer, master strip | FU `0x0c` CS 2 CN 3..6 |
| Solo of Mix A or Mix B on the speakers and headphones | Mixer, master strip | XU `0x36` CS `0x15` |
| Which mix each output plays; a source per side | Outputs | XU `0x33` CS 6 |
| What apps record | Outputs, To the computer row; tray | XU `0x34` CS 6 |
| Speaker volume | Speakers, tray | XU `0x36` CS `0x12` |
| Headphone volume | Headphones, tray | FU `0x0a` CS 2 CN 5/6 |
| Quieter and its depth | Speakers, tray | XU `0x36` CS 5, CS 6 |
| Mute speakers, headphone mute | Speakers, Headphones, tray | XU `0x36` CS 4; FU `0x0a` CS 1 CN 5/6 |
| Second speakers and their trim | Speakers | XU `0x36` CS `0x0c`, CS `0x17` |
| Main mix check | Main mix check | XU `0x36` CS 0, CS 1, CS 3 |
| Talkback: a source and a latching button | Talkback | XU `0x36` CS 8, CS 7 |
| The unit's function key | Device | XU `0x36` CS `0x10` |
| Input polarity, +10 dB boost | Inputs | FU `0x0b` CS `0x0d`, CS `0x0b` |
| Optical input mode ADAT / S/PDIF | Device | IT 1 CS 0 |
| Preferred clock with automatic fallback, rate, lock | Device, tray | clock selector `0x28`; clock sources `0x29`, `0x2c` |
| Input and bus meters, peak, latched clip | Mixer | GET MEM on `0x3c` |
| The unit's knob and buttons show in the window | everywhere | event flags XU `0x3e` CS 6 |
| Presets, undo, history | header, tray, CLI | daemon model |
| Channel names in the system; which app plays where | Inputs, Device | PipeWire, §7 |
| Checking for and installing firmware updates | Device, tray, CLI | the vendor's index, DFU, §6.5 |

Left out, because it belongs to Windows or to Audient's service: the ASIO
buffer size and the driver's sample rate menu (on Linux the app that plays
sets the rate, and PipeWire the buffer), the external talkback device (any
app can play into a Computer pair, and a Computer channel can be the
talkback source), product registration, the app's network (OSC) node and
its screen-reader announcements (iced has no accessibility tree).

## 5. Architecture

### 5.1 Processes

One binary, three roles:

```
audient-desk daemon   the driver: USB, the model, files, PipeWire, the tray
audient-desk mixer    the mixer window (iced), a client of the daemon
audient-desk <cmd>    the CLI, a client of the daemon
```

- The daemon is a user systemd unit, `audient-desk.service`, part of
  `graphical-session.target`, restarted on failure. At login only the daemon
  starts; the window opens from the tray.
- Without the unit installed, the CLI and the window start the daemon
  themselves, in the background, with its log in
  `$XDG_RUNTIME_DIR/audient-desk.log`. With the unit installed they never
  start one beside it: a driver stopped on purpose stays stopped, and the
  window offers Start driver.
- One process talks to the card: the daemon and `lab` hold the same lock,
  `$XDG_RUNTIME_DIR/audient-desk.lock`.
- One window: a second `audient-desk mixer` raises the open one through
  `$XDG_RUNTIME_DIR/audient-desk-mixer.sock`. On Wayland a window cannot
  raise itself: it asks for attention instead.

### 5.2 Socket

`$XDG_RUNTIME_DIR/audient-desk.sock`.

- Frames are a length and a payload. The first frame each way is a JSON
  handshake with a protocol number and the program version; after it the
  payload is binary between our own processes, JSON for `--json`.
- A daemon whose protocol number differs refuses the client. A window newer
  than the daemon offers to restart it.
- Requests name no card: they act on the one the daemon works with (§5.4).
- A subscriber gets the status when it changes, changes made on the unit,
  and meters if it asked for them.
- Two edits from different clients: the last one applies, and the result
  goes to all. Edits from one client apply in the order it made them.
- A reply arrives within 10 s, otherwise the request fails. A client whose
  queue overflows is disconnected: a lost reply would leave it waiting, a
  missed status editing stale state. Dropped meters do not disconnect it.

### 5.3 Modules

```
src/
  main.rs       the command line → daemon, mixer, lab or a client command
  protocol.rs   one request on the wire
  profile/      the card as data: schema, safe list, write targets, routing codes
  desk/         the model: Desk, Op, history, presets, first run, the desk in
                words and as registers
  transport/    Link, the one gate to a card; USB
  device/       one card: the worker thread, readings, access, the descriptor check
  firmware/     the vendor's index, the file container, the DFU updater
  sim/          the simulated card
  ipc/          the socket: messages, status, framing, the client
  store.rs      state, presets and settings on disk
  daemon/       the server, the hub, the card's session, the clock rule,
                firmware jobs, PipeWire, the neighbors
  lab.rs        `lab`: checks on the real card
  cli/ ui/ tray.rs   the frontends
  runtime.rs systemd.rs toml_file.rs   paths and the lock, the user's units, a TOML file on disk
```

The dependency rule: a module uses only what stands above it here.

```
protocol
profile     → protocol
desk        → profile
transport   → profile
device      → transport, profile
firmware    → transport
sim         → transport, firmware, profile
ipc         → desk, and the status types of device and firmware it re-exports
store       → desk, profile
daemon      → all of the above
lab         → device, transport, profile
cli ui tray → ipc, desk, profile
```

A frontend never uses `daemon`, `device`, `transport`, `firmware` or `sim`;
the daemon never uses a frontend; `desk` knows nothing of the transport.
`protocol` and the plumbing, `runtime`, `systemd` and `toml_file`, may be
used by any module. `cli` also names the commands of `lab`, which it starts.

- **transport**: every request to a card goes through `Link`. It checks the
  safe list, the verification status and the value (profiles §1), sends
  with a 250 ms timeout through `nusb`, and stops for good at the first
  timeout (§6.4). The simulated card sits behind the same `Link`.
- **daemon**: one thread, the hub, owns the model and takes every message
  in turn; one worker thread per card talks USB; one thread follows
  PipeWire; a reader and a writer thread serve each client. No locks around
  the model, no async runtime.
- **desk**: `Desk` is the mixer as the user sees it and `Op` one change to
  it; `image` turns a desk into register writes in the order of §6.2.

### 5.4 Models and one card

- A model is a profile ([`profiles.md`](profiles.md)). The build holds one,
  the iD14 MKII's. Other models are not recognized.
- On connect the profile is checked against the card's USB descriptor
  (units, their kinds and channel counts) and against the firmware version
  (`tested_firmware`). On a mismatch the card is read-only.
- Read-only: the daemon reads the meters and writes nothing. The meters are
  read only if the safe list was made for this firmware, the mixer unit is
  in the descriptor and the control interface is where the profile says;
  otherwise nothing is sent.
- The UI takes its strips, mixes and Outputs rows from the profile. Mix
  colors go in order: Main neutral, A teal, B lilac.
- One card: the daemon works with the first supported card it finds. A
  second one is left alone, with a line in the log, and is taken when the
  first leaves.

### 5.5 Data

Files in `~/.config/audient-desk/` (`$XDG_CONFIG_HOME`):

| File | Holds |
|---|---|
| `devices/<model>-default.toml` | the card's state: sends, pans, pairs, mutes, masters, routing, recording, the monitor section, the talkback source, the function key, boost and polarity, the optical mode, the preferred clock, names; whether the first run is done; the preset last loaded |
| `presets/<model>/<name>.toml` | a preset |
| `settings.toml` | `check_firmware = false` turns off the firmware check on connect and once a day; the button always checks. Read at start and at Scan again |
| `window.toml` | `side_width`, the right column's width |

Every file has a schema number and is written through a temporary file and
a rename. A file that cannot be read is renamed to `.broken` and replaced by
defaults; for the card's state that means the first run, and the window's
status line and `audient-desk status` name the kept file.

Files in `$XDG_RUNTIME_DIR`:

| File | What |
|---|---|
| `audient-desk.sock` | the daemon's socket (§5.2) |
| `audient-desk-mixer.sock` | the open window's (§5.1) |
| `audient-desk.lock` | the lock of whoever talks to the card |
| `audient-desk.log` | the log of a daemon started by a client; the unit logs to the journal |
| `audient-desk/halted-<bus address>` | a card that stopped responding (§6.4) |

The daemon also writes the PipeWire node config (§7).

**Presets.** A preset holds at least what one of the official app holds:

- the mixer: sends, pans, pairs, Sum to mono, mute and solo, mix masters,
  output and record routing, names, boost and polarity;
- the monitor section: Mute speakers, Quieter and its depth, Second speakers
  and trim, the Main mix check mode except Difference, headphone mute, the
  talkback source, the function key;
- the device: the optical mode and the preferred clock.

Never in a preset: speaker and headphone volume (they belong to the knob),
talkback on, Difference and mix solo (they last until switched off), the
sample rate. Loading writes what the preset holds, in the order of §6.2; a
part the file does not hold stays as it was. The built-in presets, Everyday,
Own headphone mix and Call, hold the mixer part only; a changed built-in
preset is saved through "Save as". The "changed" mark is computed over the
mixer part: a press of Quieter or Mute speakers does not light it.

**Undo** is multi-level, per daemon run, shared by all clients. One gesture
is one entry: movements of one control with pauses shorter than 1.5 s merge.
Volume, talkback on and mix solo are never undone.

## 6. Working with the hardware

### 6.1 Transport

- The driver lives in userspace and the sound stays with `snd-usb-audio`:
  the daemon holds the state anyway, and the build does not depend on the
  kernel version.
- Requests go to the card's DFU interface (class `0xfe`, interface 4 on the
  iD14 MKII), which no kernel driver holds; the firmware addresses by unit
  number (protocol §1).

### 6.2 Writing and safety

**What is never written or always limited**

- Speaker and headphone volume belong to the knob: a restore does not write
  them.
- The firmware does not limit values. The daemon keeps volumes in
  [−128, 0] dB, sends in [−128, +6] dB, the trim in [−12, +6] dB, and every
  channel, code and switch inside the safe list (protocol §3). A level of
  −89.95 dB or less is off: shown as −∞.
- Main mix has no master: the card has none for its left side (protocol
  §9). Its two master channels are held at 0 dB.
- A code or register without the `verified` status is not written to a real
  card. An operation that needs one is rejected as a whole with "not
  verified on this interface yet": the model does not show what the card
  did not receive. A full write skips such registers, and the window shows
  their count.

**The write order**

A full write (connect, preset, undo) goes: Mute speakers on, with Quieter
and headphone mute that are on → masters and Main cells to −∞ → the rest of
the matrix → output routing → record routing → the monitor section and the
inputs → masters and Main cells → Quieter and headphone mute that are off →
Mute speakers as saved. A single change follows the same rule: what makes
things quieter goes first, what makes them louder last. Masters and Main go
down first because an output can play a mix past the knob, where Mute
speakers does not reach it: a new mix never sounds through the old routing.

If Mute speakers is pressed on the unit while a full write runs, it stays
on: quieter wins.

**Outputs that bypass the knob**

Speakers or second speakers that play Mix A, Mix B or a Computer pair
directly bypass the monitor section: the knob, Mute speakers, Quieter and
Second speakers do not act on them (protocol §8). Their Outputs row says
"knob bypassed" and never "muted".

- The switch needs confirmation. Before it, the master of the chosen mix is
  lowered to what the output plays now: the speaker volume, or the master
  of the mix it already played past the knob.
- A preset that puts a Computer pair on such an output needs confirmation
  too: nothing can lower the pair. So does a preset that turns Mute speakers
  off while it is on. The two questions: "<preset> makes <output> bypass the
  volume knob" (Cancel, Load preset) and "<preset> turns Mute speakers off"
  (Cancel, Load, keep muted, Load and un-mute).
- A preset or an undo never makes a bypassing output louder than it sounds:
  the master of its mix is lowered to the level before, and a master such an
  output already plays is not raised. An undo that would put a Computer pair
  on such an output leaves the output its source.

**The first run and a reconnect**

- Until the first run is completed the daemon writes nothing: the card keeps
  what it has. The daemon checks the desk a client sends for the first run
  like any change: levels inside their limits, outputs on what the model
  can play, no line output past the knob.
- The card keeps its settings in RAM: a replug without removing power keeps
  them, removing power returns the factory state, with both volumes at
  −128 dB (protocol §12).
- On connect after the first run the daemon first reads the unit's
  controls, then writes the saved state. What was switched while another
  program owned the card or the daemon was away is taken into the model:
  Mute speakers, Quieter, headphone mute, Second speakers, the Main mix
  check, and the speaker volume as read. For the Quieter depth and the trim
  it takes the lower of the saved and the read value, unless the card was
  just powered on.
- Difference, mix solo and talkback on are not saved: on connect they are
  read from the card, and a write after power loss sets them off.
- The talkback source and the function key cannot be read: the daemon
  writes them on every full write.

**One writer.** While a process named BiD or MixiD runs, another process
holds the card's USB node, or the card went to a virtual machine, the
daemon sends nothing and shows the reason. The check repeats every 5 s.
When the card is free the state is written again.

### 6.3 Reading

- **Meters**: 20 times a second while a client asks for them. Every read
  clears the card's peak and clip, so the daemon is their only reader; it
  keeps a clip it has seen until the user clears it (§8.2).
- **Changes on the unit** arrive as flags (protocol §11), polled every
  10 ms while a window is open, every 100 ms otherwise. A flag carries no
  value: the daemon reads the register again and takes the value into the
  model. A turn of the knob or a press is in the window within that poll
  and one read.
- **The daemon's own writes raise the same flags.** The daemon knows which
  flags its writes raise and does not take them for a change on the unit. A
  press that falls together with a write of the same register is seen in
  what the register reads afterwards.
- **Quieter wins.** Mute speakers, Quieter or headphone mute read as on,
  and a speaker volume read lower than a write under way, go into the model
  and onto the card ahead of everything queued. The worst case is a mute
  the window has just lifted coming back: quiet and visible.
- **Every 5 s** the clock and the monitor section are read again: all of it
  reads what the card applies, except the talkback source and the function
  key, which only the daemon knows (protocol §4). A read taken while a write
  was still queued is not trusted and is repeated after the write.
- **Headphone volume** after a turn of the knob is unknown: the card never
  reports it (protocol §4). The daemon learns only that it changed. The
  window shows no number, and a step or a drag starts from −∞, as after a
  daemon restart. A write from the window undoes the knob's turn: that is
  the user's choice.
- **The `knob` mark** is on the volume the knob changed last.
- Flags that are not a change from outside: Quieter raised by talkback,
  mono raised by Difference, the function key's own flags. A press of the
  function key arrives as the flag of what it toggles.
- Talkback on reads back like the other buttons (**assumption**: the
  firmware code says so, one test on a card read 0 after a write of 1;
  protocol §15). If the card does read 0, the Talk button goes off at the
  next re-read.

### 6.4 Failures

| Situation | What the daemon does |
|---|---|
| Card disconnected | drops what was queued; on return writes the state per §6.2 |
| Card appeared | reads the unit's controls and waits until `snd-usb-audio` has made its ALSA card, then writes. Until that write, changes are rejected with a request to retry, except turning on Mute speakers, Quieter and headphone mute, which go out with it. After 5 s of waiting the card is shown as "waiting for the kernel's sound card" |
| Sleep and power loss | every 2 s, and before each re-read, checks for the pattern a card reads after power-on (protocol §12). A match means the card lost power: the state is written again, and both volumes count as −128 dB until read. A press of Mute speakers or Quieter seen with the pattern is kept |
| Rate change | the card keeps its state; the rate is shown; the clock rule runs again (§6.6) |
| Optical input lost or at another rate while it is the clock | selects Internal at once and says why (§6.6) |
| A request timed out | **stops all requests to the card.** The firmware's control thread may wait forever, and only replugging helps (protocol §3). No USB reset: after it the card can drop off the bus. The stop is written, with the requests sent before it, to the log and to a marker in `$XDG_RUNTIME_DIR`, so a restarted daemon stays stopped too; the marker goes when the card leaves the bus. UI: "Interface stopped responding", "Replug its USB cable" |
| Card went to a VM | waits for its return, then writes again |
| Second writer | §6.2 |
| No USB permissions | UI: "No access to the interface" and the command `audient-desk udev install` |
| The daemon restarted or dropped the tray | the tray connects again |
| Broken file | §5.5 |

### 6.5 Firmware update

- The card is written only on firmware in the profile's `tested_firmware`:
  1.1.2 for the iD14 MKII. On other firmware it is read-only, and the window
  says "Update the firmware to use the mixer" with an Update button.
- **Checking.** On connect (at most once in 10 minutes), once a day and on
  the button the daemon fetches `https://update.audient.com/products.json`
  and compares the releases of the profile's `update_slug` with the card's
  version. `AUDIENT_DESK_FIRMWARE_INDEX` names another URL or a file.
- A newer tested version shows as "Firmware X is available (you have Y)"
  with the change text of the index, on the Device page and in the tray. A
  version newer than `tested_firmware` shows as not yet tested and installs
  only after a warning: with it the card is read-only.
- **Installing** happens on an explicit action and after confirmation.
  The file is fetched and checked before the card is touched: the MD5 of
  the index (a release without one is not installed), the container, the
  VID/PID, the image tag, and for an `.img` the version it is listed under.
  A file comes over https only, or from disk when the index is a file. The
  index waits up to 8 s, a download up to 60 s.
- A file from disk (`.img` or `.bin`) gets the same checks. A `.bin`
  carries no version: the window installs it only after a warning.
- The update itself is protocol §14: enter update mode, write in 64-byte
  blocks, read back and compare, restart, check the version. The updater is
  audient-desk's own.
- For the length of the update the daemon closes the card and sends it
  nothing else. `snd-usb-audio` lets go by itself: in update mode the card
  has no audio. The window, the tray and the CLI show the progress.
- A timeout of an update request (30 s) stops the update, and the daemon
  sends nothing to the card until it is replugged: "Interface stopped
  responding". A card stopped by a timeout in normal operation gets no
  update either.
- The daemon refuses to quit during an update, and stopping the unit waits
  for its end.
- A card found in update mode shows as "Interface is in firmware update
  mode" with: Install firmware, From file, Restart normally.
- The card holds a factory image and an update. An interrupted write should
  leave the factory one to boot; Device offers to install again or to
  revert to the factory firmware.
- CLI: `firmware check`, `update`, `revert`, `restart` (§8.10).

### 6.6 Clock and optical input

- **Preferred clock**: Internal or Optical 1, kept in the state and in
  presets. The daemon writes the clock selector itself, with only these two
  values, by the rule of protocol §6:
  - Optical is selected only while the optical input is valid **and** its
    rate equals the interface's;
  - otherwise Internal is selected;
  - while Optical is selected, every clock event is checked at once: when
    validity drops or the rates differ, Internal is written ahead of
    everything queued.
- The rule runs on connect, on a change of the preference, on every clock
  event and with the 5 s re-read. With the preference on Optical the daemon
  returns to it by itself when the input is valid again at the right rate.
- The selector read from the card is the last value written, not the clock
  in use. The clock shown is computed: Optical when the selector is Optical
  and the input is valid, otherwise Internal.
- Two messages, the official app's: "Clock Source Invalid — no valid
  digital input. Check the cable and the optical input mode", and
  "Mismatched Sample Rates — the optical input runs at 44.1 kHz, the
  interface at 48 kHz". The status line at 900 px shortens them.
- The kernel's control "Clock Source" writes the same register. A write by
  another program arrives as an event, and the rule is applied again.
- **Optical mode** (ADAT / S/PDIF) is written only while the selector is
  Internal. With Optical selected the daemon first selects Internal, then
  writes the mode; the rule returns to Optical when the input locks again.
  The digital inputs are silent for a moment after the change.
- The sample rate is set by the app that plays or records; the daemon never
  writes it.
- A talkback source on a digital input that the mode or the rate removes
  (inputs 3–8 in S/PDIF, 5–8 at 88.2/96 kHz) is set to none, and the
  Talkback block says so.

## 7. Neighbors: ALSA and PipeWire

- **The kernel's controls.** The kernel makes ALSA controls on some of the
  same registers (protocol §2): bus masters, six matrix cells, input boost
  and polarity, the clock selector. `alsactl restore`, WirePlumber and
  `alsamixer` write to them. The daemon follows them through libasound. A
  change of a master, boost or polarity control shows the bar "Changed
  outside audient-desk" in place of the status line: Restore writes the
  model again; Accept reads those registers and takes the values into the
  model, with Main's master back at 0 dB.
- **Named nodes.** The package ships a WirePlumber rule that gives the card
  the Pro Audio profile. The daemon writes the named nodes itself, to
  `~/.config/pipewire/pipewire.conf.d/50-audient-desk.conf`, from the names
  in the model: Computer 1–2, 3–4, 5–6 for playback, Mic 1, Mic 2 and Mix
  recording for capture. A rename rewrites the file at once; a node takes
  its new name when PipeWire next starts. Recreating a node would move the
  apps that play into it to the default output, so the daemon never restarts
  PipeWire on its own: Device → Names in the system offers Restart PipeWire,
  which cuts all sound for a moment.
- **Mics only.** The card cannot silence a record channel (protocol §8), so
  for "Mics only" the daemon mutes the Mix recording node and leaves the
  card's channels on the mix they carried. A change to "Mics only" goes to
  the card only when PipeWire has muted the node, or after 2 s. A node that
  appears later is muted as soon as PipeWire announces it. The node is
  un-muted only after the new mix's routing is on the card.
- **The graph.** The daemon is a libpipewire client. It knows which pair is
  the default output, which app plays into which pair and who records what,
  and the window's status line builds on it: "sound goes to Computer 3–4,
  which is in no mix", "Discord records Mix recording". If PipeWire goes
  away the daemon reconnects.

## 8. Interface

A native desktop window, dark. Default size 1200×760, minimum width 900.
Its look follows the [mockup](https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs).

### 8.1 Window

- **Header:** the interface's name, the tabs **Mixer / Inputs / Device**,
  the preset menu (the presets, Save, Save as…, Revert changes, Manage
  presets…; a "changed" dot), undo and redo.
- **Status line:** the driver's status, the rate and the clock in use, and
  on the right where the edited mix is heard ("Mix A is heard in
  Headphones"). A clock message of §6.6 takes the place of the clock.
- **Right column**, on every tab: Outputs, Main mix check, Speakers,
  Headphones, Talkback. Its left edge drags it wider, from 300 to 560 px
  while the pages keep 600 px; a double click returns it to 300. The pages
  take the narrow layout when less than 780 px is left of the column.
- The window's Wayland app id and X11 class are `audient-desk`, the name of
  the desktop file, so a panel shows the app's icon and name.

### 8.2 Mixer

The signal reads left to right: inputs → the master of the edited mix →
outputs.

- **Mix tabs** above the strips: Main mix, Mix A, Mix B. A tab has the
  letter, the name, where the mix goes in words ("Headphones", "Speakers
  +2", "not played", "empty") and a small meter. The selected tab is the
  edited mix; its color is on the line above the strips, the fader caps and
  the frame of the master strip. To the right, a Strips / Matrix switch.
- **Input strips** in groups: Mics, Digital 1–8, Computer. Digital and
  Computer collapse on a click on the group label. A strip: the name and
  the hardware name, pan, mute (in all mixes), solo (on the Main mix tab
  only; solos add up, Ctrl+click solos one alone), the fader, a meter with
  peak hold, a clip LED, the level as a number, and the letters M/A/B for
  the mixes the input is sent to; a click on a letter edits that mix.
  Digital and Computer inputs are stereo pairs by default.
- **Master strip**, one, for the edited mix: the name, the outputs that
  play it, a stereo meter, the master fader and Solo for Mix A and Mix B.
  While a mix is soloed, every output that plays Main mix plays it instead,
  and its Outputs row says "Mix A (solo)"; turning solo on clears the input
  solos. Main mix has no master: its strip has the meter and "Volume knobs
  set its level". An empty mix shows "Mix B is empty: no input is sent to
  it." with "Copy from Main mix".
- **Outputs** (right column): Headphones, Speakers, Second speakers, To the
  computer, each with a source switch `M A B ▾`. A letter changes the
  source, `▾` opens the menu, a click on the name edits the row's mix.
  Under the name: the source in words ("Mix A", "Mics + Main mix", "Mix A /
  Computer 3") with its marks (`quieter`, `knob bypassed`, `(solo)`, `mono,
  left ear`), or the reason for silence (`muted`, `Mix B is empty`, `Mix B
  master −∞`, `volume −∞`, `off`), and a thin meter of the source before
  the volume knob. The menu offers the mixes, the Computer pairs directly,
  and "Left and right separately": each side takes Main mix, Mix A or Mix B
  summed to mono, or one Computer channel. A side that is not Main mix
  bypasses the knob (§6.2). An output cannot be turned off: the card has no
  silent source. To the computer offers the mixes, the Computer pairs and
  "Mics only" (§7).
- **Matrix view**: inputs × mixes as numbers, edited by dragging and from
  the keyboard, with the masters of all three mixes.
- **Meters**: inputs and buses have meters; an output's meter is that of
  what it plays. A meter follows the fader's scale. A level rises at once
  and falls at 24 dB/s; the peak holds 2 s. A clip LED stays lit until a
  click, and a click on any of them clears all.

### 8.3 Speakers, Headphones, Talkback

- **Speakers**: a big knob with Mute speakers beside it; Quieter with its
  depth ("by −15 dB"); Second speakers with their trim. The fields change by
  dragging and with the wheel. Quieter and Mute speakers act on the speakers
  only.
- **Headphones**: a knob with Mute headphones beside it. Unknown volume
  (§6.3): a knob without a pointer, "– –", "Set by the knob on the unit",
  "Drag the dial to set it here".
- A volume set from the app says "Set here · Not confirmed by the unit";
  one read from the card, "Read from the unit".
- **Main mix check**: Stereo / Mono / Difference over Mono left / Mono
  right, in a block of its own because it acts on every output that plays
  Main mix; its head says where it acts now. Mono is the sum of left and
  right on both sides; Mono left and Mono right put that sum on one side and
  silence the other; Difference plays left minus right on both sides. The
  Outputs rows it acts on show `mono`, `mono, left ear`, `mono, right ear`
  or `difference`.
- **Talkback**: a latching Talk button and a source: any input of the
  mixer, or none. Talkback has no bus and no level of its own. It is a gate
  on the source: while talkback is off the source is cut from every mix;
  while it is on the source is heard in the mixes its sends are open to. A
  mic or digital source is still recorded; a Computer channel as the source
  is also silent in a recording routed straight to it. Talkback turns
  Quieter on and puts it back when it goes off; the Quieter button then
  reads "on by talkback". Under the button: where the source is heard
  ("Heard in A · silent until you talk"), "In no mix: nobody hears it", or
  "No source: nothing to talk into". The source's strip is labeled
  "Talkback", and its meter shows the signal while the gate is closed.

Volume changes here, in the tray and in the CLI, and nowhere else.

### 8.4 Inputs

A table: name (also the PipeWire node's name; kept on Enter and when the
field is left, dropped on Esc), 1 channel / Stereo pair, Sum to mono,
polarity, the +10 dB boost where the input has one, a meter, the apps that
play or record. The rows are grouped: Mic inputs, Digital inputs (with the
mode and whether there is signal), From the computer. Phantom power is a
switch on the unit and shown as a note. At 88.2/96 kHz the digital inputs
are four; in S/PDIF mode inputs 1–2 are S/PDIF L–R and the rest are absent.
The boost is digital and does not clip softly: a signal that would pass
full scale wraps around (protocol §5), and the row says so.

### 8.5 Device

- **Interface:** model, serial number, firmware (version, an update if
  there is one, Update, Revert to factory firmware), and the function key:
  Scroll, Mono, Difference, Quieter, Talkback, Second speakers.
- **Clock:** the preferred clock, the clock in use, the rate, the message
  of §6.6; the optical mode.
- **Driver:** status and version; Log (the last 300 lines of the journal or
  of the log file, with Copy all); Restart; Start at login; the number of
  settings that wait for verification on the card.
- **Names in the system:** the card's PipeWire profile and the named nodes,
  each with the apps on it. A node that still runs under its old name shows
  it, with Restart PipeWire beside the list.
- **Presets:** the list with a "changed" mark, Load, Save as…, Delete,
  Import…, Export…. A row says what the preset holds beyond the mixer.
- **Reset:** sends, routing and names return to the state after the first
  run; the monitor section stays as it is.

### 8.6 Controls

- On a real card the window does not show a control whose change needs a
  code without the `verified` status. On the simulated card everything
  shows.
- Fader: a scale of +6…−∞ with long travel around 0 dB. Wheel 1 dB, with
  Shift 0.1 dB, with Ctrl 6 dB. Double click 0 dB, Ctrl+click −∞, a click
  on the number types a value, arrows when focused.
- Pan is typed: `L30`, `C`, `R100`.
- Text from 13 px; text contrast 4.5:1, controls 3:1.
- Keys, outside text fields and not under a sheet: `1`–`3` the edited mix,
  `D` Quieter, `M` Stereo / Mono, `Ctrl+M` Mute speakers, `Ctrl+A` Second
  speakers, `Ctrl+Z` / `Ctrl+Shift+Z` undo and redo, `Ctrl+S` save the
  preset, `Ctrl+O` the preset menu, `Ctrl+R` Revert changes, `Ctrl+W` and
  `Ctrl+Q` close the window (the driver keeps running).

### 8.7 Tray and DMS bar

- The tray is a StatusNotifierItem in the daemon's process, a client of
  the same socket. Without a session bus the daemon runs without it.
- Four icons: normal, Quieter or a mono mode, Mute speakers, no card. The
  tooltip is the speaker volume and the preset.
- Left click opens the window; middle click is Mute speakers; the wheel
  changes the volume the knob changed last, 1 dB a click.
- Menu: Open mixer; Mute speakers and Quieter; Headphones play ▸; Apps
  record ▸; Clock ▸; Preset ▸; a firmware line when there is an update;
  Quit driver. A preset that needs confirmation (§6.2) opens the window
  instead.
- The DankMaterialShell bar widget is a plugin fed by `audient-desk watch
  --json`; its actions are CLI calls. The bar shows the speaker volume; a
  click opens a popover with both volumes, Quieter, Mute speakers,
  Headphones play, the preset and Open mixer.

### 8.8 First run

1. The card is found.
2. What is connected: speakers, second speakers, headphones, mics with
   names. This decides which outputs and inputs the window shows.
3. How to hear yourself: "Own mix in headphones" (the headphones play Mix A
   with the computer and the mic; the mic stays out of the speakers), "Mic
   everywhere" (the mic in Main mix), "Only the computer". With speakers,
   headphones and a mic the first is offered; with headphones and a mic the
   second; otherwise the third: a mic in Main mix next to speakers feeds
   back.
4. A summary, and "Write and open the mixer". The monitor section stays as
   it is on the card: volume where the knob is, Mute speakers and Quieter as
   pressed.

Running it again (`audient-desk setup`) is an ordinary edit: the difference
is written in the order of §6.2 and can be undone.

### 8.9 Error states

One reason and one action. A sheet covers the mixer, except the last two.

| State | Action |
|---|---|
| Driver is not running | Start driver |
| Driver is older than this window | Restart driver |
| Interface not found | Scan again |
| No access to the interface | Copy command (`audient-desk udev install`) |
| Interface is used by <process> | Quit <process> |
| Interface is in a virtual machine | Scan again |
| Interface is in firmware update mode | Install firmware, From file…, Restart normally |
| Interface stopped responding | "Replug its USB cable." |
| Profile does not match the device | Show meters only |
| Update the firmware to use the mixer | Update, Show meters only |
| Read-only: waiting for the kernel's sound card (status line) | none: it passes |
| Changed outside audient-desk (in place of the status line) | Restore, Accept |

### 8.10 CLI

The CLI has two parts: settings, which are paths, and actions, which are
commands. `get` prints settings as `path value`, and `set` takes the same
text back. A command without `--yes` that needs confirmation asks in a
terminal; in a script it exits with status 3. `audient-desk` alone is
`status`.

| Command | What |
|---|---|
| `status [--json]` | the interface, what each output plays or why it is silent, the mixes, and what needs the user, with the command to run |
| `get [PATH…] [--json]` | settings as `path value`: all of them, or those under each PATH (`get mix.a`). One whole path prints its value alone |
| `set PATH VALUE [--yes]` | one setting; `--yes` confirms a knob bypass (§6.2) |
| `watch [--json]` | the headline, then one `path value` line for each setting that changes; `--json` prints the whole status, now and on every change |
| `undo`, `redo` | and say what was undone or redone |
| `copy-mix FROM TO` | every send of one mix into another |
| `preset list [--json]` | the presets |
| `preset load NAME [--yes \| --keep-muted]` | asks about a knob bypass and about Mute speakers going off (§6.2); `--yes` loads and un-mutes, `--keep-muted` loads and keeps them muted |
| `preset save\|delete\|export NAME`, `preset revert`, `preset import FILE` | `export` prints the preset as TOML; `revert` loads the current preset again |
| `setup [--speakers] [--second-speakers] [--headphones] [--mic mic1=Name]… [--hear own-mix\|mic-everywhere\|only-computer]` | the first run without the window |
| `reset [--yes]` | the state after the first run; volume and the monitor section are left alone |
| `outside restore\|accept` | the two answers to "Changed outside audient-desk" |
| `firmware check` | what the index offers |
| `firmware update [--version V \| --file PATH] [--untested] [--yes]` | install the newest tested version, a named one or a file |
| `firmware revert [--yes]`, `firmware restart [--yes]` | back to the factory firmware; take a card out of update mode |
| `driver stop\|restart\|scan\|log` | the driver with or without the unit: stop it, restart it, look for the card again and read `settings.toml`, its last log lines |
| `udev install\|print` | install the udev rule as root and apply it, or print it |
| `mixer` | open the window |

`daemon` and `lab` (§9) are left out of `--help`. Start at login and a
restart of PipeWire are not commands: they are `systemctl --user` on the
units, and `status` names the PipeWire one when a renamed node waits for it.

Exit status: 0 done, 1 failed, 2 a wrong command line, 3 needs confirmation.

**Values.** One form for each kind, on every path:

- a level: `-6dB`, `0dB` or `-inf`; a step: `+2` or `-2`, resolved by the
  daemon from its own model when it applies. A bare number is rejected:
  with its minus forgotten it would be a loud level. A volume is `0dB` at
  most. From an unknown volume (§6.3), and from any level below −60 dB, a
  step up lands on −60 dB;
- a switch: `on`, `off` or `toggle`;
- a pan: `L100`…`C`…`R100`;
- a name: any text of 1 to 32 characters.

**Paths.** `<m>` is a mix, `<i>` an input, `<p>` a pair, `<o>` an output
(§3). A linked pair is set through its left input.

| Path | Value |
|---|---|
| `mix.<m>.name` | name |
| `mix.<m>.master` | level; the mixes with a master |
| `mix.<m>.solo` | switch; Mix A and Mix B |
| `mix.<m>.<i>.send` | switch: the send is open |
| `mix.<m>.<i>.level` | level, +6 dB at most; a level opens a closed send |
| `mix.<m>.<i>.pan` | pan |
| `input.<i>.name` | name |
| `input.<i>.mute` | switch |
| `input.<i>.solo` | switch, or `only` |
| `input.<i>.polarity`, `input.<i>.boost` | switch; the inputs that have one |
| `pair.<p>.name` | name |
| `pair.<p>.stereo`, `pair.<p>.sum` | switch: Stereo pair, Sum to mono |
| `output.<o>.source` | a mix (`a`), a Computer pair (`computer34`), or a side each, left`+`right: `main`, a mix summed to mono, a Computer channel (`a+computer3`) |
| `output.<o>.visible` | switch |
| `output.speakers.volume` | level |
| `output.speakers.cut`, `output.speakers.dim` | switch: Mute speakers, Quieter |
| `output.speakers.dim_depth` | level |
| `output.alt.on` | switch: Second speakers |
| `output.alt.trim` | level, −12 to +6 dB |
| `output.phones.volume` | level; `get` prints `unknown` after a turn of the knob |
| `output.phones.mute` | switch |
| `output.record.source` | a mix, a Computer pair, or `mics` |
| `talkback.talk` | switch |
| `talkback.source` | an input, or `none` |
| `listen` | `stereo`, `mono`, `left`, `right`, `difference` |
| `clock.preferred` | `internal`, `optical` |
| `device.optical` | `adat`, `spdif` |
| `device.function_key` | `scroll`, `mono`, `difference`, `quieter`, `talkback`, `second_speakers` |

## 9. Verification on the card

Every number the daemon sends was verified on a card or proven from the
firmware code; the methods are in protocol §13, the result of each is in the
protocol's tables and in the profile's `verified`.

- **`audient-desk lab`** works on the real card through the same transport
  as the daemon, with the daemon stopped (it takes the daemon's lock):
  `probe` reads every register of the safe list once; `read` and `write`
  one register; `events` the flags; `loop <code>` runs the closed loop of
  protocol §13 on one routing code, with a tone of −30 dBFS or lower into
  Computer 5 or 6. A write of an unverified code is confirmed in the
  terminal; the clock, the rate and the optical mode cannot be written from
  `lab` at all.
- **`cargo test --test hardware`** runs only with `AUDIENT_DESK_HW=1`. It
  plays into Computer 5–6, changes nothing anyone hears and puts back what
  it changed. With `AUDIENT_DESK_HW_AUDIBLE=1` it also writes the matrix, a
  master and the monitor section while a tone plays: someone must be at the
  card.
- What is still open is listed, with its test, in protocol §15.

## 10. The package

The binary; a `uaccess` udev rule for Audient's USB vendor id; the user
systemd unit; a desktop file and icons, with the four tray states; the
WirePlumber rule for the Pro Audio profile; the DankMaterialShell bar
plugin. The daemon writes the PipeWire node config itself (§7).

It builds with plain `cargo` on any distribution. `install.sh` builds it
and puts the package into `~/.local` and `~/.config` for the current user,
the udev rule through sudo; `install.sh --uninstall` removes it. The flake
gives `nix build`, a NixOS module (`programs.audient-desk.enable`: the
package, the udev rule, the unit, the WirePlumber rule) and a home-manager
module (the package, the unit, the WirePlumber rule, and the bar plugin with
`programs.audient-desk.dms`). The steps are in the README.

## 11. Development

Everything is built and tested on the simulated card, which sits behind the
same transport as a real one and follows protocol-id14mk2.md.

- `AUDIENT_DESK_SIM=1 audient-desk daemon` runs the daemon on the simulated
  card: its own socket (`$XDG_RUNTIME_DIR/audient-desk-sim.sock`), its state
  in a folder under the temporary directory, no lock, no PipeWire. The
  window and the CLI with the same variable talk to it. Nothing touches a
  real card.
- The simulated card takes every code; a real card only verified ones
  (§6.2).
- `cargo run --example shot -- out.png <page>` renders the window without a
  display.
- `just check` runs the formatter, clippy and the tests. The unit tests
  cannot reach the user's driver or files: under test every path is a
  temporary one.

| Variable | Effect |
|---|---|
| `AUDIENT_DESK_SIM=1` | the simulated card, for the daemon, the window and the CLI |
| `AUDIENT_DESK_FIRMWARE_INDEX` | a URL or file in place of the vendor's firmware index |
| `AUDIENT_DESK_HW=1`, `AUDIENT_DESK_HW_AUDIBLE=1` | the tests on the real card (§9) |
| `AUDIENT_DESK_VENDOR_FILES` | a folder with the vendor's firmware file and index, for the two ignored tests that parse them |
| `RUST_LOG` | the log filter, e.g. `RUST_LOG=debug` |
