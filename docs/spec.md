# audient-desk — spec

Related documents:

- [`protocol-id14mk2.md`](protocol-id14mk2.md) — the iD14 MKII protocol: the app,
  the firmware, tests on the card, the verification status of each code;
- [`profiles.md`](profiles.md) — the profile schema and the profiles of the iD14 MKII,
  iD4 MKII and iD44 MKII;
- window mockup: https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs#page-dcb81aee8d83.

Everything in the spec is settled except statements marked **assumption**. A
wrong assumption is corrected in the spec in the same commit as the code, with
the reason in the commit message.

## 1. What it is

audient-desk is a driver and mixer for Audient iD USB audio interfaces on Linux.
The first model is the **iD14 MKII**. The project is unofficial.

The main quality criterion: at first glance it is clear what plays in the
headphones, what plays in the speakers, what goes to the recording and why
something is silent. At the same time a pro gets full control over the hardware.

## 2. Principles

1. **Only requests from the safe list and only verified codes go to the
   card.** A request outside the list stops control of the card until power is
   removed (protocol §3). The card reads back routing, the matrix and the
   masters as the host wrote them, not as they sound (protocol §4). In the
   model's profile every code has a verification status; the daemon writes only
   verified ones.
2. **The safety of ears and speakers comes before convenience** (§6.2).
3. **The interface shows where a value comes from:** from the hardware, set by
   the app, or unknown.
4. **Silence is always explained.** A silent output has one short reason next
   to it.
5. **Human words first, hardware names small beside them.**
6. **The daemon holds the sound**; the window is only a control surface.

## 3. Glossary

The same words in the UI, CLI, documentation and code. The table is for the
iD14 MKII; for other models the set comes from the profile ([`profiles.md`](profiles.md)): mixes
continue with letters (`c`, `d`), outputs come in three classes — line, phones,
digital — and are numbered (`phones1`, `phones2`), the iD4 MKII has a `loopback` mix.

| Concept | In the UI | In code and CLI | Hardware name |
|---|---|---|---|
| Audio interface | interface | `device` | iD14 MKII |
| Mixer stereo buses | Main mix, Mix A, Mix B (renamable) | `main`, `a`, `b` | Main, Cue A, Cue B |
| Physical outputs | Speakers, Second speakers, Headphones | `speakers`, `alt`, `phones` | Line 1/2, Line 3/4, Phones |
| Pairs from the computer | Computer 1–2, 3–4, 5–6 (renamable) | `computer1` … | DAW 1–6 |
| Inputs | Mic 1, Mic 2, Digital 1–8 (renamable) | `mic1`, `digi1` … | Mic/Line 1, 2, ADAT 1–8 |
| Recording to the computer | To the computer | `record` | USB in 1–12, loopback |
| Monitor section | Speakers, Headphones, Talkback | `monitor` | monitor section |
| DIM / CUT / ALT | Quieter / Mute speakers / Second speakers | `dim`, `cut`, `alt` | DIM, CUT, ALT |
| Listen mode | Speakers play: Stereo / Mono / Left / Right | `listen` | mono, mono mode |
| Saved setup | preset | `preset` | |
| Background process | driver | `daemon` | |

## 4. Features

The registers and the verification status of each code are in `protocol-id14mk2.md`.

| Feature | Where in the UI | Protocol |
|---|---|---|
| Input sends to three mixes: level, pan | Mixer, input strips | matrix 0x3c |
| Channel Mute, Solo in Main mix | Mixer, input strips | daemon model → matrix |
| Stereo pair, Sum to mono | Inputs | daemon model → matrix |
| Mix A / Mix B master | Mixer, master strips | FU 0x0c CS 2 CN 3..6 |
| Which mix each output plays | Mixer, Outputs | XU 0x33 CS 6 |
| What apps record | Mixer, To the computer row; Inputs | XU 0x34 CS 6 |
| Speaker volume | Speakers, tray | XU 0x36 CS 0x12 |
| Headphone volume | Headphones, tray | FU 0x0a CS 2 CN 5/6 |
| Quieter and its depth | Speakers, tray | XU 0x36 CS 5, CS 6 |
| Mute speakers, headphone mute | Speakers, Headphones, tray | XU 0x36 CS 4; FU 0x0a CS 1 CN 5/6 |
| Second speakers and alt trim | Speakers | XU 0x36 CS 0x0c, CS 0x17 |
| Speakers play: Stereo / Mono / Left / Right | Speakers | XU 0x36 CS 0 (mono), CS 1 (center / left / right) |
| Talkback: source and button | Talkback | XU 0x36 CS 8 (matrix row code), CS 7 |
| The unit's function key | Device | XU 0x36 CS 0x10, CN = key number |
| Input polarity | Inputs | FU 0x0b CS 0x0d |
| Input +10 dB boost, −10 dB pad where present | Inputs | FU 0x0b CS 0x0b |
| Optical input mode ADAT / S/PDIF | Device | IT1 CS 0 |
| Clock source, rate, lock | Device | kernel ALSA control «Clock Source»; clock units |
| Input and bus meters (16 and 6 on the iD14 MKII), peak, clip | Mixer | GET_MEM 0x03 on 0x3c |
| The unit's knob and buttons are reflected in the window | everywhere | event flags XU 0x3e CS 6 |
| Presets, undo, history | header, tray, CLI | daemon model |
| Channel names in the system | Inputs | PipeWire config, §7 |
| Which app plays where and what it records | Mixer, Inputs | PipeWire, §7 |
| Several cards at once | header, `--device` | §5.4 |
| Checking for and installing firmware updates | Device, tray, CLI | `update.audient.com/products.json`, DFU, §6.5 |

## 5. Architecture

### 5.1 Processes

One binary, three roles:

```
audient-desk daemon   — driver: USB, model, persistence, PipeWire, tray
audient-desk mixer    — mixer window (iced), daemon client
audient-desk <cmd>    — CLI, daemon client
```

- The daemon is a user systemd unit `audient-desk.service`, bound to
  `graphical-session.target`, `Restart=on-failure`. At session login only it
  starts; the window opens from the tray. If the unit is not installed, the CLI
  and the window start the daemon themselves.
- One daemon per user: `flock` on `$XDG_RUNTIME_DIR/audient-desk.lock`.
- One window: a second `audient-desk mixer` raises the open one; on Wayland
  the window only requests attention (it is highlighted in the taskbar): the
  window cannot raise itself there.

### 5.2 Socket

`$XDG_RUNTIME_DIR/audient-desk.sock`.

- Length-prefixed frames, serde: binary between our own processes, JSON for `--json`.
- Handshake with a version. A client newer than the daemon offers to restart the daemon.
- Requests address a device by its id (serial number, `default` or
  `port-<port>`); if there is one card, that one is used.
- Subscriptions: model changes, meters, hardware events, card connect and
  disconnect, failures. Meters flow while there is a subscriber.
- Two edits from different clients: the last one applies, and the result is sent to all.
  Edits from one client apply in the order that client made them.
- A reply arrives within 10 s, otherwise the request fails. A client whose
  queue overflows is disconnected: a lost reply would leave it waiting, and a
  missed event would leave it editing stale state. Dropped meters do not
  disconnect it.

### 5.3 Layers

```
ui (iced) ─┐
cli       ─┼─ socket ─ daemon ─ model (Desk) ─ profile + device ─ transport (USB)
tray      ─┘             │                          │
                     pipewire                  store (TOML)
```

- **transport** — USB control requests through `nusb` (**assumption**). Timeout
  250 ms, USB in a separate task. The transport checks each request against the
  profile's safe list and does not send a request that is not on it.
- **profile** — the card's model as data: inputs, matrix rows, buses, outputs,
  source codes, entities and selectors, value encoding, the safe list of
  requests, what reads the truth, the verification status of each code.
- **device** — executes the profile: sending state, writing changes, polling
  events and meters.
- **model (Desk)** — the desk model shared by all cards. The UI and CLI work with it.
- **pipewire** — channel names and app streams (§7).
- **store** — state, presets, settings (§5.5).

### 5.4 Models and several cards

- A model's profile is data. The schema and the profiles of the iD14 MKII, iD4 MKII and iD44 MKII
  are in [`profiles.md`](profiles.md). The build includes the iD14 MKII profile: it is the owner's card.
  Other models are not recognized.
- On connect the profile is checked against the USB descriptor (entities, unit widths)
  and against the firmware version (`tested_firmware` in the profile). On a mismatch the card
  works read-only, marked «profile does not match the device».
- Read-only mode: the daemon reads only the meters (GET MEM from the safe
  list) and writes nothing. Meters are read if the safe list was built
  for this firmware, the meter unit is in the descriptor and the control interface
  is where the profile says. Otherwise nothing is sent to the card.
- The UI takes the number of strips, mixes and Outputs rows from the profile. Mix colors and letters
  go in order from a palette for five mixes: Main neutral, A teal,
  B lilac, C and D the next palette colors.
- Several cards at once: a switcher in the window header, `--device <id>` in the CLI;
  the tray and the DMS widget work with the first card and name it in every command.
- A model with an unverified profile shows only meters, marked «profile
  not verified».

### 5.5 Data

- Device state — `~/.config/audient-desk/devices/<model>-<serial>.toml`.
  The iD14 MKII does not report a serial number; then `<serial>` is replaced by
  `default` for the card in the USB port recorded in this file (a file without a port
  is taken by the first card), and `port-<port>` for any other. The port is the PCI address of
  the controller and the chain of hub ports (`0000:0b:00.0-10`), without the bus number:
  the kernel assigns that in enumeration order. Replugging into the same socket
  keeps the id, a different socket does not. The file holds:
  sends, pans, pairs, mute, masters, routing, recording, the monitor
  section, names.
- Preset — `~/.config/audient-desk/presets/<model>/<name>.toml`: sends, pans,
  pairs, mute and solo, mix masters, output and record routing. Speaker
  and headphone volume, Quieter / Mute speakers / Second speakers and names stay
  as they were. Built-in presets: Everyday, Own headphone mix, Call; a changed
  built-in preset is saved through «Save as». Import and export as a file.
- The «preset changed» mark is computed over the preset's fields.
- App settings — `~/.config/audient-desk/settings.toml`:
  `check_firmware = false` turns off the firmware update check on
  connect and once a day; the button always checks.
- Undo is multi-level, per daemon session, shared by all clients. One gesture is
  one entry: movements of one control (send, pan, master, Quieter
  depth, trim) with pauses shorter than 1.5 s merge into one. `Ctrl+Z` /
  `Ctrl+Shift+Z`, `audient-desk undo` / `redo`.
- Files have a schema version. Writes go through a temporary file and `rename`. An unreadable
  file is renamed to `.broken`, the daemon starts with defaults and
  reports it.

## 6. Working with the hardware

### 6.1 Transport

- The driver lives in userspace: the protocol is still being verified, userspace
  holds the state anyway, and the build does not depend on the kernel version. Sound stays with
  `snd-usb-audio`.
- Requests go to the card's free DFU interface (class `0xfe`, on the iD14 MKII
  interface 4); the firmware addresses by entity number. The audio interfaces
  stay with `snd-usb-audio`.

### 6.2 Writing and safety

- Speaker and headphone volume belong to the knob: the daemon does not write it
  on restore. It reads the speaker volume (`0x36` CS `0x12`). The firmware does not
  report the headphone volume after the knob turns: the daemon knows the value
  it wrote itself, and learns of a knob turn from an event (§6.3).
- The firmware does not limit values: the daemon itself keeps volumes in
  [−128, 0] dB, sends in [−128, +6] dB, alt trim in [−12, +12] dB, and channels
  and selectors within the profile's safe list (protocol §3).
- The Main mix master (FU 0x0c CN 1/2) does not affect the sound and only scales the
  bus meter; the daemon keeps it at 0 dB.
- Write order on connect: Mute speakers on (and Dim and
  headphone Mute that are on) → masters and Main cells to −∞ → the rest of the matrix →
  output routing → record routing → the monitor section and inputs →
  masters and Main cells → Dim and headphone Mute that are off → Mute speakers to
  the saved value. Masters and Main go down first because the card
  can play a mix to a line output bypassing the knob, to the headphones or to the recording,
  and Mute speakers does not silence those: a new mix does not sound through the old
  routing. A change is written in the same order: what makes things quieter goes
  first, what makes them louder goes last.
- Speakers and second speakers switched to Mix A, Mix B or a direct Computer pair
  bypass the knob, and with it Mute speakers, Quieter and Second speakers: these
  act only on the speaker feed (protocol §8). The output row says «knob
  bypassed» and does not show it as «muted» or «off». The switch requires
  confirmation; before it, the master of the chosen mix is lowered to what the
  output plays now: to the speaker volume, or, if the output already bypassed the knob, to
  the previous mix's master. Loading a preset that puts a Computer pair on such an output
  also requires confirmation: there is nothing to lower the pair with.
- By the same rule, a preset and undo do not make an output that bypasses the knob louder than
  it sounds: its mix's master is lowered to the previous level, and the preset does not
  raise the master of a mix that such an output already plays. An undo or redo
  that would move an output to a Computer pair bypassing the knob leaves the output
  its previous source.
- When an output leaves a mix that bypasses the knob, routing is written before
  that mix's master rises: a lowering master is written before routing, a
  raising one after. The same goes for matrix cells: lowering ones first,
  raising ones last, after masters and routing.
- On the real card, an operation that needs a code or register without the
  `verified` status is rejected as a whole with the reply «not yet verified on this
  interface»: the model does not show what the card did not receive. A full write
  (connect, preset, undo) skips such registers, and the window shows
  their count.
- First run: the daemon waits until the user completes first run in the window;
  until then the card stays at factory settings. The daemon checks what a client sends
  as an ordinary change: levels within their limits, outputs play what
  the model can do, and no line output bypasses the knob.
- The card keeps its settings in memory without flash: replugging without removing
  power keeps them, removing power returns factory settings (speaker
  and headphone volume −128 dB). The daemon recognizes a card after power-on by a pattern of
  registers (protocol §12) and then writes the state again. Before first run
  the daemon does not write the card, after power loss either. On connect after first
  run the daemon first reads the unit's buttons and only then writes the
  state: Mute speakers, Quieter and headphone Mute that were turned on while
  another program owned the card or the daemon was not running are taken into the model (quieter
  wins); ones that are off are not: whether these registers read the truth is not
  verified (protocol §17 q4). For Quieter depth and second-speaker trim
  it takes the deeper of the saved and the read value if routing
  is not in its power-on order (then these are factory values;
  the official app always writes routing, but may leave the masters at `0x8000` after
  power-on, and the kernel may shift them). The monitor
  volume from this read it takes as is.
  The monitor section's Polarity and cue solo have no switch in the window:
  a full write sets them off, as after power-on.
  Polarity is written before mono: turning it off restores mono as it was before
  it (protocol §9), and the model has the last word.
- One writer and one event reader. While BiD, MixiD (a process with
  that name) is running, another process holds the card's USB node or the card went to a VM
  (the audio interface is not with `snd-usb-audio`), the daemon sends nothing to the card and
  shows the reason. The check repeats every 5 s, also for a card the
  daemon already uses. When the card is free, the state is written again.

### 6.3 Reading

- Meters — 20 Hz while there is a subscriber.
- Unit events are the change flags XU 0x3e CS 6: polled every 10 ms with
  a subscriber, every 100 ms without. A read clears the flag, repeated changes
  of one parameter collapse, the flag carries no value: the parameter
  is read again. A flag from the daemon's own write is not re-read: the daemon
  knows the value. One own write clears one flag of that register; writing
  a value the monitor section already has (by the daemon's last write or
  read) gives no flag and clears nothing;
  a knob turn or button press while the flag of an own write to the same
  register has not been collected yet (own flags are collected inside a batch and right after
  it) or, for headphone volume, within 500 ms after a write that
  gave no flag, collapses with it and is not seen: there is one flag per register, and the daemon does not re-read the value on it.
  The 5 s re-read will fix the monitor volume, and headphone Mute too;
  headphone volume stays invisible until its next write or
  a noticed turn. A press of the other buttons stays on the card, the model
  does not see it, and the next write of that register removes it. A read
  that arrives while a write is still queued was taken before it and is not accepted (except
  the monitor volume if its write is not in the queue: it reads the truth and
  is not written by a full write): such a
  read is repeated once the writes are gone, and
  the registers of its unit flags are read at the same time (the flag will not come a second time) —
  except those the daemon wrote after the read: the card then has its
  value (a write the profile did not let through does not close the flag). Mute
  speakers or Quieter read as on are taken by the daemon at once — from
  a stale read and from a read on the power-on pattern alike — and written to the card
  ahead of the queue: quieter wins. Headphone Mute the same, but only from
  a read on its flag or from the read on connect. A monitor volume
  read on the knob flag below the model while our volume write is going to the card
  is handled the same way: that write would have covered it. A headphone knob turn before
  a headphone volume step within one flag poll is lost:
  the knob value is not read. The worst case: a Mute just cleared in the window
  comes back; that is quiet and visible. Before each batch of writes the worker
  collects the unit flags, and once more inside the batch — before each write to
  a register that is re-read on the flag of the unit's buttons and knobs — so that
  the write does not cover a press not yet read. A press that turned on Mute
  speakers, Quieter or headphone Mute is lost only if it fell into the same
  transfer next to a write of that register; a press of the other
  buttons before the batch writes that register is overwritten by the batch. A flag
  taken this way inside a batch, whose register the batch already wrote and no longer
  writes, is re-read after it: the batch does not close it. A full write
  first turns on Mute speakers and at the end sets it per the model; a
  Mute speakers flag seen before the batch or between these writes (except
  a press within the same transfer next to them) is a press, and then
  «on» is written at the end, and the daemon takes Mute speakers into the model: quieter
  wins. The card sets the flag of an own write by the end of its SET (protocol §11):
  after the next poll, an own write of a button register that
  gave no flag clears nothing more. The 500 ms window in which a
  headphone volume flag counts as own is measured from the end of the batch; while the batch runs, its writes
  do not age. The power-on pattern while the «Changed outside» bar is shown is not power
  loss: such a read is ordinary.
  Every 5 s the clock and those monitor section registers that read the
  truth are re-read; registers with an unknown read (cut, dim, alt, mono, talkback,
  protocol §4) are re-read only on a unit flag. They are also
  read once when the card connects. Until first run is complete, the card
  has nothing from the daemon, and first run takes these values; until they are
  read, first run is rejected with a request to retry. After first
  run, what §6.2 describes is taken from this read.
- The read table is protocol §4. A value is shown with the precision with which
  it reads.
- The truth reads back for the monitor level (`0x36` CS `0x12`), Quieter depth, alt
  trim and output mute (FU 0x0a CS 1). Routing, the matrix, bus masters and
  headphone volume read back the host's last write; their
  state is known to the daemon.
- Headphone volume after a knob turn (**assumption**, protocol §17,
  question 1): the daemon gets an event, the value stays as it was and is marked
  «changed on the knob». The `knob` mark is on the
  control the knob changed last. The window then shows «?» instead of a number at the headphone
  knob, and a step or drag starts from −∞, as in the CLI;
  after a daemon restart the same («not known»).

### 6.4 Failures

| Situation | What the daemon does |
|---|---|
| Card disconnected | Aborts the current write; on return writes the state per §6.2 |
| Card appeared | Reads the unit's buttons (§6.2) and waits until `snd-usb-audio` creates the ALSA controls, then writes. Until this write, changes from any client (except turning on Mute speakers, Quieter and headphone Mute, which go out with the write), a repeated first run included, are rejected with a request to retry; after 5 s of waiting the card is shown to subscribers as «waiting for the kernel's sound card». What is read during this time is not accepted (it may be factory values) and is re-read after the write — except the monitor volume: it reads the truth, and a volume step goes from it (§8.10, `volume`) |
| Sleep and power loss | Every 2 s and before each re-read of the monitor section, checks the power-on pattern: output routing in order or all bus masters at `0x8000`. One half is enough: a daemon write between the power loss and the check breaks the other, and the daemon itself creates neither (it keeps the Main master at 0 dB). A match means the card lost power: the daemon writes the state again and counts speakers and headphones at −128 dB until the next read. This catches both sleep and a power drop without a new bus address. If the pattern remains after the rewrite too, the daemon writes again only after the pattern disappears at least once. While the «Changed outside» bar is shown (the kernel mixer may have lowered the masters) the pattern does not count |
| Rate change | The card keeps its state; the rate and clock source are shown in the status line |
| Request hung | The first timeout stops all requests to the card: the firmware's control thread waits forever, only replugging the cable helps (protocol §3). The daemon does not do a USB reset: after it the card drops off the bus. UI: «interface stopped responding — replug its USB cable» |
| Card went to a VM | Waits for its return, then writes again |
| Second writer | §6.2, §7. An unknown process that opened the USB node (`lsusb -v`) counts as a second writer if two checks in a row see it |
| No USB permissions | UI: «No access to the interface» and the command `audient-desk udev install` |
| Tray before the panel | The tray registers again |
| Daemon dropped the tray or restarted | The tray subscribes again; a wheel volume step is computed from the daemon's state at the moment of the step |
| Broken file | §5.5 |

### 6.5 Firmware update

- Card control works on firmware from the profile's `tested_firmware`; for the
  iD14 MKII that is 1.1.2, the latest. A card on other firmware works only
  read-only, and the window shows one line «Update the firmware to use the mixer» with an
  Update button.
- On card connect (no more than once per 10 minutes), once a day and on the
  button, the daemon fetches `https://update.audient.com/products.json` (the variable
  `AUDIENT_DESK_FIRMWARE_INDEX` substitutes another URL or file), finds the
  product by the profile's `update_slug` (`id14-mkii`) and compares the versions of its
  releases with the card's bcdDevice. Both index formats: `firmware` (`.bin`, 1.0.x) and
  `firmware-img` (`.img`, 1.1.x). The checksum in the index is the file's MD5.
- A new version is a line «Firmware X is available (you have Y)» with an
  Update button and the change text from the index on the Device page; in the tray menu the same
  line opens the window.
- A version from `tested_firmware` installs the ordinary way. A version newer than the list
  is shown as «available, not yet tested with audient-desk» and installs
  after an explicit warning: with it the daemon works only read-only. A version
  enters `tested_firmware` after its request handlers are compared with the
  verified one.
- Installation happens on an explicit user action and after confirmation: download
  the image, check the checksum from the index, take the payload from the
  `AUDIENT_FIRMWARE` container, put the card into DFU with vendor request
  `0xf2`, flash it with standard DFU 1.1 in 64-byte blocks, read back and
  compare, exit with request `0xf3`, wait for the reconnect, check the new
  version. The flashing is our own, on `nusb`. Restoring the factory image is `0xf1`.
  Procedure: protocol §16.
- A file from disk (`.img` or `.bin`) is checked before the first request to the card:
  container, VID/PID, image tag. A `.bin` carries no version, so the window installs the
  file only after a warning about an unverified version.
- A downloaded file is checked, before the first request to the card, against the MD5 from the index (a release
  without a checksum is not installed) and, for `.img`, against the version it is listed under in the index.
  The index waits up to 8 s for the server's reply, the download up to 60 s.
- Installation runs when one card of this model is connected: the updater finds the
  card by VID/PID, also after its restarts.
- For the duration of the installation the daemon closes the card session, waits until its thread
  releases the interface, and does not open a card with this VID/PID until the installation ends.
  `snd-usb-audio` releases the card on its own: in DFU mode it has no audio
  interfaces. The window, the tray and the CLI see the installation progress (download, DFU entry, write and verify in
  percent, restart). A timeout of any DFU request
  (30 s, as in the manufacturer's app) stops the installation, and the daemon
  sends nothing to the card until the cable is replugged: the card is shown as
  «Interface stopped responding», and closing the message does not clear this. A card
  stopped by a timeout in normal operation does not get an update either.
  A daemon exit during installation is rejected, and stopping the service waits for its
  end: an interrupted write leaves the card in DFU mode.
- A card found in DFU mode with no installation running is shown as
  «Interface is in firmware update mode» with actions: install firmware,
  install from file, restart in normal mode (`0xf3`). Restart
  exists only for a card in DFU mode.
- The card holds two images, factory and updated. An interrupted flashing leaves
  the factory one working; Device offers to repeat the installation from the same
  source (file or index) or to restore the factory image.
- CLI: `firmware check`, `firmware update`, `firmware revert`,
  `firmware restart`.

## 7. Neighbors: ALSA and PipeWire

- The kernel creates ALSA controls on some of the same registers: «Monitor Mix Playback
  Volume» and «ADAT-8 Volume» (bus masters, FU 12), «Input Gain Control» and
  «Phase Inverter Control» (input boost and polarity, FU 11), the clock selector and
  validity. `alsactl restore`, WirePlumber and `alsamixer` write to them.
  The daemon subscribes to events of these controls through libasound. A change of the master,
  boost and polarity controls is shown by the bar «Changed outside audient-desk» in
  place of the status line. Restore writes the model again. Accept reads the shadows
  of these registers — they hold the kernel's last write — and takes the values into the model;
  the Main mix master returns to 0 dB.
- audient-desk installs its own PipeWire configuration: a WirePlumber rule with
  the Pro Audio profile ships in the package, and the daemon writes the named nodes itself to
  `~/.config/pipewire/pipewire.conf.d/50-audient-desk.conf` using names from the
  model — Computer 1–2, 3–4, 5–6 for playback, Mic 1, Mic 2, Mix
  recording for capture. A rename in the UI rewrites this file at once; the node
  gets the new name when PipeWire restarts (Device → Names in the
  system → Restart PipeWire). A live PipeWire node does not change its description, and
  recreating the node moves the apps playing into it to the default output.
  With «Mics only» the daemon mutes the Mix recording node (the node's `mute`); channels 11–12
  of the card then carry the mix they carried before (Main mix if the daemon had not
  written them before): switching to Main would play it into the recording before
  the node is muted. A change that moves recording to «Mics only» goes to
  the card only when PipeWire has muted the node (or there is no node), but no later than
  2 s. A node that appears later (login, PipeWire restart)
  is muted as soon as the PipeWire registry announces it.
- The daemon talks to PipeWire as a libpipewire client, without external programs:
  devices, nodes and links arrive as registry events, mute is set and
  confirmed through the node's `Props`. If PipeWire goes away, the daemon waits and
  reconnects. The node is unmuted again once
  the new mix's routing is already written.
- Through PipeWire the daemon knows which pair is the default output, which app
  plays into which pair and who records from which channels. The diagnostics
  in the window's status line are built on this:
  «sound goes to Computer 3–4, it is in no mix», «Mix recording is recorded by
  Discord — Solo and the mic in Main mix will be heard by the other party».
- The streamer scenario: game and chat to different pairs, each on its own fader.

## 8. Interface

A native desktop window, dark, next to the DMS bar in niri. Default size
1200×760, minimum width 900 (a half-screen window). References: RME TotalMix FX
(pick an output and its mix is on the faders), Focusrite Control 2 (the mix color runs throughout),
UA Console and SSL 360 (a monitor column with a big knob), Logic and Bitwig
(dense strips, meter beside the fader). The look and behavior of the window are set by the
[mockup](https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs#page-dcb81aee8d83).

### 8.1 Window

- **Header:** the model and the device menu (list of cards, Scan again), tabs
  **Mixer / Inputs / Device**, the preset menu (list of presets, Save, Save as…,
  Revert changes `Ctrl+R`, Manage presets…; a «changed» dot), undo and redo.
- **Status line:** driver status, rate and clock, on the right where the
  edited mix is heard («Mix A is heard in Headphones»).
- **Right column** is visible on all tabs: the Outputs, Speakers,
  Headphones and Talkback blocks.

### 8.2 Mixer

The signal reads left to right: inputs → master of the edited mix → outputs.

- **Mix tabs** above the strips: Main mix, Mix A, Mix B. A tab has the letter,
  the name, where the mix goes in words («Headphones», «Speakers +2», «not played»,
  «empty») and a mini bus meter. The selected tab is the edited mix: it is filled
  with the mix color; the same color is on the line above the strips, the marks on the fader caps and
  the frame of the master strip. Strips with a closed send are dimmed. To the right of the tabs,
  a Strips / Matrix switch.
- **Input strips** are grouped: Mics, Digital 1–8, Computer. Digital and
  Computer collapse on a click on the group label into a narrow column with
  mini meters; at 900 px they work as an accordion. A strip: the name and the hardware name,
  pan, input mute (a crossed-out speaker icon, mutes the input in all
  mixes), solo (only on the Main mix tab, absent on others), a vertical
  fader, a meter right against the fader with peak hold, a clip LED, a number in
  a monospace font, at the bottom the letters M/A/B — which mixes the input is sent to; a click on a letter
  makes that mix the edited one. The letter M always means Main mix. Digital 1–8 and
  Computer are stereo pairs by default.
- **Master strip** — one, for the edited mix, to the right of the inputs: the name, icons of the
  outputs that play the mix, a stereo bus meter, a master fader for Mix A and
  Mix B. For Main mix the knobs set the volume: its strip has only the meter and
  the caption «Volume knobs set its level». For an empty mix, under the tabs, the line
  «Mix B is empty: no input is sent to it.» with the button «Copy from Main mix».
- **Outputs** (right column): the rows Headphones, Speakers, Second speakers,
  To the computer, each with a source switch `M A B ▾`. A click on a letter
  changes the source, `▾` opens the row's menu, a click on the name puts the row's mix
  on the faders. Under the name, an LED and the source in words («Mix A», «Mics + Main
  mix») with the mark `quieter` or `knob bypassed`, or the reason for silence
  (`muted`, `Mix B is empty`, `volume −∞`), and a thin meter of the source before the volume
  knob. Rows where the edited mix is heard are highlighted. The row menu
  (`▾`): mixes, the direct sources Computer 1–2 / 3–4 / 5–6, for the headphones also
  «Mix A left, Mix B right» (each mix as a mono sum into its own ear);
  confirmation per §6.2. An output cannot be turned off: the card has no silent code
  (protocol §8). The To the computer row has «Mics only»: channels 11–12
  stay on the previous mix, and the PipeWire node Mix recording is muted (§7).
- **Matrix view**: a table of inputs × mixes with level and pan numbers, input by
  dragging and from the keyboard, the masters of all three mixes.
- Inputs and buses have meters; an output's meter is the meter of the bus or input it
  plays. The meter sits next to the fader and follows its scale (+6…−∞): the
  fader's ticks read on the meter too. Peak hold about 2 s; a click on the clip
  LED resets it.

### 8.3 Speakers, Headphones, Talkback

- The Speakers block: a big knob, Speakers play beside it; the Headphones block: a small
  knob. The mark `knob on the unit` is on the block the knob on the
  unit changed last. Controls that are hardware on the model (iD44 MKII headphones,
  iD44 MKII Dim/Cut/Talkback) are shown as state, without a knob in the window.
  A value set by the app and not confirmed by the hardware is marked «Set
  here · Not confirmed by the unit». Unknown headphone volume: a knob
  without a pointer, «– –» and the lines «Set by the knob on the unit», «Drag the dial
  to set it here».
- The Speakers block has buttons with a lamp: Mute speakers, Quieter with the field «by
  −15 dB», Second speakers with the field «trim −2.0 dB». The fields change by
  dragging and with the wheel.
- Speakers play: Stereo / Mono / Left / Right. The mode acts on the speakers,
  the second speakers and the headphones while they play Main mix; the Headphones row
  then shows `mono`, `left only` or `right only`.
- Quieter and Mute speakers act only on the speakers. The headphones have their own mute:
  the Mute headphones button in the Headphones block.
- Talkback: a hold button «Hold to talk» and a source (any mic input
  or none). Talkback has no separate bus: the source is heard in those mixes
  where its send is open, and while talkback is off it is cut from all mixes;
  recording to the computer is not affected. Talkback, when on, makes the speakers
  quieter, like Quieter, and raises the DIM event flag; the daemon does not count this as
  a change from outside (assumption: from the firmware code, not checked on the card). Under the button: where the source is heard
  («Heard in A · silent until you talk») or «In no mix: nobody hears it»;
  the source's strip is labeled «Talkback».
- This is the only place where output volume changes.

### 8.4 Inputs

The input table: name (it is also the PipeWire node name), type (1 channel / Stereo pair),
Sum to mono, polarity, +10 dB boost or −10 dB pad where the profile provides them,
meter, which apps play or record. Hardware switches (phantom, pad,
HPF) are shown as a note. The rows are grouped: Mic inputs, Digital inputs
(with the mode and signal presence), From the computer. Digital inputs at 88.2/96 kHz show half the
channels (SMUX).

### 8.5 Device

- **Interface:** model, serial number (if the card reports it), firmware
  (version, update availability, Update, Revert to factory firmware),
  function key.
- **Clock:** source (a list from the profile: Internal, Optical 1, the current one
  marked), rate, lock; optical input mode ADAT / S/PDIF. The window shows the source
  and does not switch it: SET `0x28` is not verified on the card (protocol
  §6). The rate is set by the app that plays or records.
- **Driver:** status and version, Log (the unit journal or the autostart file),
  Restart (through systemd if the daemon is a unit), Start at login (`systemctl
  --user enable`; a unit from the system configuration is shown as «set by the
  system configuration»), profile status («Verified on iD14 MKII») and the number of
  settings waiting for verification on the card.
- **Names in the system:** the card's PipeWire profile, the playback and
  capture nodes with the name in the model and the name the node currently runs with,
  the apps on each node, Restart PipeWire when the names differ.
- **Presets:** a list with a «changed» mark, Load, Save as…, Delete, Import…,
  Export….
- **Reset:** «Factory state: mixes, outputs and names are cleared. Volume is
  left alone.» — sends, routing and names return to the state after
  first run; the monitor section (volumes, Mute speakers, Quieter, second
  speakers, headphone mute) stays as is.

### 8.6 Controls

- On the real card the window does not show a control whose change requires
  a code without the `verified` status: talkback, input polarity, the function
  key, the optical mode on the iD14 MKII. What is visible works; the number of settings that
  wait for verification is on Device → Driver. On the simulated card everything is shown.
- Fader: a piecewise scale +6…−∞ with long travel around 0 dB, travel at least 280 px.
  Wheel — 1 dB, with Shift 0.1 dB, with Ctrl 6 dB. Double click — 0 dB,
  Ctrl+click — −∞, a click on the number — text input, arrows when focused.
- Pan is entered as text: `L30`, `C`, `R100`.
- A mix always has a color, a letter and a name. Main mix neutral, Mix A teal, Mix B
  lilac; warnings have their own color.
- Text from 13 px, text contrast 4.5:1, controls 3:1.
- Single-key shortcuts work outside text fields and do not act under
  a sheet: `1`–`3` — the edited mix (Main mix, Mix A, Mix B), `D` —
  Quieter, `M` — Stereo / Mono. Mute speakers and Second speakers — with
  a modifier: `Ctrl+M`, `Ctrl+A`. `Ctrl+Z` / `Ctrl+Shift+Z` — undo and redo, `Ctrl+S` — save the
  preset (your own in place, a built-in one via Save as…), `Ctrl+R` — Revert changes.

### 8.7 Tray and DMS bar

- The tray is a StatusNotifierItem in the daemon process; it is a client of the same socket as
  the window and the CLI. Without a session bus or a tray host the daemon runs without it.
- The tray icon has four states: normal, Quieter or mono mode, Mute
  speakers, card disconnected. The tooltip is the speaker volume and the preset.
- Left click opens the window; the wheel changes the volume of whatever the knob
  changed last, 1 dB per wheel click; small touchpad steps accumulate to a click.
  Middle click — Mute speakers.
- Menu: Open mixer; Mute speakers and Quieter; Headphones play ▸ (mixes, empty ones
  labeled «empty»); Preset ▸; a firmware update line when there is one;
  Quit driver. A preset that needs confirmation (§6.2) the tray does not load; it
  opens the window instead.
- The DMS bar widget is a plugin in `share/audient-desk/dms/audient-desk`. Data comes from
  `audient-desk watch --json`, actions are CLI calls. The bar shows the speaker volume;
  wheel and middle click work as in the tray; a click opens a popover with speaker
  and headphone volume, Quieter, Mute speakers, Headphones play (M / A / B), the preset and
  Open mixer.

### 8.8 First run

1. The card is found.
2. What is connected: speakers, second speakers, headphones, mics with names.
   What is checked determines which outputs and inputs are visible in the window.
3. How to hear yourself — three options: «Own mix in headphones» (the headphones play
   Mix A with the computer and the mic, the mic stays out of the speakers), «Mic
   everywhere» (the mic in Main mix), «Only the computer» (the mic out of Main
   mix, apps record it). If there are speakers, headphones and a mic,
   the first is offered; if headphones and a mic without speakers, the second; otherwise
   the third: a mic in Main mix next to speakers feeds back.
4. Done: a summary of what the card will get, and the button «Write and open the
   mixer». The daemon writes the state; the monitor section stays as on the card:
   volume where the knob is, Mute speakers and Quieter as pressed on the panel.

A repeated wizard (`audient-desk setup` on an already written card) is an ordinary
edit: the difference is written in the safe order, the monitor section stays, an output
that now bypasses the knob is no louder than it was, and the edit can be undone.

### 8.9 Error states

One reason and one action. All but the last cover the window with a sheet
over the mixer; the last takes the place of the status line.

| State | Action |
|---|---|
| Interface not found | Scan again |
| No access to the interface | Copy command (`audient-desk udev install`) |
| Interface is used by BiD (process name and pid) | Quit BiD |
| Interface is in a virtual machine | Scan again |
| Interface stopped responding | the text «replug its USB cable» |
| Profile not verified | Show meters only |
| Profile does not match the device | Show meters only |
| Update the firmware to use the mixer | Update |
| Driver is older than this window | Restart driver |
| Changed outside audient-desk | Restore, Accept |

### 8.10 CLI

- `status [--json]`, `watch`;
- `mixer`;
- `set <path> <value>` — `set mix.a.mic1.level -6`, `set output.phones.source a`;
  a send above +6 dB, a master and a Quieter depth above 0 dB are rejected (as in
  the window): a forgotten minus must not give full volume; `-inf` on
  a send that is off does not touch it: the send stays off with its
  level;
- `volume [speakers|phones] (+1|-1|<dB>)`: `+N`/`-N` is a step, a level
  is written with `dB` (`-30dB`) and no higher than 0 dB; a number without a sign and without `dB`
  is rejected (a forgotten minus would give full volume); a step up from a level
  below −60 dB sets −60 dB. A step (CLI, tray,
  widget, the wheel in the window) is a separate operation that the daemon computes from
  its model at the moment it applies, not from the client's copy, which may have
  fallen behind the knob. Headphone volume after a knob turn or after
  a reconnect is unknown, monitor volume until it is read after
  connect; the step then goes from −∞: a jump from the old value could
  be tens of dB;
- `cut|dim|alt toggle|on|off`;
- `preset list|load|save|delete|export|import`: `export NAME` prints the preset
  as TOML, `import FILE` adds a preset from a file; `load --yes` confirms
  an output bypassing the knob (§6.2);
- `reset` — the state after first run, volume is not touched;
- `undo`, `redo`;
- `setup` — first run without the window: `--speakers`, `--second-speakers`,
  `--headphones`, `--mic mic1=Name`, `--hear own-mix|mic-everywhere|only-computer`;
- `restore`, `accept` — the answer to «Changed outside audient-desk»;
- `quit` — stop the daemon;
- `firmware check` — what the index offers;
  `firmware update [--version V | --file PATH] [--untested] --yes` — installs
  the newest verified version, the given version or a file, and prints the progress;
  `firmware revert --yes` — the factory image; `firmware restart --yes` — take
  the card out of update mode. Without `--yes` the command only says what it will do;
- `udev install` — installs the udev rule on systems without the NixOS module;
- `lab …` — §9.

For keys in niri: `audient-desk volume -1`, `audient-desk cut toggle`.

## 9. Protocol verification

- **`audient-desk lab`** — verification subcommands: `probe` (reads along the safe
  list), writing one code, the closed loop. `lab` sends only requests from the
  safe list. Writing an unverified code is confirmed in the terminal.
- **The closed loop:** a tone of a given level into Computer n through the card's raw PipeWire
  node (`alsa_output.hw_iD14_0`, 6 channels), recording all 12 channels from
  `alsa_input.hw_iD14_0`; the source of record channel 11 is switched to the code under test,
  the tone level is measured with a Goertzel filter. This verifies the matrix, routing
  codes, masters, the monitor section and the meters without cables and without changing
  the PipeWire profile (protocol §13).
- **Loopback cable:** a cable from Line out or Phones to inputs 1–2 — headphone volume and
  mute.
- **usbmon** with the official app in a Windows VM — checking the app's
  requests.
- The result is written to the profile: `verified = { date, method }`.
- The card stopped responding — replug the cable; `lab` says so before
  the first write.

## 10. Installation

The package holds: the binary, a `uaccess` udev rule for vendor 2708, a user
systemd unit, a desktop file, icons with the four tray states, a WirePlumber
rule with the Pro Audio profile, the DMS bar plugin. The daemon writes the
PipeWire node config (§7).

It builds with plain `cargo` on any distribution; Nix is one of the ways to
deploy it, not a requirement.

- **Any distribution:** `just install` builds the release binary and puts the
  package in `~/.local` and `~/.config` for the current user;
  `just uninstall` removes it. The udev rule needs root:
  `sudo audient-desk udev install`.
- **Nix:** `nix build` gives the package with the window's libraries on its
  rpath. The NixOS module (`nixosModules.default`,
  `programs.audient-desk.enable`) enables the package, the udev rule, the
  unit started with the graphical session and the WirePlumber rule. The
  home-manager module (`homeManagerModules.default`) installs the package,
  the unit and the WirePlumber rule, and with `programs.audient-desk.dms` the
  DMS bar plugin in `~/.config/DankMaterialShell/plugins/audient-desk`; the
  udev rule is out of its reach, `audient-desk udev install` prints it. On
  the owner's machine it replaces the `audient` module with BiD.

## 11. Development

Everything is built and tested on the simulated card behind the transport trait.
`AUDIENT_DESK_SIM=1 audient-desk daemon` starts the daemon on the simulated card with
its own socket and state directory in a temporary folder; the window and the CLI with the same
variable talk to it, and nobody touches the real card. A window screenshot without
a display: `cargo run --example shot -- out.png <page>`.

Only codes with the `verified` status in the profile are written to the real card.
The status of each code is in the protocol tables (§5–§12) and in the profile.

## 12. Open questions

Resolved by a person at the card; details and methods are in protocol §13 and §17.

1. **Headphone volume after a knob turn:** does the card report it. The
   assumption in §6.3 depends on the answer.
2. **Headphone volume and mute by ear** (FU 0x0a): needs a loopback cable.
3. **Unit events** (XU 0x3e) and reading the monitor section buttons after
   a press on the unit.
4. **Talkback:** by the firmware code this is a gate on the source input, not a bus
   (`plans/unverified-codes.md` §3). Check: a source with a send in Mix A
   drops out of the mix while talkback is off and comes back when it is on.
5. **Function key:** assign a mode and press the key on the unit.
6. **Input polarity, digital inputs, optical mode:** feed a signal to an
   input, an optical source to the optical input.
7. **What the outputs play after power-on** before the daemon's first write:
   power the card off and on.
8. **Mixer weights after a rate change:** change the rate in the app
   that plays, and compare the sound.
9. **The reply to an unrecognized request** (STALL or empty): a request outside the
   safe list, forbidden to the agent; it does not stop the card (protocol
   §3).
10. **Does a USB reset cure the hang from a zero-length reply:** the request hangs
    the card; if a reset does not cure it, the cable must be replugged.
11. **Firmware update on the card:** revert to the factory image → update
    to 1.1.2; flashing 1.1.0 → update to 1.1.2; re-flashing 1.1.2.
