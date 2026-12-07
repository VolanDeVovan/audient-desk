//! A simulated iD14 MKII behind [`RawTransport`]. It follows the firmware as
//! `docs/protocol-id14mk2.md` describes it: shadows that read back the last
//! host write and differ from what plays after power-on (protocol §4, §12);
//! a state storage that the host, the knob and the buttons write and a
//! 40 ms apply task takes to tile 1, raising the event flags (protocol
//! §11); the monitor section, talkback and the function key (protocol §9);
//! meters that clear on read (protocol §10); the clock and the optical
//! receiver (protocol §6); a permanent hang on the requests that stop the
//! real card (protocol §3); and the DFU automaton (protocol §14).

pub mod dfu;
#[cfg(test)]
pub mod fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::protocol::{REQ_CUR, REQ_MEM, RT_GET, RT_SET, Setup, bytes_i16, bytes_u32};
use crate::transport::usb::{CardInfo, IfaceInfo};
use crate::transport::{RawTransport, Simulated, UsbError};

pub const DESCRIPTORS: &[u8] = include_bytes!("id14mk2-fw1.1.2-descriptors.bin");

const I16_FLOOR: i16 = i16::MIN;

/// The firmware applies what changed in storage once per tick (protocol §11).
pub const TICK: Duration = Duration::from_millis(40);
/// The DFU interface, which the host addresses every request to (protocol §1).
const DFU_INTERFACE: u8 = 4;

/// Role of the panel knob (protocol §9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnobRole {
    Monitor,
    Scroll,
    Phones,
}

/// Storage keys (category, index, parameter), protocol §11.
pub type Key = (u8, u8, u8);

pub const CAT_OUT: u8 = 1;
pub const CAT_OPT: u8 = 2;
pub const CAT_SYS: u8 = 3;
pub const CAT_MON: u8 = 4;

/// Monitor parameters in storage (category 4) and their CS on 0x36.
const MON_CS: [u8; 10] = [0x00, 0x03, 0x04, 0x05, 0x07, 0x08, 0x0c, 0x12, 0x06, 0x17];

fn mon_param(cs: u8) -> Option<u8> {
    MON_CS.iter().position(|&c| c == cs).map(|p| p as u8)
}

pub fn mon_key(cs: u8) -> Key {
    (CAT_MON, 0, mon_param(cs).expect("a monitor CS in storage"))
}

pub const RATE: Key = (CAT_SYS, 0, 0);
pub const CLOCK_SELECT: Key = (CAT_SYS, 0, 1);
pub const FKEY_MODE: Key = (CAT_SYS, 0, 6);
pub const FKEY_STATE: Key = (CAT_SYS, 0, 7);
pub const OPTICAL_RATE: Key = (CAT_OPT, 0, 0);
pub const OPTICAL_VALID: Key = (CAT_OPT, 0, 1);
pub const OPTICAL_MODE: Key = (CAT_OPT, 0, 2);

/// A signal on the optical input: its format (0 ADAT, 1 S/PDIF) and rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpticalSignal {
    pub format: u8,
    pub rate: u32,
}

/// The monitor object on tile 1: what the DSP plays (protocol §9).
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    pub mono: bool,
    pub mono_mode: u8,
    pub polarity: bool,
    pub cut: bool,
    pub dim: bool,
    pub talkback: bool,
    pub alt: bool,
    pub level: i16,
    pub dim_depth: i16,
    pub alt_trim: i16,
    /// The gated source code; 0xff none.
    pub talkback_source: u8,
    pub cue_solo: u8,
    saved_mono: bool,
    saved_dim: bool,
}

#[derive(Debug, Clone)]
pub struct State {
    pub mode: dfu::Mode,
    /// Why the control thread stopped; it never recovers.
    pub hung: Option<String>,
    /// Tests: the next request in update mode is not answered.
    pub hang_in_dfu: bool,
    pub present: bool,
    /// Bumped on every re-enumeration.
    pub generation: u32,
    pub bcd: u16,

    // Shadows on tile 0 (protocol §4): what GET returns.
    pub out_shadow: [u8; 7],
    pub rec_shadow: [u8; 13],
    pub matrix: [i16; 96],
    pub bus_master: [i16; 7],
    pub out_vol_shadow: [i16; 7],
    /// FU 0x0b per CN: mute, volume, gain, phase.
    pub input_fu: [[i16; 4]; 13],
    pub mixsel: [u8; 16],

    // What tile 1 plays for the shadowed registers.
    pub out_live: [u8; 6],
    pub rec_live: [u8; 12],
    pub matrix_live: [i16; 96],
    /// Masters CN 1..6.
    pub master_live: [i16; 6],

    /// The state storage: host SETs, the knob and the buttons write it.
    store: BTreeMap<Key, i32>,
    /// What the last tick applied.
    applied: BTreeMap<Key, i32>,
    pub m: Monitor,
    /// DAC attenuation per output in 0.5 dB steps; 0xff is −127.5 dB.
    pub dac_att: [u8; 6],
    pub dac_mute: [bool; 6],
    pub(crate) flags: BTreeSet<Key>,

    // The panel.
    pub knob_role: KnobRole,

    // Signals for the meters, dBFS per matrix row.
    pub input_level: [f32; 16],
    /// A peak since the last meter read, per row; cleared by the read.
    burst_in: [f32; 16],
    burst_bus: [f32; 16],
    pub in_clip: [u8; 16],
    pub bus_clip: [u8; 6],
    pub optical_signal: Option<OpticalSignal>,

    /// Every setup packet the card received, in order.
    pub received: Vec<Setup>,
    /// Leftover bytes of the last answer: 0x33, 0x34 and the mixer answer
    /// exactly wLength bytes from this buffer (protocol §3).
    buffer: [u8; 64],
    pub dfu: dfu::Dfu,

    /// Ticks come by themselves every 40 ms, or only from `tick()`.
    manual: bool,
    last_tick: Instant,
}

impl State {
    fn power_on(bcd: u16) -> Self {
        let mut matrix = [i16::MIN + 1; 96];
        matrix[0] = 0;
        matrix[7] = 0;
        // Tile 1: DAW 1 → Main L and DAW 2 → Main R (firmware code).
        let mut matrix_live = [i16::MIN; 96];
        matrix_live[60] = 0;
        matrix_live[67] = 0;
        let mut rec = [0u8; 13];
        // Factory table 06..0f, 12, 13 shifted by one (firmware code).
        let table = [0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x12, 0x13];
        rec[..12].copy_from_slice(&table);
        rec[12] = 0x12;
        let mut out = [0u8; 7];
        for (i, o) in out.iter_mut().enumerate() {
            *o = i as u8;
        }
        let mut mixsel = [0u8; 16];
        for (i, m) in mixsel.iter_mut().enumerate() {
            *m = i as u8;
        }
        // Storage's factory values (firmware code), written as applied.
        let mut store = BTreeMap::new();
        for i in 0..6 {
            store.insert((CAT_OUT, i, 0), i32::from(I16_FLOOR));
            store.insert((CAT_OUT, i, 1), 0);
        }
        store.insert(OPTICAL_RATE, 44100);
        store.insert(OPTICAL_VALID, 0);
        store.insert(OPTICAL_MODE, 0);
        store.insert(RATE, 44100);
        store.insert(CLOCK_SELECT, 1);
        store.insert((CAT_SYS, 0, 2), 1);
        store.insert(FKEY_MODE, -1);
        store.insert(FKEY_STATE, 0);
        for (p, v) in [0, 0, 0, 0, 0xff, 0, 0, i32::from(I16_FLOOR), -15 * 256, 0].into_iter().enumerate() {
            store.insert((CAT_MON, 0, p as u8), v);
        }
        State {
            mode: dfu::Mode::Run,
            hung: None,
            hang_in_dfu: false,
            present: true,
            generation: 0,
            bcd,
            out_shadow: out,
            rec_shadow: rec,
            matrix,
            bus_master: [I16_FLOOR; 7],
            out_vol_shadow: [I16_FLOOR; 7],
            input_fu: [[0; 4]; 13],
            mixsel,
            out_live: [0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20],
            rec_live: table,
            matrix_live,
            master_live: [0; 6],
            applied: store.clone(),
            store,
            // Tile 1 starts from its own defaults: no talkback source.
            m: Monitor {
                mono: false,
                mono_mode: 0,
                polarity: false,
                cut: false,
                dim: false,
                talkback: false,
                alt: false,
                level: I16_FLOOR,
                dim_depth: -15 * 256,
                alt_trim: 0,
                talkback_source: 0xff,
                cue_solo: 0,
                saved_mono: false,
                saved_dim: false,
            },
            dac_att: [0, 0, 0, 0, 0xff, 0xff],
            dac_mute: [false; 6],
            flags: BTreeSet::new(),
            knob_role: KnobRole::Monitor,
            input_level: [f32::NEG_INFINITY; 16],
            burst_in: [f32::NEG_INFINITY; 16],
            burst_bus: [f32::NEG_INFINITY; 16],
            in_clip: [0; 16],
            bus_clip: [0; 6],
            optical_signal: None,
            received: Vec::new(),
            buffer: [0; 64],
            dfu: dfu::Dfu::new(bcd),
            manual: false,
            last_tick: Instant::now(),
        }
    }

    /// GET of 0x33 CN e reads the element e + 1 (protocol §4).
    pub fn out_routing(&self, e: usize) -> u8 {
        self.out_shadow[e + 1]
    }

    pub fn rec_routing(&self, c: usize) -> u8 {
        self.rec_shadow[c + 1]
    }

    /// A monitor level, dim depth or alt trim in dB, as storage holds it.
    pub fn monitor_db(&self, cs: u8) -> f32 {
        self.stored(mon_key(cs)) as f32 / 256.0
    }

    /// A monitor button as tile 1 applies it, which is what GET reads.
    pub fn monitor_flag(&self, cs: u8) -> bool {
        match cs {
            0x00 => self.m.mono,
            0x03 => self.m.polarity,
            0x04 => self.m.cut,
            0x05 => self.m.dim,
            0x07 => self.m.talkback,
            0x0c => self.m.alt,
            _ => panic!("CS {cs:#x} is not a monitor button"),
        }
    }

    pub fn stored(&self, key: Key) -> i32 {
        self.store.get(&key).copied().unwrap_or(0)
    }

    /// Write storage, as a host SET, the knob or a button does: no flag
    /// and no effect until the next tick.
    pub fn put(&mut self, key: Key, v: i32) {
        self.store.insert(key, v);
    }

    fn maybe_tick(&mut self) {
        if !self.manual && self.last_tick.elapsed() >= TICK {
            self.tick();
        }
    }

    /// The 40 ms apply task (protocol §11): what changed in storage raises
    /// its flag and goes to tile 1, in parameter order.
    pub fn tick(&mut self) {
        self.last_tick = Instant::now();
        // The receiver: valid while it decodes the format it is set to.
        let mode = self.stored(OPTICAL_MODE) as u8;
        match self.optical_signal {
            Some(sig) => {
                self.put(OPTICAL_VALID, i32::from(sig.format == mode));
                self.put(OPTICAL_RATE, sig.rate as i32);
            }
            None => self.put(OPTICAL_VALID, 0),
        }
        let changed: Vec<(Key, i32)> = self.store.iter().filter(|(k, v)| self.applied.get(k) != Some(v)).map(|(k, v)| (*k, *v)).collect();
        let mut copy_back = false;
        for (key, v) in changed {
            self.applied.insert(key, v);
            self.flags.insert(key);
            copy_back |= self.apply(key, v);
        }
        if copy_back {
            // Tile 0 reads DIM and mono back from tile 1 into storage
            // (protocol §9): talkback and polarity raise their flags.
            for (key, v) in [(mon_key(0x05), self.m.dim), (mon_key(0x00), self.m.mono)] {
                let v = i32::from(v);
                if self.stored(key) != v {
                    self.store.insert(key, v);
                    self.applied.insert(key, v);
                    self.flags.insert(key);
                }
            }
        }
        // The key's state follows its target's (firmware code).
        if let Some(want) = self.fkey_target().map(|x| self.target_state(x)) {
            let want = i32::from(want);
            if self.stored(FKEY_STATE) != want {
                self.store.insert(FKEY_STATE, want);
                self.applied.insert(FKEY_STATE, want);
                self.flags.insert(FKEY_STATE);
            }
        }
    }

    /// Returns whether tile 0 copies DIM and mono back afterwards.
    fn apply(&mut self, key: Key, v: i32) -> bool {
        let on = v != 0;
        let level_ok = |v: i32| (-0x80ff..=0xff).contains(&v);
        match key {
            (CAT_OUT, i, 0) => {
                let i = usize::from(i);
                if i < 2 {
                    // CN 1/2 set the monitor level past storage (4,0,7).
                    self.m.level = v as i16;
                } else {
                    self.dac_att[i] = if v == i32::from(I16_FLOOR) { 0xff } else { ((-v) >> 7).clamp(0, 0xfe) as u8 };
                }
            }
            (CAT_OUT, i, 1) => {
                let i = usize::from(i);
                if i < 2 {
                    self.m.cut = on;
                } else {
                    self.dac_mute[i] = on;
                }
            }
            // A mode other than scroll returns the knob to monitor.
            FKEY_MODE if v != -1 && self.knob_role == KnobRole::Scroll => self.knob_role = KnobRole::Monitor,
            (CAT_MON, 0, p) => match p {
                // Mono is not applied while polarity is on.
                0 if !self.m.polarity => self.m.mono = on,
                1 if on != self.m.polarity => {
                    if on {
                        self.m.saved_mono = self.m.mono;
                        self.m.mono = true;
                    } else {
                        self.m.mono = self.m.saved_mono;
                    }
                    self.m.polarity = on;
                    return true;
                }
                2 => self.m.cut = on,
                3 => self.m.dim = on,
                4 if on != self.m.talkback => {
                    if on {
                        self.m.saved_dim = self.m.dim;
                        self.m.dim = true;
                    } else {
                        self.m.dim = self.m.saved_dim;
                    }
                    self.m.talkback = on;
                    return true;
                }
                5 => self.m.talkback_source = v as u8,
                6 => self.m.alt = on,
                7 if level_ok(v) => self.m.level = v as i16,
                8 if level_ok(v) => self.m.dim_depth = v as i16,
                9 if v < 0x601 => self.m.alt_trim = v as i16,
                _ => {}
            },
            _ => {}
        }
        false
    }

    /// The monitor parameter the function key toggles (protocol §9).
    fn fkey_target(&self) -> Option<u8> {
        match self.stored(FKEY_MODE) {
            0 => Some(0),
            3 => Some(1),
            4 => Some(2),
            5 => Some(3),
            7 => Some(4),
            8 => Some(5),
            0x0c => Some(6),
            _ => None,
        }
    }

    fn target_state(&self, x: u8) -> bool {
        match x {
            0 => self.m.mono,
            1 => self.m.polarity,
            2 => self.m.cut,
            3 => self.m.dim,
            4 => self.m.talkback,
            5 => self.m.talkback_source != 0 && self.m.talkback_source != 0xff,
            _ => self.m.alt,
        }
    }

    /// How many digital slots carry the optical signal (protocol §6).
    fn digital_slots(&self) -> usize {
        if self.stored(OPTICAL_VALID) == 0 {
            return 0;
        }
        match (self.stored(OPTICAL_MODE), self.stored(RATE)) {
            (1, _) => 2,
            (_, r) if r > 48000 => 4,
            _ => 8,
        }
    }
}

/// A simulated card. Clones share the same card.
#[derive(Clone)]
pub struct SimCard {
    inner: Arc<Mutex<State>>,
    /// The USB bus it sits on; two cards on two buses are two instances.
    bus: u8,
}

impl Default for SimCard {
    fn default() -> Self {
        Self::new()
    }
}

impl SimCard {
    /// A card just after power-on, firmware 1.1.2.
    pub fn new() -> Self {
        Self::with_firmware(0x0112)
    }

    pub fn with_firmware(bcd: u16) -> Self {
        Self { inner: Arc::new(Mutex::new(State::power_on(bcd))), bus: 9 }
    }

    /// A card whose apply ticks come only from [`SimCard::tick`].
    pub fn manual() -> Self {
        let c = Self::new();
        c.inner.lock().unwrap().manual = true;
        c
    }

    /// The same card on another USB bus, for tests with two cards.
    pub fn on_bus(mut self, bus: u8) -> Self {
        self.bus = bus;
        self
    }

    /// The card's state; a tick that is due runs first.
    pub fn state(&self) -> MutexGuard<'_, State> {
        let mut s = self.inner.lock().unwrap();
        s.maybe_tick();
        s
    }

    /// Run the apply task now.
    pub fn tick(&self) {
        self.inner.lock().unwrap().tick();
    }

    /// Apply everything and drop the flags: a card left alone for a while.
    pub fn settle(&self) {
        let mut s = self.inner.lock().unwrap();
        s.tick();
        s.flags.clear();
    }
    pub fn info(&self) -> CardInfo {
        let s = self.state();
        let interfaces = match s.mode {
            dfu::Mode::Run => vec![
                IfaceInfo { number: 0, class: 1, driver: Some("snd-usb-audio".into()) },
                IfaceInfo { number: 1, class: 1, driver: Some("snd-usb-audio".into()) },
                IfaceInfo { number: 2, class: 1, driver: Some("snd-usb-audio".into()) },
                IfaceInfo { number: 3, class: 3, driver: Some("usbhid".into()) },
                IfaceInfo { number: 4, class: 0xfe, driver: None },
            ],
            dfu::Mode::Dfu => vec![IfaceInfo { number: 0, class: 0xfe, driver: None }],
        };
        // In DFU mode only the device descriptor is left of the audio card.
        let mut descriptors = match s.mode {
            dfu::Mode::Run => DESCRIPTORS.to_vec(),
            dfu::Mode::Dfu => DESCRIPTORS[..18].to_vec(),
        };
        // bcdDevice sits at offset 12 of the device descriptor.
        descriptors[12..14].copy_from_slice(&s.bcd.to_le_bytes());
        CardInfo {
            vendor: crate::profile::AUDIENT_VENDOR,
            product: 0x0008,
            bcd: s.bcd,
            serial: None,
            bus: self.bus,
            address: 10 + s.generation as u8,
            port: format!("{}-1", self.bus),
            sysfs: None,
            descriptors,
            interfaces,
        }
    }

    pub fn transport(&self) -> SimTransport {
        let generation = self.state().generation;
        SimTransport { card: self.clone(), generation, timeout: crate::transport::usb::TIMEOUT }
    }

    /// Power lost and back while the host kept the address, as after a
    /// suspend with reset-resume: only the power-on pattern tells.
    pub fn lose_power_keep_address(&self) {
        let mut s = self.state();
        let (bcd, generation, dfu, manual) = (s.bcd, s.generation, s.dfu.after_power_cycle(), s.manual);
        *s = State::power_on(bcd);
        s.generation = generation;
        s.dfu = dfu;
        s.manual = manual;
    }

    /// Cut the power: everything back to the power-on values, and the
    /// card enumerates again.
    pub fn power_cycle(&self) {
        let mut s = self.state();
        let bcd = s.bcd;
        let generation = s.generation + 1;
        let dfu = s.dfu.after_power_cycle();
        let manual = s.manual;
        *s = State::power_on(bcd);
        s.generation = generation;
        s.dfu = dfu;
        s.manual = manual;
        s.bcd = s.dfu.running_bcd();
    }

    /// Unplug: requests fail with "disconnected" until it is plugged in.
    pub fn unplug(&self) {
        self.state().present = false;
    }

    pub fn plugged(&self) -> bool {
        self.state().present
    }

    /// Plug back without losing power: the state survives (protocol §12).
    pub fn plug(&self) {
        let mut s = self.state();
        s.present = true;
        s.generation += 1;
    }

    pub fn is_hung(&self) -> bool {
        self.state().hung.is_some()
    }

    pub fn received(&self) -> Vec<Setup> {
        self.state().received.clone()
    }

    pub fn set_input_level(&self, row: usize, dbfs: f32) {
        self.state().input_level[row] = dbfs;
    }

    /// A short peak on a row, held until the next meter read.
    pub fn burst(&self, row: usize, dbfs: f32) {
        let mut s = self.state();
        s.burst_in[row] = s.burst_in[row].max(dbfs);
        s.burst_bus[row] = s.burst_bus[row].max(dbfs);
    }

    /// Six full-scale samples in a row on an input: its clip flag.
    pub fn clip_input(&self, row: usize) {
        self.state().in_clip[row] = 1;
    }

    /// Plug an optical source in, or pull it (None).
    pub fn set_optical_signal(&self, sig: Option<OpticalSignal>) {
        self.state().optical_signal = sig;
    }

    /// Press a role button on the unit: no flag (protocol §9).
    pub fn select_knob(&self, role: KnobRole) {
        self.state().knob_role = role;
    }

    /// Turn the panel knob by `steps` dB in its current role. It writes
    /// storage like a host SET; the flag comes with the next tick.
    pub fn turn_knob(&self, steps: f32) {
        let mut s = self.state();
        let turn = |v: i32| i32::from(crate::protocol::db_to_i16((v as f32 / 256.0 + steps).clamp(-128.0, 0.0)));
        match s.knob_role {
            KnobRole::Monitor => {
                let v = turn(s.stored(mon_key(0x12)));
                s.put(mon_key(0x12), v);
            }
            KnobRole::Phones => {
                // The GET of FU 0x0a reads the shadow, which keeps the last
                // host write (protocol §4). The pair link writes the right
                // side too.
                let v = turn(s.stored((CAT_OUT, 4, 0)));
                s.put((CAT_OUT, 4, 0), v);
                s.put((CAT_OUT, 5, 0), v);
            }
            KnobRole::Scroll => {}
        }
    }

    /// Press the knob: cut in monitor role, phones mute in phones role.
    pub fn press_knob(&self) {
        let mut s = self.state();
        match s.knob_role {
            KnobRole::Monitor => {
                let v = i32::from(s.stored(mon_key(0x04)) == 0);
                s.put(mon_key(0x04), v);
            }
            KnobRole::Phones => {
                let v = i32::from(s.stored((CAT_OUT, 4, 1)) == 0);
                s.put((CAT_OUT, 4, 1), v);
                s.put((CAT_OUT, 5, 1), v);
            }
            KnobRole::Scroll => {}
        }
    }

    /// Press the function key (firmware code): scroll mode turns the knob
    /// into a wheel; any other mode toggles the key's state and writes it
    /// into the target's storage.
    pub fn press_fkey(&self) {
        let mut s = self.state();
        if s.stored(FKEY_MODE) == -1 {
            s.knob_role = KnobRole::Scroll;
            return;
        }
        let state = i32::from(s.stored(FKEY_STATE) == 0);
        s.put(FKEY_STATE, state);
        if let Some(x) = s.fkey_target() {
            s.put((CAT_MON, 0, x), state);
        }
    }

    /// Linear gain from matrix row `row` to physical output channel `ch`
    /// (0..5), through routing, mixer, masters, monitor section and DACs.
    pub fn gain(&self, ch: usize, row: usize) -> f32 {
        let s = self.state();
        gain(&s, ch, row)
    }

    /// Gain on record channel `c` (0..11) from matrix row `row`.
    pub fn rec_gain(&self, c: usize, row: usize) -> f32 {
        let s = self.state();
        source_gain(&s, s.rec_live[c], row).abs()
    }
}

fn lin(v: i16) -> f32 {
    if v == i16::MIN { 0.0 } else { 10f32.powf(f32::from(v) / 256.0 / 20.0) }
}

/// The source code a matrix row comes in on (protocol §8).
fn row_code(row: usize) -> u8 {
    if row < 10 { row as u8 + 6 } else { row as u8 - 10 }
}

/// The row carries signal: a digital slot only while the optical input
/// fills it.
fn row_alive(s: &State, row: usize) -> bool {
    !(2..10).contains(&row) || row - 2 < s.digital_slots()
}

/// The master a bus column passes through: Main L has none, Main R takes
/// CN 2, the cues CN 3..6 (protocol §9).
fn master(s: &State, col: usize) -> f32 {
    if col == 0 { 1.0 } else { lin(s.master_live[col]) }
}

/// Gain of the bus column from a row: matrix cell times the master, after
/// the talkback gate.
fn bus_gain(s: &State, col: usize, row: usize) -> f32 {
    let gated = !s.m.talkback && s.m.talkback_source != 0xff && s.m.talkback_source == row_code(row);
    if gated || !row_alive(s, row) {
        return 0.0;
    }
    lin(s.matrix_live[row * 6 + col]) * master(s, col)
}

/// The monitor section's two sides from a row, before the level
/// (firmware code): cue solo, polarity, mono.
fn monitor_sides(s: &State, row: usize) -> (f32, f32) {
    let base = 2 * usize::from(s.m.cue_solo.min(2));
    let (mut l, r) = (bus_gain(s, base, row), bus_gain(s, base + 1, row));
    if s.m.polarity {
        l = -l;
    }
    if !s.m.mono {
        return (l, r);
    }
    let m = 0.501 * (l + r);
    match s.m.mono_mode {
        0 => (m, m),
        1 => (m, 0.0),
        2 => (0.0, m),
        _ => (m, r),
    }
}

/// Gain of a routing source code from a row (protocol §8).
fn source_gain(s: &State, code: u8, row: usize) -> f32 {
    let mono = |c0: usize| 0.5 * (bus_gain(s, c0, row) + bus_gain(s, c0 + 1, row));
    let side = |k: u8| {
        let (l, r) = monitor_sides(s, row);
        if k == 0 { l } else { r }
    };
    let g = lin(s.m.level) * if s.m.dim { lin(s.m.dim_depth) } else { 1.0 };
    match code {
        0x00..=0x0f => f32::from(u8::from(row_code(row) == code && row_alive(s, row))),
        0x12..=0x17 => bus_gain(s, usize::from(code - 0x12), row),
        0x18 => mono(0),
        0x19 => mono(2),
        0x1a => mono(4),
        0x1b | 0x1c if !s.m.cut && !s.m.alt => g * side(code - 0x1b),
        0x1d | 0x1e if !s.m.cut && s.m.alt => g * lin(s.m.alt_trim) * side(code - 0x1d),
        0x1f | 0x20 => side(code - 0x1f),
        _ => 0.0,
    }
}

fn gain(s: &State, ch: usize, row: usize) -> f32 {
    let g = source_gain(s, s.out_live[ch], row).abs();
    // The DAC controls act on Line 3/4 and the headphones; Line 1/2 has
    // none the host reaches.
    if ch < 2 {
        return g;
    }
    if s.dac_mute[ch] || s.dac_att[ch] == 0xff {
        return 0.0;
    }
    g * 10f32.powf(-f32::from(s.dac_att[ch]) / 2.0 / 20.0)
}

/// The raw side of a simulated card. It belongs to one enumeration: after
/// a re-enumeration it answers "disconnected", like a stale usbfs handle.
pub struct SimTransport {
    card: SimCard,
    generation: u32,
    /// How long the host waits for a request.
    timeout: Duration,
}

impl SimTransport {
    /// DFU requests are given longer than the others.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn enter(&self) -> Result<MutexGuard<'_, State>, UsbError> {
        let s = self.card.state();
        if !s.present || s.generation != self.generation {
            return Err(UsbError::Disconnected);
        }
        if s.hung.is_some() {
            // After the hang every control request fails (protocol §3).
            return Err(UsbError::Fault);
        }
        let mut s = s;
        if s.hang_in_dfu && s.mode == dfu::Mode::Dfu {
            s.hung = Some("told to hang".into());
            return Err(UsbError::Timeout);
        }
        Ok(s)
    }
}

enum Answer {
    Data(Vec<u8>),
    /// An empty data stage that the thread survives: how the DFU machine
    /// answers a request it takes for a DNLOAD (protocol §3).
    Empty,
    /// No handler recognised the request. Where it goes from here depends
    /// on the interface alone: see [`unrecognised_in`].
    Stall,
    /// The control thread stops for good.
    Hang(&'static str),
}

impl Simulated for SimTransport {}

impl RawTransport for SimTransport {
    fn control_in(&mut self, setup: Setup) -> Result<Vec<u8>, UsbError> {
        let mut s = self.enter()?;
        s.received.push(setup);
        let answer = if setup.request_type == RT_GET && setup.unit() == 0 && setup.interface() == DFU_INTERFACE || s.mode == dfu::Mode::Dfu
        {
            match s.dfu.control_in(setup) {
                Ok(d) if d.len() > usize::from(setup.length) => return Err(UsbError::Other("overflow".into())),
                Ok(d) => Answer::Data(d),
                Err(dfu::DfuError::Stall) => Answer::Stall,
            }
        } else {
            match get(&mut s, setup) {
                Answer::Stall => unrecognised_in(&mut s, setup),
                a => a,
            }
        };
        match answer {
            Answer::Data(d) => {
                // XUD sends one more ZLP when a short answer is a multiple of
                // 64: the host takes the first as the end, the thread waits
                // forever on the second (protocol §3, mechanism 2).
                if d.len() < usize::from(setup.length) && d.len() % 64 == 0 {
                    s.hung = Some(format!("zero-length answer to {setup}"));
                    return Err(UsbError::Timeout);
                }
                let n = d.len().min(usize::from(setup.length));
                s.buffer[..n.min(64)].copy_from_slice(&d[..n.min(64)]);
                Ok(d[..n].to_vec())
            }
            Answer::Empty => Ok(Vec::new()),
            Answer::Stall => Err(UsbError::Stall),
            Answer::Hang(why) => {
                s.hung = Some(format!("{why}: {setup}"));
                Err(UsbError::Timeout)
            }
        }
    }

    fn control_out(&mut self, setup: Setup, data: &[u8]) -> Result<(), UsbError> {
        let mut s = self.enter()?;
        s.received.push(setup);
        let to_dfu = setup.request_type == RT_SET && setup.interface() == DFU_INTERFACE;
        let mut answer = Answer::Stall;
        if !(to_dfu && setup.unit() == 0 || s.mode == dfu::Mode::Dfu) {
            answer = set(&mut s, setup, data);
        }
        // A request no unit handler recognised is a DFU request on the DFU
        // interface, in normal mode too, and a stall anywhere else
        // (protocol §3).
        if matches!(answer, Answer::Stall) && (to_dfu || s.mode == dfu::Mode::Dfu) {
            if s.dfu.takes(setup, data) > self.timeout {
                // The host gives up on a request the card is still busy
                // with, and takes that for a hang.
                return Err(UsbError::Timeout);
            }
            let effect = s.dfu.control_out(setup, data);
            return match effect {
                Ok(dfu::Effect::None) => Ok(()),
                Ok(dfu::Effect::Reboot) => {
                    drop(s);
                    self.card.reboot();
                    Ok(())
                }
                Err(dfu::DfuError::Stall) => Err(UsbError::Stall),
            };
        }
        match answer {
            Answer::Data(_) | Answer::Empty => Ok(()),
            Answer::Stall => Err(UsbError::Stall),
            Answer::Hang(why) => {
                s.hung = Some(format!("{why}: {setup}"));
                Err(UsbError::Timeout)
            }
        }
    }
}

impl SimCard {
    /// A chip reset from the DFU automaton: RAM is lost, the boot flag
    /// decides the mode, the card enumerates again.
    fn reboot(&self) {
        let mut s = self.state();
        let generation = s.generation + 1;
        let dfu = s.dfu.after_reboot();
        let mode = dfu.boot_mode();
        let bcd = dfu.running_bcd();
        let (hang_in_dfu, manual) = (s.hang_in_dfu, s.manual);
        *s = State::power_on(bcd);
        s.hang_in_dfu = hang_in_dfu;
        s.manual = manual;
        s.generation = generation;
        s.mode = mode;
        s.dfu = dfu;
    }
}

/// A GET no unit handler recognised (protocol §3). Endpoint 0 looks at the
/// interface alone: on the DFU interface the request is read as a DFU
/// request, in normal mode too; anywhere else both directions stall and
/// the card keeps working.
fn unrecognised_in(s: &mut State, setup: Setup) -> Answer {
    if setup.request_type != RT_GET || setup.interface() != DFU_INTERFACE {
        return Answer::Stall;
    }
    if setup.request == dfu::DNLOAD {
        // CUR is DNLOAD: an error state, or a begun write when the machine
        // was idle, and an empty data stage either way.
        s.dfu.download_without_data();
        return Answer::Empty;
    }
    match s.dfu.control_in(setup) {
        Ok(d) => Answer::Data(d),
        Err(dfu::DfuError::Stall) => Answer::Stall,
    }
}

fn get(s: &mut State, setup: Setup) -> Answer {
    let (unit, cs, cn) = (setup.unit(), setup.cs(), setup.cn() as usize);
    if setup.request == REQ_MEM {
        if unit != 0x3c {
            return Answer::Stall;
        }
        // Every read clears what it returns (protocol §10).
        return match setup.value {
            0 => Answer::Data(meter_inputs(s)),
            1 => Answer::Data(meter_buses(s)),
            2 => Answer::Data(std::mem::take(&mut s.in_clip).to_vec()),
            3 => Answer::Data(std::mem::take(&mut s.bus_clip).to_vec()),
            _ => Answer::Data(Vec::new()),
        };
    }
    if setup.request != REQ_CUR {
        return Answer::Stall;
    }
    let len = usize::from(setup.length);
    let exact = |s: &mut State, first: &[u8]| {
        let mut b = s.buffer[..len.min(64)].to_vec();
        b.resize(len, 0);
        b[..first.len().min(len)].copy_from_slice(&first[..first.len().min(len)]);
        Answer::Data(b)
    };
    let i16a = |v: i32| Answer::Data((v as i16).to_le_bytes().to_vec());
    let u32a = |v: i32| Answer::Data((v as u32).to_le_bytes().to_vec());
    match unit {
        // CS is not checked; the index is CN + 1 into 7 elements.
        0x33 => {
            if cn >= 6 {
                return Answer::Hang("0x33 CN out of bounds");
            }
            let v = s.out_shadow[cn + 1];
            exact(s, &[v])
        }
        0x34 => {
            if cn >= 12 {
                return Answer::Hang("0x34 CN out of bounds");
            }
            let v = s.rec_shadow[cn + 1];
            exact(s, &[v])
        }
        0x3c => {
            if cn >= 96 {
                return Answer::Hang("mixer CN out of bounds");
            }
            let v = s.matrix[cn];
            exact(s, &v.to_le_bytes())
        }
        0x32 if cs == 6 && cn < 16 => Answer::Data(vec![s.mixsel[cn]]),
        0x0a => match cs {
            // Mute reads storage, volume the shadow (protocol §4).
            1 if (1..=6).contains(&cn) => Answer::Data(vec![s.stored((CAT_OUT, cn as u8 - 1, 1)) as u8]),
            2 if cn <= 6 => i16a(i32::from(s.out_vol_shadow[cn])),
            _ => Answer::Stall,
        },
        0x0b => {
            if cn > 12 {
                return Answer::Hang("FU 11 CN out of bounds");
            }
            match cs {
                1 => Answer::Data(vec![s.input_fu[cn][0] as u8]),
                2 => i16a(i32::from(s.input_fu[cn][1])),
                0x0b => i16a(i32::from(s.input_fu[cn][2])),
                0x0d => Answer::Data(vec![s.input_fu[cn][3] as u8]),
                _ => Answer::Stall,
            }
        }
        0x0c => match cs {
            2 if cn <= 6 => i16a(i32::from(s.bus_master[cn])),
            _ => Answer::Stall,
        },
        0x36 => match cs {
            // Levels read storage; the buttons read tile 1 (protocol §4).
            0x12 | 0x06 | 0x17 => i16a(s.stored(mon_key(cs))),
            0x00 | 0x03 | 0x04 | 0x05 | 0x07 | 0x0c => Answer::Data(vec![u8::from(s.monitor_flag(cs))]),
            0x01 => Answer::Data(vec![s.m.mono_mode]),
            0x15 => Answer::Data(vec![s.m.cue_solo]),
            // In neither tile-1 GET mask.
            0x08 => Answer::Data(vec![0]),
            // The length comes from a register the call does not keep: zero
            // or a multiple of 64 hangs the thread (protocol §3).
            0x10 => Answer::Hang("GET 0x36 CS 0x10"),
            _ => Answer::Stall,
        },
        0x3e => match cs {
            0 => u32a(s.stored(RATE)),
            1 => Answer::Data(vec![s.stored(CLOCK_SELECT) as u8]),
            2 => Answer::Data(vec![s.stored((CAT_SYS, 0, 2)) as u8]),
            6 => Answer::Data(pop_event(s).to_vec()),
            _ => Answer::Stall,
        },
        // The last value written, not the clock in use (protocol §6).
        0x28 if cs == 1 => Answer::Data(vec![s.stored(CLOCK_SELECT) as u8]),
        0x29 => match cs {
            1 => u32a(s.stored(RATE)),
            2 => Answer::Data(vec![1]),
            _ => Answer::Stall,
        },
        0x2c => match cs {
            1 => u32a(s.stored(OPTICAL_RATE)),
            2 => Answer::Data(vec![s.stored(OPTICAL_VALID) as u8]),
            _ => Answer::Stall,
        },
        0x01 if cs == 0 => u32a(s.stored(OPTICAL_MODE)),
        _ => Answer::Stall,
    }
}

fn set(s: &mut State, setup: Setup, data: &[u8]) -> Answer {
    if setup.request != REQ_CUR || data.is_empty() {
        return Answer::Stall;
    }
    let (unit, cs, cn) = (setup.unit(), setup.cs(), setup.cn() as usize);
    let v16 = bytes_i16(data);
    match unit {
        0x33 => {
            if cn >= 6 {
                return Answer::Hang("0x33 CN out of bounds");
            }
            s.out_shadow[cn + 1] = data[0];
            s.out_live[cn] = data[0];
        }
        0x34 => {
            if cn >= 12 {
                return Answer::Hang("0x34 CN out of bounds");
            }
            s.rec_shadow[cn + 1] = data[0];
            s.rec_live[cn] = data[0];
        }
        0x3c => {
            if cn >= 96 {
                return Answer::Hang("mixer CN out of bounds");
            }
            let Some(v) = v16 else { return Answer::Stall };
            s.matrix[cn] = v;
            s.matrix_live[cn] = v;
        }
        0x32 if cs == 6 && cn < 16 => s.mixsel[cn] = if data[0] == 0xff { 0x18 } else { data[0] },
        0x0c if cs == 2 && cn <= 6 => {
            let Some(v) = v16 else { return Answer::Stall };
            // CN 0 writes the shadow only.
            s.bus_master[cn] = v;
            if cn >= 1 {
                s.master_live[cn - 1] = v;
            }
        }
        0x0a => {
            if cn > 6 {
                return Answer::Stall;
            }
            match cs {
                2 => {
                    let Some(v) = v16 else { return Answer::Stall };
                    s.out_vol_shadow[cn] = v;
                    if cn >= 1 {
                        // The firmware clamps the outputs to [−128, 0] dB
                        // and links the pair (firmware code).
                        let v = i32::from(v.min(0));
                        let i = cn as u8 - 1;
                        s.put((CAT_OUT, i, 0), v);
                        s.put((CAT_OUT, i ^ 1, 0), v);
                        s.out_vol_shadow[usize::from(i ^ 1) + 1] = v as i16;
                    }
                }
                1 if cn >= 1 => {
                    let i = cn as u8 - 1;
                    s.put((CAT_OUT, i, 1), i32::from(data[0]));
                    s.put((CAT_OUT, i ^ 1, 1), i32::from(data[0]));
                }
                _ => return Answer::Stall,
            }
        }
        0x0b => {
            if cn > 12 {
                return Answer::Hang("FU 11 CN out of bounds");
            }
            let slot = match cs {
                1 => 0,
                2 => 1,
                0x0b => 2,
                0x0d => 3,
                _ => return Answer::Stall,
            };
            s.input_fu[cn][slot] = if slot == 1 || slot == 2 { v16.unwrap_or(0) } else { i16::from(data[0]) };
        }
        0x36 => match cs {
            // Alt trim lives on CN 1 only; another CN is ignored.
            0x17 if cn == 1 => s.put(mon_key(cs), i32::from(v16.unwrap_or(0))),
            // The monitor section takes any int16 (protocol §3).
            0x12 | 0x06 => s.put(mon_key(cs), i32::from(v16.unwrap_or(0))),
            0x00 | 0x03 | 0x04 | 0x05 | 0x07 | 0x08 | 0x0c => s.put(mon_key(cs), i32::from(data[0])),
            // Direct to tile 1: no storage, no flag.
            0x01 => s.m.mono_mode = data[0],
            0x15 => s.m.cue_solo = data[0],
            0x10 if cn == 0 => s.put(FKEY_MODE, i32::from(v16.unwrap_or(-1))),
            0x18 => {}
            0x19 => return Answer::Stall,
            _ => {}
        },
        0x3e => match cs {
            1 => s.put(CLOCK_SELECT, i32::from(data[0])),
            2 => s.put((CAT_SYS, 0, 2), i32::from(data[0])),
            // Chip reset: the simulator treats it as a power cycle.
            0xff => {
                let (bcd, generation, manual) = (s.bcd, s.generation + 1, s.manual);
                *s = State::power_on(bcd);
                s.generation = generation;
                s.manual = manual;
            }
            _ => return Answer::Stall,
        },
        0x28 if cs == 1 => s.put(CLOCK_SELECT, i32::from(data[0])),
        0x29 if cs == 1 => {
            let Some(rate) = bytes_u32(data) else { return Answer::Stall };
            if rate != s.stored(RATE) as u32 && (22_579_200 % rate == 0 || 24_576_000 % rate == 0) {
                s.put(RATE, rate as i32);
            }
        }
        0x01 if cs == 0 => s.put(OPTICAL_MODE, i32::from(data[0])),
        _ => return Answer::Stall,
    }
    Answer::Data(Vec::new())
}

/// Take the lowest raised flag and encode it (protocol §11).
fn pop_event(s: &mut State) -> [u8; 4] {
    let Some(key) = s.flags.pop_first() else {
        // As recorded on the card (protocol §11).
        return [0, 0, 0, 0xff];
    };
    let (cat, idx, p) = key;
    match cat {
        CAT_OUT => [if p == 0 { 2 } else { 1 }, idx, 0, 0x0a],
        CAT_OPT if p == 2 => [0, 0, 0, 0x01],
        CAT_OPT => [p + 1, 0, 0, 0x2c + idx],
        CAT_SYS => match p {
            1 => [1, 0, 0, 0x28],
            6 => [0x10, 0, 0, 0x36],
            // The key's state among them: not the end of the flags.
            _ => [0xff, 0, 0, 0xff],
        },
        _ => [MON_CS[p as usize], 0, 0, 0x36],
    }
}

fn level_word(dbfs: f32) -> [u8; 2] {
    if !dbfs.is_finite() {
        return [0, 0];
    }
    let raw = (10f32.powf(dbfs / 20.0) * 65535.0).round().clamp(0.0, 65535.0) as u16;
    raw.to_le_bytes()
}

/// The input meters: after gain, before the talkback gate.
fn meter_inputs(s: &mut State) -> Vec<u8> {
    let burst = std::mem::replace(&mut s.burst_in, [f32::NEG_INFINITY; 16]);
    (0..16).flat_map(|row| level_word(if row_alive(s, row) { s.input_level[row].max(burst[row]) } else { f32::NEG_INFINITY })).collect()
}

/// The bus meters, after the master where the bus has one.
fn meter_buses(s: &mut State) -> Vec<u8> {
    let burst = std::mem::replace(&mut s.burst_bus, [f32::NEG_INFINITY; 16]);
    let mut out = Vec::with_capacity(12);
    for col in 0..6 {
        let peak = (0..16)
            .map(|row| {
                let l = s.input_level[row].max(burst[row]);
                if l.is_finite() { 10f32.powf(l / 20.0) * bus_gain(s, col, row) } else { 0.0 }
            })
            .fold(0.0f32, f32::max);
        out.extend(level_word(if peak > 0.0 { 20.0 * peak.log10() } else { f32::NEG_INFINITY }));
    }
    out
}

/// The simulated bus as the updater sees it.
pub struct SimPort(pub Arc<Mutex<Vec<SimCard>>>);

impl crate::firmware::dfu::Port for SimPort {
    fn find(&mut self, vendor: u16, product: u16, socket: &str) -> Option<CardInfo> {
        let cards = self.0.lock().unwrap();
        cards.iter().filter(|c| c.plugged()).map(|c| c.info()).find(|i| (i.vendor, i.product, i.port.as_str()) == (vendor, product, socket))
    }

    fn open(
        &mut self,
        info: &CardInfo,
        _interface: u8,
        timeout: Duration,
    ) -> Result<Box<dyn RawTransport>, crate::transport::usb::OpenError> {
        let cards = self.0.lock().unwrap();
        let card =
            cards.iter().find(|c| c.plugged() && c.info().instance() == info.instance()).ok_or(crate::transport::usb::OpenError::Gone)?;
        Ok(Box::new(card.transport().with_timeout(timeout)))
    }
}

#[cfg(test)]
mod tests;
