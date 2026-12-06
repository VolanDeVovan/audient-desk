# iD14 MKII control protocol (USB 2708:0008)

The wire reference for the Audient iD14 MKII on firmware **1.1.2**: every
request audient-desk sends, what the card does with it, and what must never
be sent. The profile `src/profile/id14mk2.toml` holds the same numbers as
data ([`profiles.md`](profiles.md)).

## How each statement is known

| Marker | Meaning |
|---|---|
| **firmware code** | the firmware's behaviour: how the firmware is built to act, not a measurement |
| **vendor app** | the official app's behaviour: what the vendor's app sends and expects |
| **descriptor** | the card's USB descriptor and the controls the kernel builds from it |
| **hardware test** | a test on a card with firmware 1.1.2, by a method of §13 |
| **inference** | follows from the code indirectly: from names, matching numbers, neighboring code |

The "Hardware" column of the tables holds the verification method, in the
words the profile uses (§13): `read`, `loopback`, `listening`, or `firmware`
where there was no card test and the proof from the code is what permits the
write; "—" means none.

The firmware runs on two cores. **Tile 0** holds USB, the request handlers
and the state storage; **tile 1** holds the audio: the mixer, the monitor
section, the converters and the optical receiver.

## 1. Transport

| What | Value | Source | Hardware |
|---|---|---|---|
| SET | bmRequestType `0x21`, bRequest `1` (CUR) | vendor app | loopback |
| GET | bmRequestType `0xa1`, bRequest `1` (CUR) | vendor app | read |
| GET MEM (meters) | bmRequestType `0xa1`, bRequest `3` (MEM) | vendor app | read |
| wValue | `CS << 8 \| CN` | vendor app | loopback |
| wIndex | `unit << 8 \| interface` | vendor app | loopback |
| dB | int16 = dB × 256 | vendor app | loopback |

**Interface in wIndex.** The firmware dispatches a class request by the unit
in the high byte of wIndex (firmware code). The low byte matters only for a
request no handler recognizes (§3). audient-desk sends every request with
low byte **4**: the card's DFU interface (class `0xfe`), the one interface no
kernel driver holds. Interface 3 belongs to `usbhid`, and the audio
interfaces stay with `snd-usb-audio`. Hardware test: read, loopback. The
vendor app sends through interface 0 and its own Windows driver.

**Timeout.** The card answers a request of the safe list (§3) at once. A
timeout means the control thread in the firmware has stopped or waits for a
transfer stage that will not come; the host cannot tell the two apart, and
audient-desk treats every timeout as a stop. Its timeout is 250 ms.

The card has interrupt endpoints on AudioControl and HID. The vendor app
does not use them: it learns of changes by polling the event read (§11), and
so does audient-desk.

## 2. Topology

From the descriptor; unit numbers in decimal and hex.

- Clock: sources 41 (`0x29`, Internal) and 44 (`0x2c`, Optical 1), selector
  40 (`0x28`).
- Input: IT 1 (12 channels: mics and optical) → **FU 11 (`0x0b`)**.
- Recording: XU 52 (`0x34`, 12 channels) → USB.
- Matrix: XU 50 (`0x32`, 16 channels) → **MU 60 (`0x3c`)**, 6 outputs →
  **FU 12 (`0x0c`)** → XU 55 and **XU 54 (`0x36`, the monitor section)**.
- Outputs: XU 51 (`0x33`, 6 channels) → **FU 10 (`0x0a`)** → the jacks.
- Service: XU 62 (`0x3e`), 1 channel.

Where the descriptor and the firmware disagree, the firmware decides:

- MU 60 is described with an error (a tail of extra bytes).
- FU 12 declares volume on channels 1–4; the firmware takes CN 1..6 (§9).
- FU 10 declares no controls; the firmware keeps the headphone and Line 3/4
  volume and mute on it (§9).
- IT 1 declares no controls; the optical mode is its vendor CS 0 (§6).

### Kernel controls on the same registers

`snd-usb-audio` builds seven ALSA controls from the descriptor:

| Unit | Kernel control | What it is |
|---|---|---|
| 11 | Phase Inverter Control (CS 13), 10 channels | input polarity, §5 |
| 11 | Input Gain Control (CS 11), 10 channels | the +10 dB boost, §5 |
| 12 | Monitor Mix Playback Volume (CS 2), 4 channels | bus masters CN 1..4: CN 1 (unused), CN 2 (Main R), Cue A, §9 |
| 40 | Audient Clock Selector Clock Source (CS 1) | §6 |
| 41, 44 | Audient Internal / Optical1 Clock Validity (CS 2) | §6 |
| 60 | ADAT-8 Volume (CS 1), 6 channels | six cells of the matrix; the kernel's name and indices do not match the cells |

`alsactl restore`, WirePlumber and `alsamixer` write to these controls on
their own.

## 3. The safe list of requests

The list is everything audient-desk sends. Every row reaches a handler that
recognizes it, with a reply length and a value range read in the firmware
code. The transport refuses everything else, reads included. A request
outside the list can stop the control thread of the firmware for good, or
reach the DFU state machine.

Rules:

- bmRequestType `0x21`/`0xa1`, bRequest `1` (CUR); bRequest `3` (MEM) only
  as GET on `0x3c`. No other bRequest.
- **wLength is exactly as in the table.**
- **Unit 0 and every unit outside the table are never sent**, except in the
  update procedure (§14).
- **The host limits the values.** The firmware takes any value into its
  storage: a monitor level of +80 dB is accepted as written. Tile 1 then
  applies some values and ignores others, and several are an array index
  with no check (§9).
- The first timeout stops all requests to the card.

GET:

| Unit | CS | CN | wLength | What |
|---|---|---|---|---|
| `0x01` | 0 | 0 | 4 | optical mode |
| `0x0a` | 1 | 1..6 | 1 | CN 5/6: headphone mute |
| `0x0a` | 2 | 1..6 | 2 | CN 5/6: headphone volume (shadow) |
| `0x0b` | 1, `0x0d` | 0..12 | 1 | input mute, polarity |
| `0x0b` | 2, `0x0b` | 0..12 | 2 | input volume, gain |
| `0x0c` | 2 | 0..6 | 2 | bus masters (shadow) |
| `0x28` | 1 | 0 | 1 | clock selector: the last value written |
| `0x29`, `0x2c` | 1 | 0 | 4 | rate |
| `0x29`, `0x2c` | 2 | 0 | 1 | clock validity |
| `0x32` | 6 | 0..15 | 1 | mixer input selection |
| `0x33` | 6 | **0..5** | 1 | output routing; CN ≥ 6 stops the card |
| `0x34` | 6 | **0..11** | 1 | record routing; CN ≥ 12 stops the card |
| `0x36` | 0, 1, 3, 4, 5, 7, `0x0c`, `0x15` | 0 | 1 | the monitor section |
| `0x36` | 6, `0x12` | 0 | 2 | dim depth, monitor level |
| `0x36` | `0x17` | 1 | 2 | alt trim |
| `0x3c` | 1 | **0..95** | 2 | matrix cell; CN ≥ 96 stops the card |
| `0x3c` MEM (bRequest 3) | wValue 0 / 1 / 2 / 3 | — | 32 / 12 / 16 / 6 | meters; wValue ≥ 4 stops the card |
| `0x3e` | 0 | 0 | 4 | current rate |
| `0x3e` | 1, 2 | 0 | 1 | the clock selector and its neighboring parameter, from the storage |
| `0x3e` | 6 | 0 | 4 | event flags; the read is destructive, one reader only |

Never read:

- **`0x36` CS `0x10`** (the function key's mode), at any CN. With CN ≠ 0 the
  reply length is 0 and the card stops. With CN 0 the length is whatever a
  register happens to hold, and the card stops when that is 0 (firmware
  code). The vendor app sends this GET after every function-key event, and a
  host write of the mode raises that event (§11): audient-desk never copies
  the re-read, also not on its own flag.
- `0x36` CS 8 (talkback source): it always reads 0 (§9).

SET:

| Unit | CS | CN | Data |
|---|---|---|---|
| `0x01` | 0 | 0 | 4 bytes `00 00 00 00` (ADAT) or `01 00 00 00` (S/PDIF); only while the clock selector is 1 (§6) |
| `0x0a` | 1 / 2 | **5..6** | u8 0/1 / int16 [−128, 0] dB |
| `0x0b` | `0x0d` | 1..10 | u8 0/1 |
| `0x0b` | `0x0b` | 1..2 | int16 `0` or `0x0a00` |
| `0x0c` | 2 | 1..6 | int16 [−128, 0] dB; CN 1/2 are written only as `0x0000` (§9) |
| `0x28` | 1 | 0 | u8 1 or 2, under the preconditions of §6 |
| `0x33` | 6 | **0..5** | u8, a code of §8 |
| `0x34` | 6 | **0..11** | u8, a code of §8 |
| `0x36` | 0, 3, 4, 5, 7, `0x0c` | 0 | u8 0/1 |
| `0x36` | 1, `0x15` | 0 | u8 0..2 |
| `0x36` | 8 | 0 | u8 0..15 or `0xff` |
| `0x36` | 6, `0x12` | 0 | int16 [−128, 0] dB |
| `0x36` | `0x10` | 0 | int16, one of −1, 0, 3, 5, 7, `0x0c`; exactly 2 bytes |
| `0x36` | `0x17` | 1 | int16 [−12, +6] dB |
| `0x3c` | 1 | **0..95** | int16 [−128, +6] dB |

The list says what may be sent. What the daemon writes from it is decided by
the verification status of each register and code in the profile: the codes
`0x10`, `0x11` and `0xff` of §8 pass the list as routing codes and are
stopped by that gate, and so is any value but 0 dB on FU `0x0c` CN 1/2.

Why a row is narrower than what the firmware takes (firmware code):

- FU `0x0a` CN 1/2 are not line volumes: CS 2 sets the monitor level and
  CS 1 sets CUT on tile 1, past the storage (§9). CN 3/4 are the volume and
  mute of Line 3/4, which the product does not use.
- FU `0x0c` CN 2 multiplies the Main R bus; CN 1 is read by nothing (§9).
  The list keeps them for the test of §15; the product holds both at 0 dB.
- FU `0x0b` CN 11/12 are not inputs (§8). Gain above 0 dB is a
  non-saturating shift: only the +10 dB boost is written, on the mics.
- `0x36` CS 8 is an unchecked array index on tile 1; CS `0x15`, `0x0c` and
  1 index tables too (§9).
- `0x36` CS `0x10` with fewer than 2 bytes of data raises an exception in
  the handler, and CN 1 lands on the key's on/off state (§9).
- `0x36` CS `0x17` above +6 dB stays in the storage and is not applied.
- The rate (`0x29`), the mixer input selection (`0x32`, the identity at
  start) and `0x3e` CS 1/2 are never written: the kernel sets the rate, and
  the other two have no use.

Never, in any form: `0x3e` CS `0xff` (it reboots the chip), `0x36` CS `0x18`
("store standalone state": it sets a parameter nothing reads), a DFU request
outside the update procedure (§14), a SET with wLength above 64 or 0, the
standard requests SET_FEATURE TEST_MODE, SET_INTERFACE and SET_CONFIGURATION
(the kernel owns the last two; a test mode needs a power cycle).

### Why a request stops the card

Firmware code. There are two mechanisms.

1. **Array bounds check.** The firmware's compiler puts an index check on
   every array access. An index past the end raises an exception, and the
   handler of that exception parks the thread: the Endpoint 0 thread stops
   forever, the other threads keep running. The same thread drives
   re-enumeration, so a USB reset does not bring the card back: nobody
   answers the enumeration requests. Only removing power helps.
   - `0x33`, GET and SET: the index is CN + 1 into an array of 7 → CN ≥ 6.
     CS is not checked.
   - `0x34`, GET and SET: an array of 13 → CN ≥ 12.
   - MU `0x3c`, GET and SET CUR: an array of 96 → CN ≥ 96.
2. **Zero-length reply.** After the data of a GET the firmware sends one
   more zero-length packet if the reply is shorter than wLength and a
   multiple of 64 bytes, and does not check the result. With **length 0 and
   wLength > 0** two zero-length packets go out in a row: the host takes the
   first as the end of the data and starts the status stage, which the
   device cannot take, and the thread waits forever for an IN token. Every
   later SETUP is dropped with no handshake: the host sees `EPROTO`. This is
   how these end:
   - GET `0x36` CS `0x10` with CN ≠ 0, and with CN 0 when the length comes
     out 0;
   - GET MEM `0x3c` with wValue ≥ 4.

   The same wait, entered another way:
   - any SET with wLength above 64: the handler reads one packet and sends
     its status while the host is still in the data stage;
   - RANGE (bRequest 2) sent as a SET with data to a feature unit's CS 2, to
     `0x3c` or to a clock's CS 1: the handlers answer as for a GET;
   - a DFU UPLOAD past the end of the image (§14).

**A USB reset cures mechanism 2 and not mechanism 1.** On a bus reset the
thread that waits for a token is woken and returns to waiting for a SETUP; a
thread parked by the bounds check is dead. From the host both look the same,
a timeout and then `EPROTO` on every SETUP, so audient-desk never resets: a
reset after mechanism 1 takes the card off the bus. The record of what was
sent before the timeout (§13) tells which one it was.

Hardware test: GET `0x33` CS 6 CN 6 timed out; after it every control
request, the meters included, failed with `EPROTO` while audio through the
kernel kept playing; a USB reset dropped the card from the bus; replugging
the cable brought it back (§13, Timeouts on the card).

### Requests that lose a transfer without stopping the card

Firmware code; that the host loses exactly one or two requests is an
inference.

| Shape | Result |
|---|---|
| SET to a feature unit with CS outside {1, 2, `0x0b`, `0x0d`}, or to a unit or CN its handler does not know | the data is read, no status stage: this request times out, the next works |
| SET `0x3e` with CS outside {1, 2, `0xff`}, or CS 1/2 with a length other than 1; SET `0x28`/`0x32` outside their tables | the same |
| SET with wLength 0 to a handler that reads data | a timeout; the device takes the next SETUP for the missing data, so that request times out too; the third works |
| SET `0x36` with CS 2, 9..`0x0b`, `0x0d`..`0x0f`, `0x11`, `0x13`, `0x14`, `0x16`, ≥ `0x19` | the data is read, the status is sent, nothing happens |
| GET FU `0x0c` CS 2 CN 7..255, GET clock `0x2d` CS 1/2 | stale bytes of a shared buffer |
| GET `0x36` CS `0x17` with CN ≠ 1 | 2 zero bytes |
| GET `0x33`, `0x34`, MU with wLength above the table | exactly wLength bytes; the extra ones are left over from the previous request |

The daemon treats a timeout as a stop, so these are outside the list too.

`0x36`, `0x33`, `0x34` and IT 1 do not check bRequest: a SET with any
bRequest acts as SET CUR, `0x36` CS `0x18` included.

### An unrecognized request and the DFU interface

Firmware code. When no handler recognizes a class request, Endpoint 0 looks
at the low byte of wIndex only; the unit in the high byte plays no part.

- **Low byte 4, the DFU interface**: the request goes to the DFU state
  machine, **in normal mode too**, and its bRequest is read as a DFU
  request:

  | bRequest | In the DFU machine | Effect in normal mode |
  |---|---|---|
  | 1 (CUR) | DNLOAD | from `appIDLE`: an error state and an empty data stage, the card keeps working. From `dfuIDLE`: **a write begins: the update image is erased or replaced** |
  | 2 (RANGE) | UPLOAD | from `appIDLE`: an error, 0 bytes; from `dfuIDLE`: reads the flash, and past the end stops the card |
  | 3 (MEM) | GETSTATUS | 6 bytes, harmless |
  | 4, 6 | CLRSTATUS, ABORT | → `dfuIDLE`: arms the DNLOAD row above (§14) |
  | 5 | GETSTATE | 1 byte |
  | 0 | DETACH | harmless (§14) |
  | `0xf0`, `0xf2`, `0xf3` | reboot | **the chip reboots**; `0xf2` into update mode |
  | `0xf1` | revert | **every update image is deleted** |

- **Any other low byte**: both directions of Endpoint 0 stall; the host gets
  `EPIPE`, the next SETUP clears the stall and the card keeps working.

So through interface 4 the reply to an unrecognized GET is an empty data
stage, not a stall (hardware test, read: `0x36` CS `0x19` and FU `0x0c`
CS 1 returned 0 bytes). Each such read leaves the DFU machine in its error
state until the next USB reset; nothing audible follows.

**The safety argument for interface 4.** The DFU machine is one unrecognized
request away, and two of its requests cannot be undone. What keeps the
daemon off it is the exact match of the list: every row names a unit, CS,
CN, bRequest and wLength that a handler recognizes, so the DFU check is
never reached. Anything else is refused by the transport before it reaches
the wire, and there is no way around the transport: `lab` sends through it
too.

## 4. Reads: shadow, storage or truth

Firmware code. A GET returns one of three things:

- the **shadow**: an array on tile 0 that only a host SET writes. It is true
  after the host's first write and says nothing about the state before it.
  At power-on the shadows hold an initialization pattern that does **not**
  match what tile 1 plays (§12);
- the state **storage**: the value that the host, the knob and the unit's
  buttons all write. It is the intent: true at once, up to 40 ms before
  tile 1 applies it (§11);
- the **monitor state** on tile 1: what the audio path uses now. It follows
  a storage write within one 40 ms apply tick.

| Register | What GET returns | At power-on: GET / live on tile 1 | Hardware |
|---|---|---|---|
| `0x33` CS 6 CN e | shadow | `e + 1` / `1b 1c 1d 1e 1f 20` | read: `01..06` |
| `0x34` CS 6 CN c | shadow | `07..0f, 12, 13, 12` / `06..0f, 12, 13` | read |
| MU `0x3c` CS 1 CN n | shadow | `0x8001` everywhere, cells 0 and 7 `0x0000` / DAW 1 → Main L and DAW 2 → Main R at 0 dB, every other cell silent | read |
| FU `0x0c` CS 2 CN 0..6 | shadow | `0x8000` / 0 dB on all six | read |
| FU `0x0a` CS 2 CN 0..6 | shadow | `0x8000` / CN 5/6: −127.5 dB; CN 3/4: 0 dB | loopback: the read returns what was written |
| FU `0x0a` CS 1 CN 1..6 | storage | 0 / 0 | loopback: the read returns what was written |
| FU `0x0b` CS 1 / 2 / `0x0b` / `0x0d` CN 0..12 | shadow | 0 / unity gain, no inversion | — |
| `0x36` CS `0x12`, 6, `0x17` CN 1 | storage | −128 dB / −15 dB / 0, the same on tile 1 | loopback: true; CS `0x12` follows the knob |
| `0x36` CS 0, 3, 4, 5, 7 | monitor state | 0 / 0 | read: all 0; loopback: the written value reads back, except CS 7, which read 0 (§15) |
| `0x36` CS 1, `0x0c`, `0x15` | monitor state | 0 / 0 | loopback |
| `0x36` CS 8 | always 0 | 0 / no source | loopback: reads 0 after a write |
| `0x36` CS `0x10` | never read (§3) | −1 (scroll) | — |
| `0x01` CS 0 | storage | 0 (ADAT) | — |
| `0x28` CS 1 | storage: the last value written, not the clock in use (§6) | 1 (Internal) | read: `01` |
| `0x29` CS 1 / 2 | a firmware variable | — | read: 48 000 / valid |
| `0x2c` CS 1 / 2 | storage, filled from the optical receiver | — | read: 44 100 / invalid without an optical signal |
| `0x3e` CS 0 / 1 / 2 | storage | 44 100 / 1 / 1 | — |

Consequences:

- **Routing, the matrix and the bus masters** are known only to whoever
  wrote them. Before the first write the shadow shows the initialization
  pattern; it identifies a card that has just been powered on (§12) and is
  not what plays.
- **Headphone volume** (FU `0x0a` CS 2 CN 5): the knob in its headphones
  role writes the storage, GET reads the shadow, and nothing but a host SET
  writes that shadow. After a knob turn GET returns the last value the host
  wrote. No request of the list returns the knob's value: the host learns
  only that it changed (event `02 04 00 0a`, §11). A host write after a knob
  turn is applied and undoes the turn.
- **Headphone mute** (FU `0x0a` CS 1 CN 5) reads the storage: true at once,
  also after a knob press in the headphones role.
- **Monitor level** (`0x36` CS `0x12`), dim depth and alt trim read the
  storage: true and immediate.
- **Monitor buttons** (`0x36` CS 0, 3, 4, 5, 7, `0x0c`) read tile 1. A host
  SET, the knob press and the function key write the same storage slot, and
  the apply tick pushes it to tile 1, so a GET shows a press on the unit, or
  a host SET, at most one tick late. Where the storage and tile 1 differ,
  GET shows what is applied: mono is not applied while polarity is on (§9).
- **Mono mode and cue solo** (CS 1, `0x15`) are written to tile 1 directly
  and read from it: true at once, no storage, no event.
- **Talkback source** (CS 8) and the **function key's mode** are known only
  to whoever wrote them.

The vendor app reads the monitor level, the buttons, headphone volume and
mute, input polarity and gain on connect and on their events. It never reads
the matrix, routing, bus masters, dim depth, alt trim, mono mode, talkback
source or cue solo: it writes them on connect (§12). On a headphone volume
event it re-reads the shadow, so after a knob turn it shows the last value
it wrote itself.

## 5. Inputs: FU 11 (`0x0b`)

The descriptor declares Input Gain (CS `0x0b`) and Phase Inverter (CS
`0x0d`), read and write, on channels 1–10. CN = matrix row + 1: CN 1 Mic 1,
CN 2 Mic 2, CN 3..10 Digital 1..8.

| Parameter | Request | Value | Source | Hardware |
|---|---|---|---|---|
| Polarity | SET FU `0x0b`, CS `0x0d`, CN 1..10 | u8, 0/1 | vendor app, firmware code | firmware |
| +10 dB boost | SET FU `0x0b`, CS `0x0b`, CN 1..2 | int16: `0x0a00` on, `0` off | vendor app | loopback: CN 1 and 2 raise the noise of Mic 1 and Mic 2 by 10 dB, the read matches the write |

- The vendor app offers the boost on Mic 1 and Mic 2 only. A −10 dB pad is
  the same request with `0xf600` on models that have one; the iD14 MKII has
  none. Reading back, the app takes a gain of +9.5 dB or more as boost.
- The firmware keeps four parameters per channel of FU `0x0b`, CN 0..12:
  mute (CS 1), volume (CS 2), gain (CS `0x0b`) and phase (CS `0x0d`). On
  tile 1 each input sample is multiplied by `dB(volume + gain)`, or by 0
  when muted, and negated when the phase is set. So the boost is digital
  gain at the mixer input, not an analogue stage, and polarity is a sign
  flip in the same expression. Firmware code.
- The multiply does not saturate: with gain above 0 dB a near-full-scale
  input wraps around instead of clipping, and gain above +12 dB cannot be
  represented. Nothing clamps CS `0x0b`. That the wrap is audible is an
  **inference**.
- CN 3..10 are the digital slots, codes `0x08..0x0f` (§6); CN 11/12 are not
  inputs (§8).
- The inputs raise no events (§11): only the host changes FU `0x0b`.

## 6. Clock and optical input

### Clock: selector `0x28`, sources `0x29` and `0x2c`

| Parameter | Request | Source | Hardware |
|---|---|---|---|
| Source selection | SET `0x28` CS 1 CN 0, 1 byte: 1 = Internal, 2 = Optical 1 | descriptor, vendor app, firmware code | firmware |
| Last selection | GET `0x28` CS 1, 1 byte | vendor app | read: `01` |
| Rate | GET `0x29` or `0x2c`, CS 1, 4 bytes | vendor app | read |
| Validity | GET `0x29` or `0x2c`, CS 2, 1 byte | vendor app | read |
| Rate change | SET `0x29` CS 1, u32 | firmware code | never sent: the kernel sets the rate |

**What the selector does** (firmware code):

- The handler takes SET CS 1 CN 0 with exactly 1 byte and no range check and
  stores it; `0x3e` CS 1 writes the same slot. The next apply tick passes
  the byte to the optical receiver on tile 1. Nothing goes to the rate or
  the converters: no rate change, no stream restart, no re-enumeration.
- The selector only says which receiver **may** drive the clock reference.
  The reference is taken from the receiver only while the selector names it
  **and** the receiver reports lock; otherwise a local timer drives it.
- Value 1: the timer drives the reference. Value 2: the receiver drives it
  while locked. Any other value behaves as Internal, and GET echoes it.
- **Optical selected, no signal or an invalid one:** the timer keeps
  running, the reference never stops and the audio clock stays at the
  internal rate.
- **Optical selected and locked at a rate other than the host's:** the
  receiver steers the reference at the wrong period. The audio clock is
  wrong or wanders, and the audio glitches. This case is the host's to
  avoid. That USB control transfers survive it is an **inference**.
- **The firmware never rewrites the selector.** Only a host SET and power-on
  (value 1) write it: after the signal goes the selector still reads 2 while
  the clock in use is internal. GET `0x28` is the last write, never the
  clock in use; the live facts are `0x2c` CS 2 (valid) and `0x2c` CS 1 (the
  optical rate), which the firmware polls from the receiver.
- A host write raises the event `01 00 00 28` like any other storage write
  (§11); a change of the optical validity or rate raises `02 00 00 2c` or
  `01 00 00 2c`.

**What the vendor app does.** It keeps a preferred clock, internal or
optical, and re-evaluates it when the preference changes, when the host rate
changes, on connect and on every clock event:

1. The target is the preferred source.
2. An external target is selected only if it is valid (`0x2c` CS 2 = 1)
   **and** its rate (`0x2c` CS 1) equals the host rate (`0x29` CS 1).
3. Otherwise, if the current source is not Internal, Internal is selected.

Its two messages are "Clock Source Invalid", when the preference is Optical
and the input is not valid, and "Mismatched Sample Rates", when it is valid
at another rate.

**The preconditions for a write of `0x28` CS 1** (from the two above):

- the value is 1 or 2;
- 2 only while `0x2c` CS 2 = 1 and `0x2c` CS 1 = `0x29` CS 1;
- while the selector is 2, on every `0x2c` event: write 1 at once when valid
  drops or the rates differ;
- GET `0x28` is never taken as the clock in use.

Other facts:

- The kernel also owns this register: the ALSA control "Audient Clock
  Selector Clock Source" writes it, and `snd-usb-audio` sets the rate. A
  write by the kernel arrives as the event `01 00 00 28`.
- The firmware accepts only rates that divide 22 579 200 or 24 576 000, and
  only one different from the current rate. The current rate also reads as
  `0x3e` CS 0. Firmware code.
- Around a rate change the vendor app sets the talkback source to none and
  restores it afterwards. It does not rewrite the matrix, routing or the
  monitor section after a rate change (§12).

### Optical input: ADAT or S/PDIF (IT 1, CS 0)

| What | Value | Source | Hardware |
|---|---|---|---|
| Write | SET unit `0x01`, CS 0, CN 0, 4 bytes: first byte 0 ADAT, 1 S/PDIF | vendor app, firmware code | firmware, with the selector on 1 |
| Read | GET unit `0x01`, CS 0, CN 0, 4 bytes; the storage | firmware code | — |

Firmware code: the first data byte goes to the storage, and the apply tick
passes it to the optical receiver. An unchanged mode does nothing; a new one
resets the receiver, and the digital slots are silent until it has data
again. The path does not touch the selector, the rate or the converters.

The reset costs the receiver its lock for a moment. With the selector on
Internal that changes nothing in the clock. With the selector on Optical the
reference falls back to the timer and returns when the receiver locks again:
the mode is written only with the selector on 1.

Where the digital channels appear (firmware code): the receiver fills eight
slots, source codes `0x08..0x0f` (§8).

| Mode and rate | Slots |
|---|---|
| ADAT, 44.1/48 kHz | ADAT 1–8 in `0x08..0x0f` |
| ADAT, 88.2/96 kHz (SMUX) | four channels in `0x08..0x0b`, zeros above |
| S/PDIF | L in `0x08`, R in `0x09`, zeros in `0x0a..0x0f` |
| no signal, or just after a mode change | all eight are zero: exact digital silence |

The firmware's channel names agree: `SPDIF-1/ADAT-1`, `SPDIF-2/ADAT-2`,
`ADAT-3` … `ADAT-8`. That the first slot is ADAT channel 1 is an
**inference** from the decoder order and these names.

## 7. Mixer matrix: MU 60 (`0x3c`)

| What | Value | Source | Hardware |
|---|---|---|---|
| Cell write | SET `0x3c`, CS 1, CN = `6·row + column`, CN 0..95 | vendor app, firmware code | loopback |
| Value | int16 dB × 256; `0x8000` is silence | firmware code | loopback: sends of 0 / −6 / −12 dB gave exactly those levels on the buses |
| Range | the vendor app clamps to [−128, +6] dB | vendor app | — |
| Rows (inputs) | 0 Mic 1, 1 Mic 2, 2..9 Digital 1..8, 10..15 DAW 1..6 | vendor app | loopback: DAW 5 is row 14; music from the computer is rows 10 and 11 |
| Columns (buses) | 0 Main L, 1 Main R, 2 Cue A L, 3 Cue A R, 4 Cue B L, 5 Cue B R | vendor app | loopback |
| Row → source code | rows 0..9 → codes 6..15, rows 10..15 → 0..5 | vendor app, firmware code | — |
| Read | the shadow (§4) | firmware code | read |

**Pan.** There is no pan control: a stereo bus has two cells per input. The
vendor app's law, with p ∈ [0, 1] and 0.5 the center:

- k = 2 − 4·10^(−0.3) ≈ −0.00475;
- L = 20·log10((1−p)(1−k·p)), R = 20·log10(p(1−k(1−p))); at the center both
  are −6.02 dB;
- cell = clamp(level + pan, −128, +6) dB.

**Mute and solo** are not registers either. The vendor app mutes a channel
by writing −128 dB to every cell of its row, and solos by writing −128 dB to
the **Main** cells of every channel that is not soloed; the cue mixes are
untouched. Solos add up. In a linked pair mute and solo apply to both
channels, and the pans go hard left and right.

Firmware code: each bus sum hard-clips at 24-bit full scale before its
master. There is no limiter.

## 8. Routing: XU 51 (`0x33`) and recording XU 52 (`0x34`)

| What | Value | Source | Hardware |
|---|---|---|---|
| Outputs | SET `0x33`, CS 6, CN = output channel 0..5, 1 byte = source code | vendor app, firmware code | listening: another program wrote CN 0..5 on the card and the selected sources were heard |
| Output channels | 0/1 Line 1–2, 2/3 Line 3–4, 4/5 headphones | vendor app | — |
| Recording to USB | SET `0x34`, CS 6, CN = record channel 0..11, 1 byte | vendor app, firmware code | loopback: CN 10 |

Firmware code. Tile 1 keeps one array of the current samples, indexed by
source code, and three things read it: the output table, the record table
and the matrix rows. No lookup singles out any code. The output taps are
read once per sample before that sample's monitor pass: the mixer adds one
sample of latency.

| Code | What it is | Hardware |
|---|---|---|
| `0x00..0x05` | DAW 1..6 directly | loopback: each code carries its own DAW with no level change |
| `0x06`, `0x07` | Mic 1, Mic 2 after the FU 11 gain and polarity | loopback: the noise of Mic 1 and Mic 2; each rises by 10 dB with its own boost |
| `0x08..0x0f` | the eight digital slots after the FU 11 gain and polarity: ADAT 1..8, or S/PDIF L/R in `0x08/0x09` (§6) | firmware: the same table and input path as `0x06/0x07`; loopback: silent without an optical source |
| `0x10`, `0x11` | **not inputs.** FU 11 channels 11–12 hold the previous sample of outputs 1/2 (**inference**). Routed to Line 1/2 they would loop through a one-sample delay | never written; the vendor app does not write them |
| `0x12`, `0x13` | Main L/R: the bus before the monitor section. L has no master, R is after FU `0x0c` CN 2 (§9) | loopback |
| `0x14`, `0x15` | Cue A L/R after the master | loopback |
| `0x16`, `0x17` | Cue B L/R after the master | loopback |
| `0x18` | mono sum of Main, 0.501·(L+R), after the masters | loopback; the vendor app does not write it |
| `0x19` | mono sum of Cue A | loopback |
| `0x1a` | mono sum of Cue B | loopback |
| `0x1b`, `0x1c` | speakers L/R: Main (or the soloed cue) after polarity, mono, the monitor level, DIM and CUT; zero under ALT | loopback |
| `0x1d`, `0x1e` | second speakers L/R: the same feed under ALT, after alt trim; zero without ALT | loopback |
| `0x1f`, `0x20` | headphone feed L/R: Main (or the soloed cue) after polarity and mono, without the monitor level, DIM, CUT and ALT | loopback |
| `0xff` | "no source" in the vendor app | loopback: not silence but a constant 0.25 (−12 dBFS DC) on the record channel. Never written |

The exact monitor math is in §9. A monitor control changes its codes
wherever they are routed, a record channel included; nothing in the monitor
section touches `0x00..0x1a`.

**There is no silent code**: an output or a record channel cannot be turned
off by routing.

What the vendor app writes. Each output pair has one source for the pair, or
a source per side:

| Source in the vendor app | Line outputs | Headphones | `0x34` |
|---|---|---|---|
| DAW THRU | code = output channel (output n plays DAW n+1; no other pair can be chosen) | the same | the code of the input or DAW channel |
| Main | `0x1b` / `0x1c` | `0x1f` / `0x20` | `0x12` / `0x13` |
| Alt | `0x1d` / `0x1e` | `0x1d` / `0x1e` | — |
| Cue A | `0x14` / `0x15` | the same | the same |
| Cue B | `0x16` / `0x17` | the same | the same |
| Cue A / Cue B on one side | the mono sum `0x19` / `0x1a` | the same | — |
| Main, Alt on one side | that side's code of the row above | the same | — |
| none | `0xff` | `0xff` | `0xff` |

A cue or a DAW pair on a line output bypasses the monitor section, and with
it the knob, CUT, DIM and ALT. The vendor app asks before DAW THRU ("without
any volume control") and not before a cue.

Record channels 0..9 always carry the inputs. Channels 10/11 (USB 11–12) are
the loop-back; the vendor app offers DAW 1+2, 3+4, 5+6, Main, Cue A and
Cue B for them.

The factory tables, which are also what tile 1 starts with (§12):

- `0x33`: `0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20` (Main, Alt, Main).
- `0x34`: channels 0..9 → codes 6..15, channels 10/11 → `0x12/0x13`.

## 9. Monitor section, bus masters and outputs

### XU 54 (`0x36`)

Firmware code. wValue = CS << 8 | CN. A **storage** control is written to
the state storage; the next apply tick raises its event and passes the value
to tile 1 (§11). A **direct** control goes to tile 1 at once, with no
storage and no event.

| CS | CN | Type | Parameter | In the firmware | Vendor app | Hardware |
|---|---|---|---|---|---|---|
| `0x12` | 0 | int16 dB × 256 | monitor level; the knob turns the same one | storage | [−128, 0] | loopback: exact; does not act on the headphones |
| `0x04` | 0 | u8 | cut | storage | | loopback: silences the speakers, headphones unchanged |
| `0x05` | 0 | u8 | dim | storage | | loopback: ≈ −14 dB on the speakers at depth −15, headphones unchanged |
| `0x06` | 0 | int16 dB × 256 | dim depth | storage | [−128, 0], default −15 | loopback: the read matches the write |
| `0x0c` | 0 | u8 | active output: 0 main, 1 alt | storage | | loopback: ALT moves the sound from `0x1b/0x1c` to `0x1d/0x1e` |
| `0x17` | **1** | int16 dB × 256 | alt trim; a write with another CN is ignored | storage; applied only up to +6 dB | [−12, +12] | loopback: −6 dB works and reads back |
| `0x00` | 0 | u8 | mono on | storage | | loopback: acts on the speakers and the headphones |
| `0x01` | 0 | u8, 0..2 | mono mode: 0 the mono sum on both sides, 1 on the **left output only**, 2 on the **right output only**, the other side silent | direct, no range check | "Mono Mode Left / Centre / Right" → 1 / 0 / 2 | loopback, which did not tell this from "the left input only" (§15) |
| `0x03` | 0 | u8 | polarity ("Mono + Polarity") | storage | | loopback: both speakers play (L−R)/2; turning it on sets mono (CS 0 reads 1, its flag rises), turning it off returns mono to what it was |
| `0x07` | 0 | u8 | talkback on | storage | | firmware; loopback: after writing 1 it read 0 (§15) |
| `0x08` | 0 | u8 | talkback source: the source code of a matrix row (Mic 1 `6`, Mic 2 `7`, Digital `8..15`, DAW `0..5`), `0xff` none | storage | | firmware; loopback: reads 0 after a write |
| `0x10` | k | int16 | mode of function key k; the iD14 MKII has one key, CN 0 | storage | | firmware |
| `0x15` | 0 | u8 | cue solo: `0` off, `1` Cue A, `2` Cue B | direct, no range check | | loopback: the speakers (after the monitor level) and the headphone feed play Cue A or B instead of Main; reads back; no flag |
| `0x18` | 0 | 4 zero bytes | "store standalone state" | sets a parameter nothing reads; nothing is written to flash | not offered for the iD14 MKII | never sent |
| `0x19` | 0 | u8 | monitor mix mode | the unit does not know it (§3) | off on the iD14 MKII | read: an empty reply |
| `0x11` | 0 | | — | stored and readable, used by nothing | | never sent |
| others | | | | a SET does nothing | | |

### What the monitor section does to the sound

Firmware code, once per sample. The multiplies do not saturate.

```
s = cue solo                          // 0 Main, 1 Cue A, 2 Cue B
L, R = that bus: 0x12/0x13, 0x14/0x15, 0x16/0x17
if polarity: L = −L
if mono:
    m = 0.501·(L + R)                 // −6 dB
    mode 0: L' = m, R' = m
    mode 1: L' = m, R' = 0
    mode 2: L' = 0, R' = m
    other : L' = m, R' = R
else: L' = L, R' = R
0x1f = L'; 0x20 = R'                  // headphone feed
if cut: 0x1b..0x1e = 0
else:
    g = monitor level, ramped
    if dim: g = g · dim depth
    if alt: g = g · alt trim
    if not alt: 0x1b = g·L', 0x1c = g·R', 0x1d = 0x1e = 0
    else:       0x1b = 0x1c = 0, 0x1d = g·L', 0x1e = g·R'
```

| Control | Acts on |
|---|---|
| monitor level, DIM, CUT, ALT, alt trim | `0x1b..0x1e` only |
| cue solo, mono, mono mode, polarity | `0x1b..0x20`: the speakers and the headphone feed |
| headphone volume and mute | the headphone converter only (below) |

- **Monitor level** and **dim depth**: tile 1 applies a value of about
  −129 … +1 dB and ignores any other, which then stays in the storage only.
  A level change is a linear ramp over 512 samples; DIM, CUT and ALT switch
  at once.
- **Polarity**: on saves mono and sets polarity and mono; off restores mono.
  L is negated before the sum, so mode 0 gives 0.5·(R−L) on both sides. A
  mono SET is ignored while polarity is on; the resulting mono is copied
  back to the storage, which raises the mono flag.
- **Mono mode** 1 and 2 put the mono sum on one output and silence the
  other. With a tone in the left channel only, the code gives −6 dB on the
  left output and silence on the right in mode 1, and the reverse in mode 2.
- **Unchecked values** (all inside the ranges of §3): cue solo indexes the
  table of bus pairs and must be 0..2; ALT indexes the trims and must be
  0/1; mono mode 3 or more gives "left = mono, right = original"; the
  talkback source is a store index (below). Whether an out-of-range cue solo
  or ALT faults tile 1 is not known.
- There is no limiter and no processing beyond the matrix: bus sums
  hard-clip at 24-bit full scale (§7), every other gain is a non-saturating
  multiply.

### Talkback

Firmware code. Talkback is not a bus and has no level: it is a gate on one
matrix input.

- CS 8 sets the source; the power-on value is "no source".
- CS 7 sets talkback on or off. Turning it on saves DIM and sets DIM;
  turning it off restores DIM. The firmware then copies DIM back to the
  storage, so **talkback raises the DIM flag** `05 00 00 36`, and GET CS 5
  reads 1 while talkback is on.
- The gate runs once per sample before the mixes: while talkback is off and
  a source is set, the source's sample is zeroed.

So:

- with a source set and talkback off, the source is **cut from every mix**;
  with talkback on it is heard in the mixes where its matrix row has a send,
  and nowhere else;
- with no source, talkback on only turns DIM on;
- the input meter is taken before the gate (§10): a gated source still shows
  its level;
- a record channel fed from an input code is not affected: the inputs are
  rewritten every sample before the next gate. A DAW channel as the source
  is zeroed on a record channel routed to its code (**inference** from the
  order of the threads); an output that plays that DAW code directly was not
  traced.

Reading: CS 8 always reads 0. CS 7 reads the monitor state: by the code it
reads 1 from the apply tick after the SET, at most 40 ms later. A loopback
test read 0 after writing 1 and did not record the timing; the only
explanation the code allows is a read inside the 40 ms window (§15).

**The source is a store index with no bounds check.** The gate zeroes one
word at `samples[source]` for any value 0..254 (`0xff` is skipped). What a
wrong value zeroes on every sample:

| CS 8 | What sits there on tile 1 | Effect |
|---|---|---|
| 0–15 | the matrix inputs | the legitimate use |
| 16–33 | bus outputs, mono sums, monitor outputs | probably rewritten by the mix each sample (**inference**) |
| 34–45 | the record table | a record channel takes code 0, DAW 1 |
| 46–51 | the output table | an output plays code 0, DAW 1, **past every volume control** |
| 52–147 | the matrix weights | a send is muted |
| 148–153 | the six bus masters | a bus goes silent |
| 154–195 | the meter peaks and the output taps | meters only |
| 196–230 | the monitor state | for example the source itself |
| 231–254 | state of other tasks | unknown; a hang cannot be excluded |

Hence the range in §3: CS 8 ∈ {0..15, `0xff`}, CS 7 ∈ {0, 1}.

After power-on the storage and tile 1 start from different defaults (§12):
the storage holds source 0, tile 1 holds no source, and the storage skips a
write that does not change the stored byte. So **a first SET CS 8 = 0
(DAW 1) after power-on is not applied**: tile 1 keeps "no source". The
source is therefore written as `0xff` and then, at least one apply tick
later, as the wanted code; two writes inside one tick that end on the old
byte are not applied either.

The vendor app: Talk is a latching button that writes CS 7. It sets the
source to `0xff` when the source is a digital channel that no longer exists
(inputs 3–8 in S/PDIF, 5–8 in ADAT above 48 kHz) and around a rate change
(§6).

### The function key

`0x36` CS `0x10` CN 0, int16, exactly 2 bytes (§3). The firmware stores the
mode and, beside it, the key's on/off state, which CN 1 would overwrite.

Modes in the vendor app: `−1` scroll control, `0` Mono, `3` Mono + Polarity,
`5` Dim, `7` Talkback, `0x0c` ALT. One key, factory mode −1, no
restrictions.

A press (firmware code; the handler acts on the press edge only):

- mode −1: the knob becomes a scroll wheel; no flag;
- any other mode: the key toggles its on/off state, and the new state is
  written to the storage slot of the mode's target:

| Mode | What the key toggles |
|---|---|
| 0 | mono |
| 3 | polarity |
| 4 | cut |
| 5 | dim |
| 7 | talkback |
| 8 | the talkback source, with 0/1: meaningless |
| `0x0c` | alt |
| any other | nothing: only the key's LED changes |

- A host write of the mode sets the key's state to the target's current
  state, and every apply tick realigns it, so the key always toggles
  relative to the real state. A mode other than −1 returns a scrolling knob
  to the monitor role.
- The host sees a press only through the flag of the register it toggles;
  talkback mode adds the DIM flag, polarity mode may add the mono flag. The
  key's own state flag reads as `ff 00 00 ff` (§11).
- The mode is not kept in flash: power-on gives −1, a replug without
  removing power keeps it. It cannot be read, so the host writes it on
  connect.

Only −1, 0, 3, 5, 7 and `0x0c` are written.

### The knob and the unit's buttons

Firmware code:

- The knob has a role: monitor, scroll or headphones; monitor after
  power-on (**inference**). The role cannot be read over USB; it shows in
  which event arrives (§11).
- The unit's buttons: speakers role, headphones role, the function key, and
  the knob press: cut in the monitor role, headphone mute in the headphones
  role. The role buttons raise no flag. The unit has no ALT, DIM or mono
  button: those are reachable only through the function key.
- A turn writes the storage of the monitor level (`0x36` CS `0x12`) or of
  the headphone volume (FU `0x0a` CN 5, and CN 6 through the pair link) the
  way a host SET does: the event and the effect follow at the next apply
  tick. The knob clamps its value in both roles; 0 dB is the top.
- In the scroll role the turn goes to the HID interface and raises no flag.
- The LEDs for CUT and headphone mute are refreshed only while the LED ring
  is not showing a level, so they can lag a host write.

### Bus masters: FU 12 (`0x0c`)

Firmware code. A SET writes the shadow and the multiplier of master CN−1 on
tile 1; CN 0 writes the shadow only.

| Master | Where tile 1 uses it | Hardware |
|---|---|---|
| CN 1 | **nowhere.** Main L is stored as the mix, with no multiply | — |
| CN 2 | **Main R** is multiplied by it. It is audible wherever Main R goes: `0x13`, the mono sum `0x18`, the headphone feed R, the speakers R, and it scales the Main R meter | firmware. A loopback note, "no effect on `0x12` or the headphone feed, only the Main meter moves", probed one side (§15) |
| CN 3/4, 5/6 | Cue A and Cue B, L/R | loopback: −20 dB on the master is −20 dB on the bus and its mono sum |

- Main has no master the product can use: L has none. CN 1 and CN 2 are kept
  at 0 dB and never written with anything else.
- The vendor app writes masters only for Cue A and Cue B, as int16 dB × 256
  in [−128, 0]; its factory value for them is −128 dB.
- The kernel's control "Monitor Mix Playback Volume" covers CN 1..4 (§2): a
  write there can attenuate Main R.
- Read: the shadow (§4). The firmware does not know CS 1 on FU 12.

### Outputs: FU 10 (`0x0a`)

Firmware code. CS 2 and CS 1 go to the storage, and the apply tick splits
them by channel:

| CN | CS 2 | CS 1 |
|---|---|---|
| 1, 2 | **the monitor level**, the same as `0x36` CS `0x12`, past its storage | **CUT on tile 1**, past its storage |
| 3, 4 | volume of the Line 3/4 converter | its mute |
| 5, 6 | volume of the headphone converter | its mute |

- CN 1/2 are not line volumes. They are never written (§3), and no test ever
  wrote them. A write would leave the storage and tile 1 apart: a later SET
  of `0x36` CS `0x12` with the stored value is skipped as "no change".
- The converter volume runs in 0.5 dB steps down to −127 dB, and `0x8000`
  is −127.5 dB; the mute is one bit. Both sit after the `0x33` routing: they
  act on whatever the output plays and on nothing else. The Line 1/2
  converter has no volume the host can reach.
- The last volume and mute are reloaded into the converters after a rate
  change.

| Parameter | Request | Source | Hardware |
|---|---|---|---|
| Headphone volume | SET FU `0x0a`, CS 2, CN 5; int16 dB × 256, clamped by the firmware to [−128, 0]; the pair link, on after power-on, repeats the write on CN 6 | vendor app | loopback: the write is accepted, the read returns what was written; the effect is firmware code |
| Headphone mute | SET FU `0x0a`, CS 1, CN 5, u8 | vendor app | loopback: mute on CN 5 also turns on CN 6; the effect is firmware code |
| Read | CS 2 is the shadow, CS 1 is the storage (§4) | firmware code | loopback |

- This is the parameter the knob turns in its headphones role; a knob press
  in that role changes headphone mute.
- CN 0 changes only the shadow.
- The headphone event arrives with index 4 (the output, from zero), while
  the register is CN 5.

## 10. Meters

GET MEM on `0x3c`, wValue = block number.

| wValue | Length | Contents | Where tile 1 takes it (firmware code) | Hardware |
|---|---|---|---|---|
| 0 | 32 | level per matrix row, 16 words uint16 LE: 10 inputs, then 6 DAW | inputs: the peak **after gain and polarity, before the talkback gate**; DAW: the peak of the playback from USB | read, loopback |
| 1 | 12 | level of the six buses: 0/1 Main, 2/3 Cue A, 4/5 Cue B | the peak of the clipped bus: Main L before any master (it has none), Main R and the cues after their master | read, loopback |
| 2 | 16 | input clip flag, a byte per row | below | read |
| 3 | 6 | bus clip flag, a byte each | below | read |

- A level word is linear, full scale = 65535: dB = 20·log10(raw / 65535).
- **Every read clears what it returns.** The input and DAW peaks are zeroed
  on each GET; the bus block returns the maximum since the last host read
  and clears it. A value is the peak since the previous read, so a second
  reader takes peaks away from the first. Firmware code.
- **Clip**: the flag is "six or more consecutive samples at full scale",
  latched until read; the read returns it and clears it. The host has to
  keep a clip it has seen. Firmware code.
- There are no meters for the monitor outputs, the headphones or the record
  channels.

Hardware test (loopback): the scale is dBFS, sends of −6 and −12 dB matched
the meter to within 0.1 dB; the bus meter sits after the master. The peak
was seen to hold for about a second; the firmware code has no hold for the
input and DAW peaks, so its source is not known (§15).

The vendor app reads the four blocks every 50 ms. It draws −66..0 dB with a
peak hold of about 2 s, keeps a clip until a click, and a click on any clip
LED clears them all, in the app only.

## 11. Events: XU 62 (`0x3e`) CS 6

Firmware code.

- GET `0x3e`, CS 6, CN 0, 4 bytes.
- The card keeps a **set of "changed" flags**, one per storage parameter.
  The GET finds the lowest flag set, clears it and returns its parameter.
- The read is destructive. Repeated changes of one parameter collapse into
  one event. The order is by parameter number, not by time.
- Format: `b0` = CS, `b1` = index within the category (from zero), `b2` = 0,
  `b3` = unit.
- An event carries no value: the parameter is read again after it.
- **No events** is decided by `b3 = 0xff` alone. By the code the empty reply
  is `ff ?? 00 ff`, with a stale byte as `b1`; a hardware test recorded
  `00 00 00 ff` (§15).
- A reply with `b3 = 0xff` is not always the end: the flag of the function
  key's on/off state reads as `ff 00 00 ff`, and flags behind it can still
  be set. A reader that stops there gets them at its next poll and loses
  none.
- There is one reader. A second reader takes events away from the first.

**The apply tick.** A host SET, a knob turn and a button press all write the
state storage the same way. Every 40 ms a task on tile 0 finds what changed
in the storage, raises its flag and applies it to tile 1 in the same pass;
it runs until nothing differs. So:

- a flag appears at the first tick after the change, **up to 40 ms after a
  SET**, together with the effect;
- a write of the value the storage already holds raises no flag and applies
  nothing (hardware test: alt trim written with its own value, no event);
- two writes of one parameter inside a tick that end on the old value raise
  nothing;
- side effects of the apply, DIM after talkback and mono after polarity, are
  storage writes too and raise their own flags;
- the power-on values are marked as applied without being sent to tile 1
  (§12).

A hardware test saw the flag of a host write "at the next request after the
SET" on `0x36` CS 0, 3, 4, 5, 7, 8, `0x0c` and did not record the delay
(§15).

The storage is keyed by (category, index, parameter), and an event names its
parameter like this:

| Storage category | Unit `b3` | CS `b0` | `b1` |
|---|---|---|---|
| 1 outputs | `0x0a` | volume → 2, mute → 1 | output 0..5 (headphones = 4) |
| 2 optical and external clock | the optical mode → `0x01` CS 0; otherwise `0x2c` | rate → CS 1, validity → CS 2 | 0 |
| 3 system | clock selector → `0x28` CS 1; function key mode → `0x36` CS `0x10`; others → `ff .. .. ff` | | 0 |
| 4 monitor | `0x36` | the CS of the control: 0, 3, 4, 5, 7, 8, `0x0c`, `0x12`, 6, `0x17` | 0 |

What each action on the unit returns:

| Source on the unit | Event |
|---|---|
| Knob turn, monitor role | `12 00 00 36` |
| Knob turn, headphones role | `02 04 00 0a`, then `02 05 00 0a` through the pair link |
| Knob turn, scroll role | nothing |
| Knob press, monitor role (cut) | `04 00 00 36` |
| Knob press, headphones role (mute) | `01 04 00 0a`, then `01 05 00 0a` |
| Speakers or headphones role button | nothing |
| Function key, mode −1 | nothing |
| Function key, another mode | `ff 00 00 ff` and the flag of the target: mode 0 → `00 00 00 36`, 3 → `03…` (and `00…` if mono changed), 5 → `05…`, 7 → `07…` and `05…`, `0x0c` → `0c…` |

- Other sources: a rate change, clock validity, the optical receiver's rate,
  and **host writes**, the daemon's own included. A host write of the
  function key's mode raises `10 00 00 36` (never re-read, §3) and, when the
  key's state realigns, `ff 00 00 ff`. Talkback on or off raises `07…` and
  `05…`.
- Mono mode and cue solo (CS 1, `0x15`) raise nothing: they bypass the
  storage.
- The inputs (FU `0x0b`) raise no events.

The vendor app reads one event every 5 ms and re-reads the parameter that
arrived: on `0x36` the level, the buttons and the function key (the GET §3
forbids); on FU `0x0a` CS 1 or 2 of the headphones; on FU `0x0b` gain and
polarity; on the clock selector, which re-evaluates the preferred clock
(§6).

## 12. Power, sleep, rate change and connection

### What the card stores

Firmware code:

- **Settings are not kept in flash.** The flash is touched only by the
  firmware update. All state lives in RAM.
- **A USB reset and a reconnection without removing power** do not touch the
  state.
- **A rate change keeps everything**: the matrix, routing, the record table,
  the masters, input gain and polarity and the monitor state. The converters
  are re-initialized and reloaded with their last volume and mute, so
  headphone volume and mute survive too. That nothing restarts tile 1 on a
  rate change is an **inference**: no such path was seen.

### Power-on

Firmware code. The two tiles start from independent defaults and nothing
synchronizes them: the storage's factory values are marked as already
applied, and the shadows are filled without a word to tile 1.

| Thing | GET after power-on | Live on tile 1 and the converters |
|---|---|---|
| `0x33` routing | `01..06` | `1b 1c 1d 1e 1f 20`: Line 1/2 speakers, Line 3/4 second speakers, headphones on the headphone feed |
| `0x34` record | `07..0f, 12, 13, 12` | `06..0f, 12, 13`: the inputs, then Main L/R |
| matrix | −128 dB everywhere, cells 0 and 7 at 0 dB | DAW 1 → Main L and DAW 2 → Main R at 0 dB, every other cell silent |
| FU `0x0c` masters | `0x8000` | 0 dB on all six |
| FU `0x0b` gain, polarity, mute | 0 | unity, off, off |
| monitor level | −128 dB | −128 dB |
| dim depth, alt trim, cut, dim, mono, polarity, ALT, cue solo | −15 dB / 0 / off | the same |
| talkback on / source | 0 / 0 | off / none (§9) |
| FU `0x0a` CN 5/6, headphones | `0x8000` | −127.5 dB |
| FU `0x0a` CN 3/4, Line 3/4 | `0x8000` | 0 dB |
| rate, clock selector, optical mode, function key | 44 100 / 1 / ADAT / −1 | the same |

So the live state after power-on is the vendor app's factory patch, and
**nothing is audible**: the monitor level is −128 dB, ALT is off and the
headphones are at −127.5 dB. Sound starts when the host or the knob raises
the monitor level or the headphone volume.

**How to recognize a card after power-on**: the shadows hold the
initialization pattern. GET `0x33` CN 0..5 returns `01..06`, GET `0x34`
CN 0..11 returns `07..0f, 12, 13, 12`, the FU `0x0c` masters return
`0x8000`. Hardware test: read.

### What the vendor app writes on connect

1. Always: the optical mode S/PDIF and the factory routing of each output
   pair. It reads the monitor section and the inputs from the card (§4).
2. With saved state: the matrix, the Cue A/B masters, the monitor section
   (cut, dim, dim depth, main/alt, talkback source, alt trim, mono mode,
   headphone mute, the function key), the optical mode, `0x33` routing, the
   preferred clock and the loop-back (`0x34` CN 10/11).
3. Without saved state: its factory values. Every send is −128 dB except
   DAW 1/2 into Main at 0 dB, hard left and right; the cue masters, the
   monitor level and the headphone volume are −128 dB; the switches are off;
   the talkback source is none; the dim depth is −15 dB; routing as in §8.
   Written in full, this set silences the outputs.

**The vendor app never writes the monitor level, headphone volume, mono on,
polarity, talkback on or cue solo on connect:** they stay as they are on
the card, and they are not in its presets either. It rewrites routing, the
matrix and the masters in full on every connect. It has no handling of
sleep of its own.

A preset or saved state of the vendor app holds: per input its mode, name,
mute, boost, polarity and the volume and pan per mix; the cue masters; the
monitor controls of step 2; the optical mode, the preferred clock and the
routing of each output pair; the loop-back; the sample rate.

## 13. Verification

A code is written to the card only when the profile marks it verified
(`profiles.md` §2). The result of a verification is the "Hardware" column of
the tables in §1–§10 and the `verified` entry of the profile.

### Methods

| Method | What it is |
|---|---|
| `read` | only GETs of §3. Proves the read, not the effect of a write |
| `loopback` | the closed loop with no cables: a 997 Hz tone goes into a Computer channel through the card's raw PipeWire node (`alsa_output.hw_iD14_0`, 6 channels), all 12 record channels are captured from `alsa_input.hw_iD14_0`, the source of record channel 11 (`0x34` CN 10) is switched to the code under test, and the tone level is measured with a Goertzel filter. The PipeWire profile does not change and sound in other pairs keeps playing. Afterwards `0x34` CN 10 returns to what it carried. The loop has **one** probe channel: a result holds for the code probed and says nothing about its other side |
| `jumper` | a cable from Line out or Phones to inputs 1–2: for what sits after the output routing, the converters |
| `usbmon` | the vendor app in a Windows VM with the card passed through, captured on the host. While the VM owns the card the daemon is silent |
| `listening` | a write by another program on the card, and the result was heard. This is how register `0x33` is verified: no test writes what someone may be listening through. Its codes are verified by `loopback` on `0x34`, which shares the code table (§8) |
| `firmware` | no card test: the path of the request was read in the firmware 1.1.2 code from the USB handler to the sample it changes, with every range check on the way, and the vendor app code that sends it was read too. The proof holds for the values it covers and for this firmware version |

Verified by `firmware`: input polarity on CN 1..10 (§5), the digital codes
`0x08..0x0f` (§6, §8), the optical mode with the selector on Internal (§6),
the clock selector under its preconditions (§6), talkback with its ranges
and the function key modes −1, 0, 3, 5, 7, `0x0c` (§9), the effect of
headphone volume and mute (§9), the reads of the monitor buttons and the
flags from the knob and the unit's buttons (§4, §11).

Never written by any test: FU `0x0c` CN 1/2 with anything but 0 dB, FU
`0x0a` CN 1..4, the routing code `0xff`.

### Timeouts on the card

Every request that timed out on a card is recorded here with what was sent
before it: the record tells a bounds-check stop from a zero-length wait
(§3). The transport writes the reason and the last 64 requests into the log
and into `$XDG_RUNTIME_DIR/audient-desk/halted-<bus address>`.

| Date | Request | Before it | Result |
|---|---|---|---|
| 2026-12-06 | GET `0x33` CS 6 CN 6, wLength 1 | not recorded | bounds check: `EPROTO` on every request; a USB reset dropped the card from the bus; a replug restored it |

## 14. Firmware update

Firmware code and vendor app. Hardware test: the entry into update mode, a
full write of 1.1.2 and its read-back passed on a card, after a revert to
the factory image; the exit after a write and the boot of the new image are
open (§15).

### The file

The vendor ships a `.img` container for 1.1.x and bare `.bin` payloads for
1.0.x.

| Offset | Type | What |
|---|---|---|
| `0x00` | 16 bytes | the signature `AUDIENT_FIRMWARE` |
| `+0x00` after it | u32 | header size: the records start at this offset after the signature |
| `+0x04` | u16 | VID |
| `+0x06` | u16 | PID |
| `+0x08..+0x0a` | 3 × u8 | version |
| `+0x0b` | u8 | number of records |
| `+0x0c` | u32 | record stride |
| records | 2 × u32 | offset of the payload from the start of the file, and its size |

The 1.1.2 file has one record: the payload starts at `0x28` and is
`0x13b00` bytes long, to the end of the file. The vendor app checks the
signature and the VID/PID before it sends anything.

The payload is the image as the flash stores it: every byte has its nibbles
swapped (`0xab` is stored as `0xba`). After the swap the first word is the
image tag `0x0FF51DE`, and the word at offset 16 is the image size
(`0x13ab8` in 1.1.2). The payload is longer than the image: the tail is
alignment zeros.

**Only the payload is sent**, as it is in the file: not swapped back, not
decompressed. A `.bin` is sent whole.

### DFU in the firmware

Firmware code. The card has its own DFU state machine on interface 4. Its
functional descriptor says: download and upload, manifestation tolerant,
**wTransferSize 64**, DFU 1.1. A DFU request is a class request with
wIndex = 4.

| bRequest | Action |
|---|---|
| 0 DETACH | arms a detach window that comes out in nanoseconds: DETACH and a USB reset cannot enter update mode |
| 1 DNLOAD | in `dfuIDLE` with data: begins the write and takes the block; in `dfuDNLOAD-IDLE`: a block, or with length 0 the end of the write. Otherwise an error. **wValue is not read**: the data are a byte stream, any block of 1..64 bytes is taken. One packet is read: a block above 64 bytes stops the card (§3) |
| 2 UPLOAD | in `dfuIDLE`: starts reading the update image; in `dfuUPLOAD-IDLE`: goes on. A reply is min(64, remaining) bytes; **wLength and wValue are ignored**. The state stays `dfuUPLOAD-IDLE` after the last block |
| 3 GETSTATUS | 6 bytes; bStatus is always 0, the poll timeout 0; byte 4 is the state **after** the transition `DNLOAD-SYNC → DNLOAD-IDLE` or `MANIFEST-SYNC → dfuIDLE`. Busy states are never reported: writing is synchronous |
| 4 CLRSTATUS | `dfuERROR → dfuIDLE`, otherwise an error |
| 5 GETSTATE | 1 byte |
| 6 ABORT | → `dfuIDLE` from any state |
| `0xf0` | chip reset after the reply |
| `0xf1` | deletes every update image, inside the request, with **no version check**. The running image keeps running until a reboot |
| `0xf2` | sets a flag in RAM and resets the chip: it starts in update mode |
| `0xf3` | clears the flag and resets: it starts in normal mode |

Writing to flash:

- The write keeps the factory image and replaces the update image, or adds
  one. An image is at most `0x20000` bytes.
- **The erase of the whole update area runs inside the first DNLOAD**,
  before its status stage: that request lasts as long as the erase. A flash
  error there is an endless loop that no USB reset breaks; a power cycle
  then boots the factory image, or the old update if the erase had not
  begun.
- The end of the write pads the last flash page with stale bytes. No write
  error is reported: GETSTATUS says success either way, so only a read-back
  proves the write.

UPLOAD past the end of the image, with no update image, or after a failed
flash connect makes the device stream stack memory: the host sees a stop of
the zero-length kind (§3). A second full UPLOAD needs ABORT first. An UPLOAD
with wLength below the block the device sends loses that request.

At boot the loader picks the newest valid update image, otherwise the
factory one; this is the chip vendor's scheme, and the loader is not part of
the image, so that an interrupted write falls back to the factory image is
an **inference**. A torn update cannot be excluded as a risk. Hardware test:
the factory image accepts `0xf2` and a write, so a card on the factory image
can be updated again.

### Entry and exit

- **Entry: `0xf2`** (bmRequestType `0x21`, wValue 0, wIndex 4, wLength 0).
  After the reboot the card enumerates with the same VID/PID and no audio
  interfaces.
- **Exit: `0xf3`.** `0xf0` reboots without clearing the flag, into update
  mode again.
- **The flag is in RAM.** It survives a chip reset and a USB reset and is
  lost with power: a card left in update mode comes up in normal mode after
  a replug that cuts power.
- In normal mode ABORT, or CLRSTATUS after an error, moves the machine to
  `dfuIDLE`, and a DNLOAD is then accepted while audio is running (§3).
  audient-desk sends DFU requests only in update mode.

`dfu-util` can write in update mode but can neither enter it (it sends
DETACH), leave it, nor revert: audient-desk has its own updater.

### Procedure

1. Check the file: signature, VID/PID, version, one record, size at most
   `0x20000`; after the nibble swap the first word is the image tag.
2. Stop everything that sends requests to the card. `snd-usb-audio` lets go
   of the card by itself when it resets.
3. `0xf2`; wait for the card to come back in update mode.
4. GETSTATE; if not `dfuIDLE` (2), ABORT, then GETSTATE again.
5. DNLOAD in 64-byte blocks, wValue = block number; after each, GETSTATUS
   until state 5 (`dfuDNLOAD-IDLE`). State 10 (`dfuERROR`): ABORT and start
   over from step 4, once. The first block lasts as long as the erase; the
   timeout of every DFU request is 30 s, as in the vendor's updater.
6. A zero-length DNLOAD, then GETSTATUS until `dfuIDLE` (2).
7. UPLOAD and compare with what was sent, up to the image size of its
   header.
8. ABORT, then `0xf3`; check the version (`bcdDevice`) of the card that
   comes back.

How audient-desk goes through the steps:

- The reply to `0xf2` and `0xf3` can be lost with the device: a disconnect
  or a protocol error after them is not an error. Whether the card restarted
  is decided by looking for it on the bus, in the same USB socket, which
  sends no request; a timeout is still a stop.
- UPLOAD returns the image by the size in its header, not everything sent
  (hardware test: the last block of 1.1.2 came back 56 bytes long). So the
  check compares the image only, and a file whose image size is below `0x40`
  or above the payload is refused.
- UPLOAD reads the blocks in order, asks for exactly the remaining bytes on
  the last one and **never asks past the image size**: one request too many
  stops the card. The vendor's updater asks until a short block and would
  stop the card on an image whose size is a multiple of 64.
- Only the requests of this procedure are sent, and `0xf1` for a revert:
  never DETACH, never `0xf0`.

What the update takes into account:

- Power loss during the write should leave the factory image to boot
  (**inference**). The factory image may be older than 1.1.2.
- `0xf1` cannot be undone; after it the card runs the factory version from
  the next boot.
- In update mode every class request to interface 4 is a DFU request: the
  daemon sends nothing else for the whole update.
- The VID/PID check exists only in the file: the firmware would write an
  image of any model.

## 15. Open tests

What the code could not settle. Each has its test on the card. Tests marked
**owner** change what is audible, the clock or the power, and need a person
at the card; none sends a request outside §3.

1. **Talkback on reads 0.** Write `0x36` CS 8 = `0xff`, wait 100 ms, CS 8 =
   6, wait 100 ms, CS 7 = 1, wait 100 ms, read CS 7 and CS 5. The code
   predicts 1 and 1, and the flags `07…` and `05…`. Then CS 7 = 0, wait
   100 ms, read CS 5 (the value before the test), CS 8 = `0xff`. Turns DIM
   on for the length of the test: **owner**.
2. **The talkback gate.** With the tone in DAW 5 and its send to Mix A open,
   probe `0x14`: source `0xff` → tone; source 4, talkback off → silence;
   talkback on → tone. Probe `0x04` on the record channel in each state: the
   code predicts silence while gated. **Owner** (DIM).
3. **FU `0x0c` CN 2 scales Main R.** Tone into DAW 1 and DAW 2 with their
   Main sends at 0 dB. Probe `0x13`, then `0x20`; write CN 2 = −20 dB: the
   code predicts −20 dB on both. Write CN 1 = −20 dB and probe `0x12`: no
   change. Restore both to 0 dB. **Owner**.
4. **Mono mode.** Tone in Main L only, mono on. Mode 1: probe `0x20`; the
   code predicts silence. Mode 2: probe `0x1f` and `0x20`; the code predicts
   silence and −6 dB. Restore mono and the mode. **Owner**.
5. **Clock selector.** With an optical source locked at the card's rate:
   write `0x28` CS 1 = 2; audio keeps playing, the event `01 00 00 28`
   arrives. Pull the optical cable: `0x2c` CS 2 drops, its event arrives,
   audio keeps playing, GET `0x28` still reads 2; write 1. The wrong-rate
   case is not provoked. **Owner.**
6. **Digital inputs.** With an ADAT source: a tone on channel 1 appears on
   `0x08`, channel 8 on `0x0f`; at 88.2/96 kHz only `0x08..0x0b` carry
   signal. With an S/PDIF source and the S/PDIF mode: L on `0x08`, R on
   `0x09`. Polarity on CN 3 inverts `0x08`. **Owner.**
7. **Cold power-on.** Remove power, restore it, write nothing. Play a tone
   into DAW 1 and capture record channel 11: the code predicts the tone at
   0 dB while GET shows the pattern of §12, and silence on the speakers and
   headphones. A card read −126 dB as its monitor level after a replug that
   may not have cut power. **Owner.**
8. **Rate change.** Note the loop levels of the matrix, a cue master and the
   headphone volume; let the playing app change the rate; measure again. The
   code predicts no change. **Owner.**
9. **Flag latency.** SET `0x36` CS 6 to a changed value, GET `0x3e` CS 6 at
   once and again after 50 ms; restore. The code predicts the flag only in
   the second read when the first comes within the tick.
10. **The empty event reply.** With no pending events, GET `0x3e` CS 6 and
    record the four bytes: `00 00 00 ff` or `ff ?? 00 ff`.
11. **The knob and the buttons.** Turn the knob in each role, press it,
    press the function key in a toggling mode; `lab events` must show the
    table of §11, and GET FU `0x0a` CS 2 CN 5 after a headphones-role turn
    must return the last host value. **Owner.**
12. **The meter hold.** Stop a tone and read block 0 every 50 ms: the code
    predicts zero from the second read on.
13. **The headphone converter.** A cable from Phones to inputs 1–2: FU
    `0x0a` CS 2 CN 5 changes the level in 0.5 dB steps, CS 1 mutes it.
    **Owner.**
14. **Firmware update.** The exit `0xf3` after a full write and the boot of
    the new image; how long the first DNLOAD lasts. What the loader does
    with a torn update cannot be tested safely.

Not to be tested: whether an out-of-range cue solo or ALT value faults
tile 1; GET `0x36` CS `0x10`; a USB reset after a stop; FU `0x0a` CN 1..4.
