# audient-desk — spec

Related documents:

- [`protocol-id14mk2.md`](protocol-id14mk2.md) — the iD14 MKII protocol: the app,
  the firmware, tests on the card, the verification status of each code;
- [`profiles.md`](profiles.md) — the profile schema and the profiles of the iD14 MKII,
  iD4 MKII and iD44 MKII;
- window mockup: https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs.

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
   model's profile every code has a verification status — a test on the card
   or proof from the firmware and app code — and a value range; the daemon
   writes only verified codes, inside their range.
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
| Listen mode | Main mix check: Stereo / Mono / Mono left / Mono right / Difference | `listen` | mono, mono mode, Mono + Polarity |
| Mix solo | Solo on the Mix A / Mix B master | `solo` | cue solo |
| Clock | Preferred clock: Internal / Optical 1 | `clock` | clock selector |
| Saved setup | preset | `preset` | |
| Background process | driver | `daemon` | |

## 4. Features

The registers and the verification status of each code are in `protocol-id14mk2.md`.

Everything the official Audient iD app offers for the iD14 MKII is here and is
no worse; where audient-desk goes further (the matrix view, any Computer pair
on any output, undo, built-in presets, the knob-bypass guard, the CLI, the
tray), it stays.

| Feature | Where in the UI | Protocol |
|---|---|---|
| Input sends to three mixes: level, pan | Mixer, input strips | matrix 0x3c |
| Channel Mute; Solo in Main mix, additive or exclusive | Mixer, input strips | daemon model → matrix |
| Stereo pair, Sum to mono | Inputs | daemon model → matrix |
| Mix A / Mix B master | Mixer, master strips | FU 0x0c CS 2 CN 3..6 |
| Solo of Mix A or Mix B on the speakers and headphones | Mixer, master strip | XU 0x36 CS 0x15 |
| Which mix each output plays; a source per side | Mixer, Outputs | XU 0x33 CS 6 |
| What apps record | Mixer, To the computer row; Inputs; tray | XU 0x34 CS 6 |
| Speaker volume | Speakers, tray | XU 0x36 CS 0x12 |
| Headphone volume | Headphones, tray | FU 0x0a CS 2 CN 5/6 |
| Quieter and its depth | Speakers, tray | XU 0x36 CS 5, CS 6 |
| Mute speakers, headphone mute | Speakers, Headphones, tray | XU 0x36 CS 4; FU 0x0a CS 1 CN 5/6 |
| Second speakers and alt trim | Speakers | XU 0x36 CS 0x0c, CS 0x17 |
| Main mix check: Stereo / Mono / Mono left / Mono right / Difference | Main mix check | XU 0x36 CS 0 (mono), CS 1 (both / left / right), CS 3 (Mono + Polarity) |
| Talkback: a source and a latching button | Talkback | XU 0x36 CS 8 (matrix row code or none), CS 7 |
| The unit's function key | Device | XU 0x36 CS 0x10, CN = key number |
| Input polarity | Inputs | FU 0x0b CS 0x0d |
| Input +10 dB boost, −10 dB pad where present | Inputs | FU 0x0b CS 0x0b |
| Optical input mode ADAT / S/PDIF | Device | IT1 CS 0 |
| Preferred clock with automatic fallback, rate, lock | Device, tray | clock selector 0x28 CS 1; clock units 0x29, 0x2c |
| Input and bus meters (16 and 6 on the iD14 MKII), peak, latched clip | Mixer | GET_MEM 0x03 on 0x3c |
| The unit's knob and buttons are reflected in the window | everywhere | event flags XU 0x3e CS 6 |
| Presets, undo, history | header, tray, CLI | daemon model |
| Channel names in the system | Inputs | PipeWire config, §7 |
| Which app plays where and what it records | Mixer, Inputs | PipeWire, §7 |
| Several cards at once | header, `--device` | §5.4 |
| Checking for and installing firmware updates | Device, tray, CLI | `update.audient.com/products.json`, DFU, §6.5 |

What the Windows app has and audient-desk leaves out, because it belongs to
Windows or to Audient's service: the ASIO buffer size and the driver's sample
rate menu (on Linux the app that plays sets the rate, and PipeWire the
buffer), the external talkback device (any app can play into a Computer
pair, and a Computer channel can be the talkback source), product
registration, the app's own update feed, the classic UI, the app's network
(OSC) node, and its screen-reader announcements (iced 0.14 has no
accessibility tree).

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
  section, the talkback source, the function key, input boost and polarity,
  the optical mode, the preferred clock, names.
- Preset — `~/.config/audient-desk/presets/<model>/<name>.toml`. It holds at
  least what a preset of the official app holds:
  - the mixer: sends, pans, pairs, Sum to mono, mute and solo, mix masters,
    output and record routing, names of inputs, pairs and mixes, input boost
    and polarity;
  - the monitor section: Mute speakers, Quieter and its depth, Second speakers
    and trim, Speakers play (Stereo or one of the mono modes), headphone mute,
    the talkback source, the function key;
  - the device: the optical mode and the preferred clock.

  Never in a preset: speaker and headphone volume (they belong to the knob),
  talkback on, Difference and mix solo (they last until switched off), and the
  sample rate (on Linux the app that plays sets it).
  Loading writes what the preset holds, in the safe order of §6.2; a part the
  file does not hold stays as it was. Built-in presets — Everyday, Own
  headphone mix, Call — hold the mixer part only; a changed built-in preset is
  saved through «Save as». Import and export as a file.
- The «preset changed» mark is computed over the mixer part of the preset: a
  press of Quieter or Mute speakers does not light it.
- The window's layout — `~/.config/audient-desk/window.toml`:
  `side_width`, the right column's width, written when its edge is let go.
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
  [−128, 0] dB, sends in [−128, +6] dB, alt trim in [−12, +6] dB (the card
  does not apply more), and channels, selectors and switch values within the
  profile's safe list (protocol §3). Several values are array indices in the
  firmware with no check: the transport refuses any value outside the list.
- Main mix has no master: the Main left bus has none in the firmware, and FU
  0x0c CN 2 scales only the right one (protocol §9). The daemon keeps CN 1 and
  CN 2 at 0 dB and never writes them with anything else.
- FU 0x0a CN 1..4 are never written: CN 1/2 are a second door to the monitor
  level and Mute speakers that bypasses the card's own state (protocol §9).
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
  also requires confirmation: there is nothing to lower the pair with. So
  does a preset that turns Mute speakers off while it is on: the official app
  un-mutes silently, here the speakers stay muted until the user confirms.
  The two dialogs: «<preset> makes <output> bypass the volume knob» (Cancel,
  Load preset) and «<preset> turns Mute speakers off» (Cancel, Load, keep
  muted — everything but Mute speakers —, Load and un-mute).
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
  state: Mute speakers, Quieter and headphone Mute that were switched while
  another program owned the card or the daemon was not running are taken into the model,
  and so are Second speakers and Speakers play: these registers read what the
  card applies (protocol §4). For Quieter depth and second-speaker trim
  it takes the deeper of the saved and the read value if routing
  is not in its power-on order (then these are factory values;
  the official app always writes routing, but may leave the masters at `0x8000` after
  power-on, and the kernel may shift them). The monitor
  volume from this read it takes as is.
  Difference, mix solo and talkback on are not saved: on connect they are
  read from the card like the buttons, and a full write after power loss sets
  them off.
  Polarity is written before mono and talkback before Quieter: turning either
  off restores mono or DIM as it was before it (protocol §9), and the model
  has the last word.
- The talkback source and the function key cannot be read: the daemon writes
  them on every full write. A source of Computer 1 is written as «none» and,
  50 ms later, as the source: after power-on the card skips a first write of
  that code (protocol §9). The source is one of the profile's inputs or none;
  talkback on is 0 or 1; the function key is one of the profile's modes.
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
  register has not been collected yet (own flags are collected inside a batch and 50 ms after
  it: the card raises a flag at its next 40 ms apply tick, protocol §11) or, for headphone volume, within 500 ms after a write that
  gave no flag, collapses with it and is not seen: there is one flag per register, and the daemon does not re-read the value on it.
  The 5 s re-read will fix the monitor volume, headphone Mute and the buttons;
  headphone volume stays invisible until its next write or
  a noticed turn. A read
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
  wins. The card raises the flag of an own write at its next apply tick, up to
  40 ms after the SET (protocol §11): an own write of a button register that
  gave no flag within 50 ms clears nothing more. The 500 ms window in which a
  headphone volume flag counts as own is measured from the end of the batch; while the batch runs, its writes
  do not age. The power-on pattern while the «Changed outside» bar is shown is not power
  loss: such a read is ordinary.
  Every 5 s the clock and the monitor section are re-read: all of it reads
  what the card applies, except the talkback source and the function key,
  which only the daemon knows (protocol §4). The card applies a write up to
  40 ms after the SET, so a button register read within 50 ms of the daemon's
  own write of it is not accepted. They are also
  read once when the card connects. Until first run is complete, the card
  has nothing from the daemon, and first run takes these values; until they are
  read, first run is rejected with a request to retry. After first
  run, what §6.2 describes is taken from this read.
- The read table is protocol §4. A value is shown with the precision with which
  it reads.
- The truth reads back for the monitor level (`0x36` CS `0x12`), Quieter depth, alt
  trim, output mute (FU 0x0a CS 1), the buttons (Mute speakers, Quieter,
  Second speakers, mono, Difference, talkback on), the mono mode and mix solo.
  Talkback on reads back like the other buttons (**assumption**: the firmware
  code says so, one read on the card returned 0 after a write of 1; protocol
  §17). If the card does read 0, the Talk button goes off at the next
  re-read.
  Routing, the matrix, bus masters and
  headphone volume read back the host's last write; their
  state is known to the daemon. The talkback source and the function key are
  never read.
- Headphone volume after a knob turn (firmware code, protocol §4): the card
  never reports the value. The daemon gets an event, the value stays as it was and is marked
  «changed on the knob». The `knob` mark is on the
  control the knob changed last. The window then shows «?» instead of a number at the headphone
  knob, and a step or drag starts from −∞, as in the CLI;
  after a daemon restart the same («not known»). A write of headphone volume
  from the window undoes the knob's turn: that is the user's choice.
- Flags that are not a change from outside: Quieter raised by talkback going
  on or off; mono raised by Difference; the flag of the function key's mode
  after the daemon's own write, which is never re-read (protocol §3); the
  function key's state flag (`ff 00 00 ff`), after which the daemon keeps
  polling. A press of the function key on the unit arrives as the flag of the
  register it toggles and is taken like any other press.
- Meters: every read clears the card's peak and clip, so the daemon is their
  only reader. It keeps a clip it has seen until the user clears it (§8.2).

### 6.4 Failures

| Situation | What the daemon does |
|---|---|
| Card disconnected | Aborts the current write; on return writes the state per §6.2 |
| Card appeared | Reads the unit's buttons (§6.2) and waits until `snd-usb-audio` creates the ALSA controls, then writes. Until this write, changes from any client (except turning on Mute speakers, Quieter and headphone Mute, which go out with the write), a repeated first run included, are rejected with a request to retry; after 5 s of waiting the card is shown to subscribers as «waiting for the kernel's sound card». What is read during this time is not accepted (it may be factory values) and is re-read after the write — except the monitor volume: it reads the truth, and a volume step goes from it (§8.10, `volume`) |
| Sleep and power loss | Every 2 s and before each re-read of the monitor section, checks the power-on pattern: output routing in order or all bus masters at `0x8000`. One half is enough: a daemon write between the power loss and the check breaks the other, and the daemon itself creates neither (it keeps the Main master at 0 dB). A match means the card lost power: the daemon writes the state again and counts speakers and headphones at −128 dB until the next read. This catches both sleep and a power drop without a new bus address. If the pattern remains after the rewrite too, the daemon writes again only after the pattern disappears at least once. While the «Changed outside» bar is shown (the kernel mixer may have lowered the masters) the pattern does not count |
| Rate change | The card keeps its state, headphone volume included; the rate and the clock in use are shown in the status line; the clock rule is applied again (§6.6) |
| Optical input lost or at another rate while it is the clock | Selects Internal at once and says why (§6.6) |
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

### 6.6 Clock and optical input

- **Preferred clock**: Internal or Optical 1, kept in the device state and in
  presets. The daemon writes the clock selector (`0x28` CS 1) itself, with
  only two values, by this rule (protocol §6):
  - Optical is selected only while the optical input is valid (`0x2c` CS 2)
    **and** its rate equals the interface's rate (`0x2c` CS 1 = `0x29` CS 1);
  - otherwise Internal is selected;
  - while Optical is selected, every event of the optical clock is checked at
    once: when validity drops or the rates differ, Internal is written ahead
    of everything queued.
- The rule runs on connect, on a change of the preference, on every event of
  the optical clock, the selector and the rate, and with the 5 s re-read. With
  the preference on Optical the daemon returns to it by itself when the input
  is valid again at the right rate.
- The selector read from the card is the last value written, not the clock in
  use (protocol §6). The clock shown is computed: Optical when the selector is
  Optical and the input is valid, otherwise Internal.
- Messages, the same two as the official app: «Clock Source Invalid — no
  valid digital input. Check the cable and the optical input mode» when the
  preference is Optical and the input is not valid; «Mismatched Sample Rates
  — the optical input runs at 44.1 kHz, the interface at 48 kHz» when it is
  valid at another rate. Where the line is short (the status line at 900 px)
  they shorten to «Clock Source Invalid — no valid digital input» and
  «Mismatched Sample Rates — optical 44.1 kHz ≠ 48 kHz».
- The kernel's control «Clock Source» writes the same register. A write by
  another program arrives as an event, and the rule is applied again.
- **Optical mode** (ADAT / S/PDIF) is written only while the selector is
  Internal. With Optical selected the daemon first selects Internal, then
  writes the mode; the rule returns to Optical when the input locks again.
  The digital inputs are silent for a moment after the change.
- The sample rate is set by the app that plays or records; the daemon never
  writes it.
- A talkback source on a digital input that the mode or the rate has removed
  (inputs 3–8 in S/PDIF, 5–8 at 88.2/96 kHz) is set to none, and the Talkback
  block says so.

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
  gets the new name when PipeWire next starts, usually at login. A live PipeWire node
  does not change its description, and recreating the node moves the apps playing into
  it to the default output, so the daemon never restarts PipeWire on its own: Device →
  Names in the system offers Restart PipeWire, which cuts all sound for a moment and
  shows systemctl's error if the restart fails.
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
[mockup](https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs), a claude.ai
artifact with the pages Main, Main900, Matrix, Inputs, Device, Menus,
OutputSource, ChangedOutside, Error, ErrorStates, FirstRun1–4 and Tray. The
reasons behind its layout are in §8.11.

### 8.1 Window

- **Header:** the model and the device menu (list of cards, Scan again), tabs
  **Mixer / Inputs / Device**, the preset menu (list of presets, Save, Save as…,
  Revert changes `Ctrl+R`, Manage presets…; a «changed» dot), undo and redo.
- **Status line:** driver status, rate and the clock in use, on the right where the
  edited mix is heard («Mix A is heard in Headphones»). A clock message of
  §6.6 takes the place of the clock.
- **Right column** is visible on all tabs: the Outputs, Speakers,
  Headphones and Talkback blocks. Its left edge drags it wider, from 300 to
  560 px while the pages keep 600 px; a double click returns it to 300. The
  pages take the narrow layout when the room left of the column is less than
  780 px.
- The window's Wayland app id and X11 class are `audient-desk`, the basename of
  the desktop file, so a panel shows the app's icon and name.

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
  mixes), solo (only on the Main mix tab, absent on others; solos add up,
  and Ctrl+click leaves only that strip soloed), a vertical
  fader, a meter right against the fader with peak hold, a clip LED, a number in
  a monospace font, at the bottom the letters M/A/B — which mixes the input is sent to; a click on a letter
  makes that mix the edited one. The letter M always means Main mix. Digital 1–8 and
  Computer are stereo pairs by default.
- **Master strip** — one, for the edited mix, to the right of the inputs: the name, icons of the
  outputs that play the mix, a stereo bus meter, a master fader and a Solo
  button for Mix A and Mix B. While a mix is soloed, the speakers, the second
  speakers and the headphones play it wherever they play Main mix, after the
  volume knob and the listen mode as before; their Outputs rows say «Mix A (solo)». One mix is
  soloed at a time, and turning it on clears the input solos. For Main mix the knobs set the volume: its strip has only the meter and
  the caption «Volume knobs set its level». For an empty mix, under the tabs, the line
  «Mix B is empty: no input is sent to it.» with the button «Copy from Main mix».
- **Outputs** (right column): the rows Headphones, Speakers, Second speakers,
  To the computer, each with a source switch `M A B ▾`. A click on a letter
  changes the source, `▾` opens the row's menu, a click on the name puts the row's mix
  on the faders. A row is 50 px: the name with the switch at its right; under
  them, the full row width, an LED and the source in words («Mix A», «Mics + Main
  mix», «Mix A / Computer 3» for a source per side, left / right) with its marks
  joined by « · » (`quieter`, `knob bypassed`, `(solo)`, the Speakers play mark
  such as `mono, left ear`), or the reason for silence instead of the source
  (`muted`, `Mix B is empty`, `Mix B master −∞`, `volume −∞`, `off`); last, a thin
  meter of the source before the volume knob. An output that bypasses the knob
  never shows `muted`, `off` or `quieter`. Rows where the edited mix is heard are highlighted. The row menu
  (`▾`): mixes, the direct sources Computer 1–2 / 3–4 / 5–6, and «Left and
  right separately»: each side of the output takes its own source — Main mix
  (that side of the output's own feed), Mix A or Mix B as a mono sum, or one
  Computer channel; «Mix A left, Mix B right» is its ready-made case. A side
  that is not Main mix bypasses the knob:
  confirmation per §6.2. An output cannot be turned off: the card has no silent code
  (protocol §8). The To the computer row offers the mixes, the Computer pairs
  and «Mics only»: channels 11–12
  stay on the previous mix, and the PipeWire node Mix recording is muted (§7).
- **Matrix view**: a table of inputs × mixes with level and pan numbers, input by
  dragging and from the keyboard, the masters of all three mixes.
- Inputs and buses have meters; an output's meter is the meter of the bus or input it
  plays. The meter sits next to the fader and follows its scale (+6…−∞): the
  fader's ticks read on the meter too. The input meter is taken after boost
  and polarity. A level rises at once and falls at 24 dB/s, drawn every
  frame between the 20 Hz reads; the peak holds about 2 s, then falls the
  same way. A clip LED stays lit until a click; a
  click on any clip LED clears them all.

### 8.3 Speakers, Headphones, Talkback

- The right column's blocks, top to bottom: Outputs, Main mix check,
  Speakers, Headphones, Talkback. The Speakers block: a big knob with Mute
  speakers beside it; the Headphones block: a small knob with Mute headphones
  beside it. The mark `knob on the unit` is on the block the knob on the
  unit changed last. Controls that are hardware on the model (iD44 MKII headphones,
  iD44 MKII Dim/Cut/Talkback) are shown as state, without a knob in the window.
  A value set by the app and not confirmed by the hardware is marked «Set
  here · Not confirmed by the unit». Unknown headphone volume: a knob
  without a pointer, «– –» and the lines «Set by the knob on the unit», «Drag the dial
  to set it here».
- The Speakers block has buttons with a lamp: Mute speakers, Quieter with the field «by
  −15 dB», Second speakers with the field «trim −2.0 dB». The fields change by
  dragging and with the wheel.
- Main mix check: Stereo / Mono / Difference over Mono left / Mono right, in a
  block of its own, because it acts on every output that plays Main mix, not on
  the speakers alone; its head says where it acts now («in Speakers,
  Headphones», «not played»). Mono
  is the sum of left and right on both sides; Mono left and Mono right put
  that sum on one side and silence the other, to check mono on a single
  speaker; Difference plays left minus right on both sides (the official
  app's «Mono + Polarity»). The mode acts on the speakers,
  the second speakers and the headphones while they play Main mix; the Outputs rows of
  those that play Main mix then show `mono`, `mono, left ear`, `mono, right ear` or `difference`.
- Quieter and Mute speakers act only on the speakers. The headphones have their own mute:
  the Mute headphones button in the Headphones block.
- Talkback: a latching button «Talk» and a source: any input of the mixer —
  a mic, a digital input, a Computer channel — or none. Talkback has no bus
  and no level of its own. It is a gate on the source: while talkback is off,
  the source is cut from all mixes; while it is on, the source is heard in
  the mixes where its send is open. Recording of a mic or digital source is
  not affected; a Computer channel as the source is also silent in a
  recording routed straight to it. Talkback, when on, turns Quieter on, and
  Quieter returns to what it was when talkback goes off; the Quieter button
  then reads «on by talkback», and the daemon does not count this as a change
  from outside. Under the button: where the source is heard
  («Heard in A · silent until you talk», «Heard in A» while on) or «In no
  mix: nobody hears it»; with no source, «No source: nothing to talk into»
  and Talk is unavailable; a source the optical mode or the rate removed
  reads «No Digital 3 in S/PDIF: source set to none»;
  the source's strip is labeled «Talkback», and its meter keeps showing the
  signal while the gate is closed. With a Computer channel as the source,
  whatever plays into it is the talkback.
- This is the only place where output volume changes.

### 8.4 Inputs

The input table: name (it is also the PipeWire node name; a typed name is kept on Enter
and when the field is left for another tab, mix or field, Esc drops it), type (1 channel / Stereo pair),
Sum to mono, polarity, +10 dB boost or −10 dB pad where the profile provides them,
meter, which apps play or record. Hardware switches (phantom, pad,
HPF) are shown as a note. The rows are grouped: Mic inputs, Digital inputs
(with the mode and signal presence), From the computer. Digital inputs at 88.2/96 kHz show half the
channels (SMUX). In S/PDIF mode digital inputs 1–2 are labeled S/PDIF L and R,
and 3–8 are shown as absent. Polarity exists on the mics and the digital
inputs. The +10 dB boost is digital and does not clip softly: a signal that
would pass full scale wraps around (protocol §5), and the row says so.

### 8.5 Device

- **Interface:** model, serial number (if the card reports it), firmware
  (version, update availability, Update, Revert to factory firmware),
  function key: Scroll, Mono, Difference, Quieter, Talkback, Second speakers.
  The key toggles its target on the unit, and the window follows.
- **Clock:** preferred clock (a list from the profile: Internal, Optical 1),
  the clock in use, rate, lock, and the message of §6.6 when the preferred
  clock cannot be used; optical input mode ADAT / S/PDIF. The rate is set by
  the app that plays or records.
- **Driver:** status and version, Log (the unit journal or the autostart file,
  the last 300 lines as `12-06 16:55:50  text`, selectable, with Copy all),
  Restart (through systemd if the daemon is a unit), Start at login (`systemctl
  --user enable`; a unit from the system configuration is shown as «set by the
  system configuration»), profile status («Verified on iD14 MKII») and the number of
  settings waiting for verification on the card.
- **Names in the system:** the card's PipeWire profile, the playback and
  capture nodes with the name in the model and the apps on each node. A node that
  still runs with its old name shows it («was "Computer 3–4"»), and one line under
  the nodes says the new names apply when PipeWire next starts, usually at login,
  with Restart PipeWire beside it.
- **Presets:** a list with a «changed» mark, Load, Save as…, Delete, Import…,
  Export…. A preset's row says what it holds beyond the mixer: monitor
  section, function key, optical mode, preferred clock.
- **Reset:** «Factory state: mixes, outputs and names are cleared. Volume is
  left alone.» — sends, routing and names return to the state after
  first run; the monitor section (volumes, Mute speakers, Quieter, second
  speakers, headphone mute) stays as is.

### 8.6 Controls

- On the real card the window does not show a control whose change requires
  a code without the `verified` status. What is visible works; the number of settings that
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
  preset (your own in place, a built-in one via Save as…), `Ctrl+O` — the preset
  menu, `Ctrl+R` — Revert changes, `Ctrl+W` and `Ctrl+Q` — close the window
  (the driver keeps running).

### 8.7 Tray and DMS bar

- The tray is a StatusNotifierItem in the daemon process; it is a client of the same socket as
  the window and the CLI. Without a session bus or a tray host the daemon runs without it.
- The tray icon has four states: normal, Quieter or mono mode, Mute
  speakers, card disconnected. The tooltip is the speaker volume and the preset.
- Left click opens the window; the wheel changes the volume of whatever the knob
  changed last, 1 dB per wheel click; small touchpad steps accumulate to a click.
  Middle click — Mute speakers.
- Menu: Open mixer; Mute speakers and Quieter; Headphones play ▸ (mixes, empty ones
  labeled «empty»); Apps record ▸ (the mixes, the Computer pairs, Mics only);
  Clock ▸ (Internal, Optical 1); Preset ▸; a firmware update line when there is one;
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
- `cut|dim|alt|talkback toggle|on|off`;
- `set monitor.talkback_source mic1|digi3|computer5|none`,
  `set monitor.listen stereo|mono|left|right|difference`,
  `set mix.a.solo on|off`, `set input.mic1.solo only`,
  `set output.phones.source a+b` (left + right; a side is `main`, a mix or
  one Computer channel), `set device.function_key scroll|mono|difference|quieter|talkback|second_speakers`,
  `set device.optical adat|spdif`, `set clock.preferred internal|optical1`;
- `clips clear`;
- `preset list|load|save|delete|export|import`: `export NAME` prints the preset
  as TOML, `import FILE` adds a preset from a file; `load --yes` confirms
  an output bypassing the knob and un-muting the speakers (§6.2), `load
  --keep-muted` loads a preset that un-mutes them and keeps them muted;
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

### 8.11 Why the window is laid out this way

What comparable mixers do:

- **Focusrite Control 2:** a row Mix A…F above the faders, below it a line
  "Routed to → Output 1–2"; routing is an Output / Source list with a source
  dropdown per output; the monitor panel is visible on every tab.
- **MOTU CueMix 5:** a tab per mix; one master, that of the current mix,
  pinned on the right.
- **RME TotalMix FX:** select an output and the faders show its submix;
  Control Room has Dim, Speaker B, Mono, Talkback, the Dim depth as a number.
- **Audient iD:** a Master Mix / Cue A / Cue B list in the master section;
  routing is a separate outputs × sources matrix; the headphone knob is not
  shown.
- **UA Console, SSL 360:** a monitor column with the knob, ALT, MONO, MUTE,
  DIM with its depth and the ALT trim next to them. SSL labels the headphone
  fader "up to the physical knob": an unreadable knob is not drawn as a value.
- **X32-Edit (Sends on Fader):** select a bus and the faders take its color.

In common: the mix choice sits above the faders or next to them, never after
them; one master is shown, that of the selected mix; an output has one
source, chosen from an explicit list; the monitor buttons are a permanent
block by the knob with depth and trim nearby; an unreadable knob is not drawn
as a knob with a value.

What follows from it here:

1. **The mix is chosen with tabs above the strips**, and a tab says where the
   mix goes in words: the user thinks "what is in my ears", not "Mix A". The
   selected tab's color becomes a line above the whole desk; everything under
   it belongs to that mix.
2. **One master, that of the edited mix**, in a frame of the mix color, so the
   signal reads inputs → master → Outputs. Three masters side by side made the
   link between a master and the faders rest on a thin line, and at 900 px
   they ate the width.
3. **An Outputs row is "output — what plays"**: the source or the reason for
   silence in words, and a `M A B ▾` switch made of real buttons. Hardware
   names live in the menu and on the Device tab.
4. **The right column is split by what a control acts on**: Main mix check,
   Speakers, Headphones, Talkback. The mono check sits apart from the
   speakers because it acts on the headphones too. Buttons have a lamp, numbers are fields with a label
   and a unit; Quieter and Mute speakers do not sit under the headphone knob,
   because they do not act on the headphones.
5. **Unknown headphone volume is shown as unknown**: a knob without a
   pointer, and a line that says why and what dragging will do.
6. **The letter M means only Main mix.** Input mute is an icon. Solo exists
   only where it works, on the Main mix tab.
7. **Every output has a meter** of its source before the volume knob: it shows
   not only that the output is routed but whether there is signal.
8. **`M` toggles Stereo / Mono**: the mono check is the most frequent one.
9. **Talkback says where it is heard**, because it has no bus of its own.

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
- **Loopback cable:** a cable from Line out or Phones to inputs 1–2 — what
  sits after the output routing.
- **Firmware code:** the request's path read in the firmware listing from the
  USB handler to the sample, together with the app code that sends it
  (protocol §13). It permits a write without a card test, for the values the
  proof covers.
- **usbmon** with the official app in a Windows VM — checking the app's
  requests.
- The result is written to the profile: `verified = { date, method }`, with
  `method = "firmware"` for a proof from the code.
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

Only codes with the `verified` status in the profile are written to the real card,
and only values inside the code's range.
The status of each code is in the protocol tables (§5–§12) and in the profile.

## 12. Open questions

The firmware and app code settled the rest. These need the
card, most of them with the owner at it; the exact tests are in protocol §17.

1. **Talkback on reads 0** after a write on the card; by the firmware code it
   reads 1 one apply tick later. The assumption in §6.3 depends on the answer.
2. **The talkback gate by ear:** the source drops out of a mix while talkback
   is off.
3. **Main right master and the mono modes:** the firmware code against two
   earlier loop notes that probed one side.
4. **The clock switch** to Optical and back, with a source.
5. **Digital inputs:** channel order, S/PDIF on inputs 1–2, input polarity
   with a signal.
6. **Cold power-on** is silent and plays the factory patch; **a rate change**
   keeps the state.
7. **Flag latency** and the bytes of the empty event reply.
8. **The knob and the unit's buttons:** flags and the headphone volume read.
9. **The ~1 s meter hold**, which is not in the firmware.
10. **The headphone DAC** by a loopback cable.
11. **Firmware update on the card:** exit after flashing, the duration of the
    first block.
