# Device profiles

A profile is one model of card as data: a TOML file in `src/profile/`, built
into the binary and parsed once at start. It is the only place that knows the
card's unit numbers, registers, routing codes, the requests that are safe to
send and which codes are verified. The build holds one profile,
[`src/profile/id14mk2.toml`](../src/profile/id14mk2.toml); it is the
normative example, and every TOML block below is an excerpt of it.

Where the numbers come from is in
[`protocol-id14mk2.md`](protocol-id14mk2.md); what the product does with a
profile is in [`spec.md`](spec.md) §5.4.

## 1. What a profile decides

- **Which card it is for**: a card is matched by its USB vendor and product
  id. A card with no profile is not recognized.
- **What the desk has**: inputs, stereo pairs, mixes, outputs, the function
  key, the clock sources. The window and the CLI take their strips, rows and
  keys from here.
- **What goes on the wire.** Every request passes three checks in the
  transport, in this order, and one that fails is not sent:
  1. it is on the profile's **safe list** (`[safe]`): direction, unit, CS, CN,
     exact wLength and, for a SET, the value;
  2. a SET is on a register the profile models, and that register is
     **verified** (§2);
  3. for a routing register the code written is itself verified, and a
     register verified for one value only (Main's master at 0 dB) carries that
     value.

  A register's own range (`enc`) is never wider than its safe row: the
  profile is refused otherwise (§4).
- **Whether the card is written at all.** The firmware version must be in
  `device.tested_firmware` and the units in `[entities]` must match the
  card's descriptor. Otherwise the card is read-only: only the meters are
  read, and those only when `safe.firmware` names the running firmware
  (spec §5.4).

The simulated card takes every register the profile models, verified or not.
`lab write` and `lab loop` can send one unverified write after a confirmation
in the terminal; the clock selector, the clock sources, the optical mode and
the event unit are excluded from that.

## 2. Verification

A register, a routing code, the meters and the event read each carry
`verified = { date, method }`, with an optional `note`. Without it the code
is known and never written.

| `method` | What was done | Permits a write |
|---|---|---|
| `loopback` | the closed loop on the card: a tone into a Computer channel, a record channel switched to the code under test, the level measured (protocol §13) | yes |
| `jumper` | a cable from an output to the inputs | yes |
| `usbmon` | the vendor app's requests captured on the wire | yes |
| `listening` | a write by another program on the card, and the result was heard | yes |
| `firmware` | no card test: the request's path was read in the firmware code from the USB handler to the sample it changes, with every range check on the way, and the vendor app code that sends it | yes, for the values the proof covers |
| `read` | only read back | no |

A `firmware` entry holds for the versions in `tested_firmware` only: a new
version gets it again after its request handlers are compared (spec §6.5).
Where the firmware code and a hardware note disagree, the code decides what
is written, and the card test that would show the difference is listed in
protocol §15.

`source` on a register, a code and the event read names the protocol section
and the kind of evidence (the vendor app, firmware code). `source`, `means`
and the `verified` of the meters and events are a record: they are required
or checked for spelling, and the code does not act on them.

## 3. The file

Every table refuses a key it does not know. Numbers may be written in hex.

### 3.1 `schema`, `[device]`

```toml
schema = 1

[device]
model = "id14mk2"
name = "iD14 MKII"
app_name = "iD14-MkII"
usb = { vendor = 0x2708, product = 0x0008 }
tested_firmware = ["1.1.2"]
control_interface = 4
pipewire_card = "usb-Audient_Audient_iD14-00"
update_slug = "id14-mkii"
```

| Key | Meaning |
|---|---|
| `schema` | `1`; any other value is refused |
| `model` | the key of the model: in state and preset paths, in the status |
| `name` | the name shown |
| `app_name` | the model's name in the vendor app, shown in the first run |
| `usb` | `vendor` and `product`, by which a card is matched |
| `tested_firmware` | the versions the card is written on, as `1.1.2` (bcdDevice `0x0112`) |
| `control_interface` | the interface number in wIndex: the card's DFU interface |
| `pipewire_card` | optional; the card's PipeWire name without `alsa_card.`. Without it no PipeWire nodes are managed |
| `update_slug` | optional; the product in the vendor's firmware index. Without it no update is offered |

### 3.2 `[entities]`, `[[clock_sources]]`

```toml
[entities]
input_fu = { id = 0x0b, kind = "feature", channels = 12 }
mixer = { id = 0x3c, kind = "mixer", inputs = 16, outputs = 6 }
```

`[entities]` maps a role name to a unit. Registers name their unit by role.
On connect each entity is compared with the card's descriptor: the unit
exists, its `kind` matches, and so do `channels`, and a mixer's `inputs` and
`outputs`, where given.

| Key | Meaning |
|---|---|
| `id` | the unit number |
| `kind` | `feature`, `mixer`, `extension`, `clock_selector` or `input_terminal` |
| `channels` | optional; the unit's channel count |
| `inputs`, `outputs` | optional, for a mixer; they must equal the number of `[[inputs]]` and twice the number of `[[buses]]` |

The roles of the iD14 MKII: `input_fu`, `mixer`, `bus_fu`, `output_fu`,
`optical_in`, `out_routing`, `rec_routing`, `monitor`, `events`,
`clock_select`. A register may name any role; the code itself looks for
`mixer`, `monitor` and `output_fu` by name.

```toml
[[clock_sources]]
id = 0x29
name = "Internal"
```

One entry per clock source unit: its `id` and `name`. The rate and validity
of each are read; none is ever written.

### 3.3 `[[inputs]]`, `[[pairs]]`

```toml
[[inputs]]
key = "mic1"
label = "Mic 1"
hw_name = "Mic/Line 1"
kind = "analogue"
row = 0
source_code = 0x06
pair = "mics"
input_fu_cn = 1
caps = { boost = true, polarity = true, phantom = "hardware" }
```

One entry per mixer input, in any order.

| Key | Meaning |
|---|---|
| `key` | the input's name in the CLI, in files and on the socket; unique |
| `label` | the default name shown |
| `hw_name` | the name printed on the unit or used by the vendor |
| `kind` | `analogue`, `digital` or `daw` (a playback channel from the computer) |
| `row` | the matrix row and the meter slot; the rows are 0..n with no gap |
| `source_code` | the routing code of the input; it must be in `routing.codes` |
| `pair` | optional; the `[[pairs]]` entry that lists this input |
| `input_fu_cn` | optional; the channel of the input's polarity and gain registers |
| `max_rate` | optional; the highest sample rate at which the channel exists |
| `usb_channel` | optional, for `daw`; the playback channel from zero, for the PipeWire nodes |
| `caps` | optional; `boost` and `polarity` say whether the input has the switch (default false), `phantom` is `none` (default), `hardware` or `software` |

```toml
[[pairs]]
key = "mics"
label = "Mics"
inputs = ["mic1", "mic2"]
stereo = false
```

A pair is two inputs that can be linked: `key`, `label`, the two `inputs`,
left then right, and `stereo`, whether the pair starts linked.

### 3.4 `[[buses]]`, `[[outputs]]`

```toml
[[buses]]
key = "a"
label = "Mix A"
hw_name = "Cue A"
kind = "cue"
columns = [2, 3]
master = { cn = [3, 4], audible = true }
```

One entry per stereo mix. `kind` is `main` or `cue`. `columns` are the
matrix columns and meter slots, left and right; together the columns are
0..2n with no gap. `master` is optional: the channels of the bus master
register, left and right, and `audible`: `false` means the channels are no
usable master and are held at 0 dB (Main's on the iD14 MKII).

```toml
[[outputs]]
key = "phones"
label = "Headphones"
hw_name = "Phones"
kind = "phones"
routing_cn = [4, 5]
monitor_role = "none"
phones_index = 0
```

One entry per physical output pair. `kind` is `line` or `phones`.
`routing_cn` are its channels on the output routing register.
`monitor_role` says what the monitor section does to a line output: `main`
(the speakers), `alt` (the second speakers) or `none`. `phones_index`, for
headphones, counts them from zero: headphones k have their volume and mute
on channel `cn + 2k` of `monitor.phones_level` and `monitor.phones_mute`.

### 3.5 Registers

```toml
[matrix]
unit = "mixer"
cs = 0x01
enc = { db256 = { min = -128.0, max = 6.0 } }
read = "shadow"
source = "protocol §7; the vendor app; firmware code"
verified = { date = "2026-12-06", method = "loopback" }
```

A register is written the same way everywhere it appears:

| Key | Meaning |
|---|---|
| `unit` | a role of `[entities]` |
| `cs` | the control selector |
| `cn` | optional, default 0; the channel, or the base channel where the register has one per input, bus or output |
| `enc` | the value on the wire: `"u8"`, `"bool8"` (one byte, 0 or 1), `"i16"`, `"bytes4"`, `{ u8 = { max = N } }` (one byte, 0..N) or `{ db256 = { min, max } }` (int16, dB × 256, limited to the range) |
| `read` | what a GET returns (protocol §4): `truth` is the value in effect, panel changes included; `shadow` is what the host wrote last; `forbidden` means the GET is never sent |
| `source` | where the register is known from |
| `verified` | optional (§2) |

The registers of a profile, all optional:

| Table | Channels written |
|---|---|
| `[matrix]` | every cell: `rows × columns` |
| `[bus_master]` | the `master.cn` of every bus |
| `[routing.out_reg]`, `[routing.rec_reg]` | the `routing_cn` of every output; `0..routing.rec.channels` |
| `[monitor]`: `level`, `cut`, `dim`, `dim_depth`, `alt`, `alt_trim`, `mono`, `mono_mode`, `polarity`, `talkback`, `talkback_src`, `cue_solo` | its `cn` |
| `[monitor]`: `phones_level`, `phones_mute` | `cn + 2k` and `cn + 2k + 1` for headphones k |
| `[input_controls]`: `polarity`, `gain` | the `input_fu_cn` of every input with that switch in `caps` |
| `[optical]` `reg`, `[clock]` `selector`, `[function_keys]` `reg` | its `cn`; one channel per function key from 0 |

`[monitor]` also holds `dim_depth_default`, the depth of Quieter in dB that
a new desk starts with.

### 3.6 `[routing]`

```toml
[[routing.codes]]
value = 0x07
means = "mic2"
source = "protocol §8"
verified = { date = "2026-12-06", method = "loopback", note = "mic noise floor; rises 10 dB with Mic 2 boost" }
```

`routing.codes` lists every source code the firmware knows on the routing
units: `value`, `means`, `source` and `verified`. A code the tables below
use must be listed. A code listed without `verified` is known and never
written: this is how the profile holds the codes that must not be used.

```toml
[routing.out]
main = { line = [0x1b, 0x1c], phones = [0x1f, 0x20] }
alt = [0x1d, 0x1e]
cue = { a = [0x14, 0x15], b = [0x16, 0x17] }
mono_sum = { main = 0x18, a = 0x19, b = 0x1a }

[routing.rec]
main = [0x12, 0x13]
cue = { a = [0x14, 0x15], b = [0x16, 0x17] }
mono_sum = { main = 0x18, a = 0x19, b = 0x1a }
loopback_cn = [10, 11]
channels = 12
```

`routing.out` gives the codes, left and right, that make an output play a
mix: `main.line` for the speakers, `alt` for the second speakers,
`main.phones` for headphones, `cue` by bus key, and `mono_sum`, one code per
bus key, for a side that plays a mix summed to mono. A Computer pair played
directly uses its inputs' `source_code`.

`routing.rec` does the same for the record register. `channels` is the
number of record channels; `loopback_cn` are the two that carry a mix or a
Computer pair. The channels in front of them carry the hardware inputs in
row order.

### 3.7 `[optical]`, `[clock]`, `[function_keys]`

```toml
[optical]
reg = { unit = "optical_in", cs = 0x00, cn = 0, enc = "bytes4", read = "truth", source = "protocol §6; the vendor app; firmware code; written only while the clock selector is Internal", verified = { date = "2026-12-06", method = "firmware" } }
adat = 0
spdif = 1
```

`adat` and `spdif` are the first byte of the four written for each mode.

```toml
[clock]
selector = { unit = "clock_select", cs = 0x01, cn = 0, enc = "u8", read = "shadow", source = "protocol §6; the vendor app; firmware code", verified = { date = "2026-12-06", method = "firmware" } }
internal = 1
optical = 2
```

`internal` and `optical` are the selector values of the two sources.

```toml
[function_keys]
count = 1
reg = { unit = "monitor", cs = 0x10, cn = 0, enc = "i16", read = "forbidden", source = "protocol §9; the vendor app; firmware code", verified = { date = "2026-12-06", method = "firmware" } }
forbidden = []
codes = { scroll = -1, mono = 0x00, difference = 0x03, quieter = 0x05, talkback = 0x07, second_speakers = 0x0c }
```

`count` is the number of keys, `codes` the value written for each mode the
product offers, and `forbidden` the values of `codes` this model must not
be given.

### 3.8 `[events]`, `[meters]`

```toml
[events]
unit = "events"
cs = 0x06
len = 4
```

The event read (protocol §11): its unit role, CS and length, which is 4,
with `source` and `verified`.

```toml
[meters]
unit = "mixer"
inputs = { block = 0, len = 32 }
buses = { block = 1, len = 12 }
in_clip = { block = 2, len = 16 }
bus_clip = { block = 3, len = 6 }
verified = { date = "2026-12-06", method = "loopback" }
```

The four meter blocks of protocol §10: `inputs` and `buses` are the levels,
two bytes per input row or bus column; `in_clip` and `bus_clip` are the clip
flags, one byte each. Each has its `block` number and its `len` in bytes.

### 3.9 `[safe]`

```toml
[safe]
firmware = ["1.1.2"]

[[safe.get]]
unit = 0x01
cs = [0]
cn = [0, 0]
len = 4
```

The safe list is protocol §3, row for row. `firmware` names the versions
whose request handlers the list was read from; it is required when the list
has a row. Units are numbers here, not roles: the list also covers reads of
units no register models.

| Table | Keys |
|---|---|
| `[[safe.get]]` | `unit`; `cs`, a list; `cn`, the first and last channel; `len`, the exact wLength |
| `[[safe.get_mem]]` | `unit`, `block`, `len` |
| `[[safe.set]]` | as `get`, and `values` |

```toml
[[safe.set]]
unit = 0x0b
cs = [0x0b]
cn = [1, 2]
len = 2
values = { i16 = [0, 2560] }
```

`values` is one of: `{ u8 = [..] }`, a list of bytes; `{ i16 = [..] }`, a
list of int16; `{ db256 = [min, max] }`, int16 as dB × 256 inside the range;
`{ bytes = [[..], ..] }`, a list of exact payloads; `"codes"`, any value of
`routing.codes`.

## 4. What parsing checks

`Profile::parse` refuses a file the code could not use safely. Besides the
unknown keys and the schema number:

- input, pair, bus and output keys, routing codes and unit numbers are
  unique; rows and columns have no gaps; a mixer entity's sizes match the
  lists; a pair's inputs exist, and an input's `pair` lists it;
- every code used in `routing.out`, `routing.rec` and as an input's
  `source_code` is in `routing.codes`;
- every register names a role that exists;
- on every channel a register is written, a safe SET row of the encoding's
  length exists if the register is verified, and the encoding's range lies
  inside the row's `values`;
- a register that reads `truth` has a safe GET row of the same length, and
  one that reads `forbidden` has none;
- the clock source values, the optical modes, the function key codes and the
  talkback sources (every input's `source_code`, and `0xff` for none) are
  values their safe row takes;
- the meter blocks and the event read are on the safe list with their
  lengths;
- no safe row names unit 0, has wLength 0 or a reversed channel range.

## 5. Adding a model

1. Take the card's AudioControl descriptor and write `[device]`,
   `[entities]` and `[[clock_sources]]` from it. Keep the descriptor as a
   fixture for the simulated card and the descriptor check.
2. Derive the safe list from the request handlers of one firmware version
   and write it down as that model's protocol document, with the reason for
   every limit. `safe.firmware` names the version. Until this exists the
   profile has no safe rows, and nothing is sent to the card.
3. Fill in the lists and registers with `source` and without `verified`.
   On the simulated card the whole desk works.
4. Verify code by code (§2), on the card through `audient-desk lab` or from
   the firmware code, and set `verified` in the same commit as the result in
   the protocol document.
5. Add the firmware version to `tested_firmware` when the codes the desk
   needs are verified: the card is then written.
6. Add the file to the list in `src/profile/mod.rs`.

Behavior of the firmware family that no field describes (the layout of the
event read, which writes raise which flags, the pattern a card reads after
power-on) is code, in `src/device/family.rs`. A model that differs there
needs that code made data first.
