//! A simulated iD14 MKII behind [`RawTransport`]. It follows the firmware as
//! protocol §3, §4, §11, §12 and §16 describe it: shadows that read back the
//! last host write, a state store that follows the panel and raises event
//! flags, a permanent hang on the requests that stop the real card, and the
//! DFU automaton.

pub mod dfu;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::protocol::{REQ_CUR, REQ_MEM, RT_GET, RT_SET, Setup, bytes_i16, bytes_u32};
use crate::transport::usb::{CardInfo, IfaceInfo};
use crate::transport::{RawTransport, UsbError};

pub const DESCRIPTORS: &[u8] = include_bytes!("../../tests/fixtures/id14mk2-fw1.1.2-descriptors.bin");

const I16_FLOOR: i16 = i16::MIN;

/// Role of the panel knob (protocol §9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnobRole {
    Monitor,
    Scroll,
    Phones,
}

/// Store keys (category, index, parameter), protocol §15.
type Key = (u8, u8, u8);

const CAT_OUT: u8 = 1;
const CAT_OPT: u8 = 2;
const CAT_SYS: u8 = 3;
const CAT_MON: u8 = 4;

/// Monitor parameters in the store (category 4) and their CS on 0x36.
const MON_CS: [u8; 10] = [0x00, 0x03, 0x04, 0x05, 0x07, 0x08, 0x0c, 0x12, 0x06, 0x17];

fn mon_param(cs: u8) -> Option<u8> {
    MON_CS.iter().position(|&c| c == cs).map(|p| p as u8)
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

    // Shadows (protocol §4).
    pub out_shadow: [u8; 7],
    pub rec_shadow: [u8; 13],
    pub matrix: [i16; 96],
    pub bus_master: [i16; 7],
    pub out_vol_shadow: [i16; 7],
    /// FU 0x0b per CN: mute, volume, gain, phase.
    pub input_fu: [[i16; 4]; 13],
    pub mixsel: [u8; 16],

    // State store.
    pub out_vol: [i16; 6],
    pub out_mute: [u8; 6],
    pub monitor: [i16; 10],
    pub mono_mode: u8,
    pub cue_solo: u8,
    pub rate: u32,
    pub clock_sel: u8,
    pub sys_param2: u8,
    pub fkey: i16,
    pub optical: u8,
    pub(crate) flags: BTreeSet<Key>,

    // The panel.
    pub knob_role: KnobRole,

    // Signals for the meters, dBFS per matrix row.
    pub input_level: [f32; 16],
    pub in_clip: [u8; 16],

    /// Every setup packet the card received, in order.
    pub received: Vec<Setup>,
    /// Leftover bytes of the last answer: 0x33, 0x34 and the mixer answer
    /// exactly wLength bytes from this buffer (protocol §3).
    buffer: [u8; 64],
    pub dfu: dfu::Dfu,
}

impl State {
    fn power_on(bcd: u16) -> Self {
        let mut matrix = [i16::MIN + 1; 96];
        matrix[0] = 0;
        matrix[7] = 0;
        let mut rec = [0u8; 13];
        // Factory table 06..0f, 12, 13 shifted by one.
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
        let mut monitor = [0i16; 10];
        monitor[7] = I16_FLOOR;
        monitor[8] = -15 * 256;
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
            out_vol: [I16_FLOOR; 6],
            out_mute: [0; 6],
            monitor,
            mono_mode: 0,
            cue_solo: 0,
            rate: 44100,
            clock_sel: 1,
            sys_param2: 1,
            fkey: -1,
            optical: 0,
            flags: BTreeSet::new(),
            knob_role: KnobRole::Monitor,
            input_level: [f32::NEG_INFINITY; 16],
            in_clip: [0; 16],
            received: Vec::new(),
            buffer: [0; 64],
            dfu: dfu::Dfu::new(bcd),
        }
    }

    /// GET of 0x33 CN e reads the element e + 1 (protocol §4).
    pub fn out_routing(&self, e: usize) -> u8 {
        self.out_shadow[e + 1]
    }

    pub fn rec_routing(&self, c: usize) -> u8 {
        self.rec_shadow[c + 1]
    }

    pub fn monitor_db(&self, cs: u8) -> f32 {
        f32::from(self.monitor[mon_param(cs).unwrap() as usize]) / 256.0
    }

    pub fn monitor_flag(&self, cs: u8) -> bool {
        self.monitor[mon_param(cs).unwrap() as usize] != 0
    }

    pub(crate) fn store_set(&mut self, key: Key, notify: bool) {
        if notify {
            self.flags.insert(key);
        }
    }

    pub fn pending_events(&self) -> usize {
        self.flags.len()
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

    /// The same card on another USB bus, for tests with two cards.
    pub fn on_bus(mut self, bus: u8) -> Self {
        self.bus = bus;
        self
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap()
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
            vendor: 0x2708,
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
        SimTransport { card: self.clone(), generation }
    }

    /// Cut the power: everything back to the power-on values.
    /// Power lost and back while the host kept the address, as after a
    /// suspend with reset-resume: only the power-on pattern tells.
    pub fn lose_power_keep_address(&self) {
        let mut s = self.state();
        let (bcd, generation, dfu) = (s.bcd, s.generation, s.dfu.after_power_cycle());
        *s = State::power_on(bcd);
        s.generation = generation;
        s.dfu = dfu;
    }

    pub fn power_cycle(&self) {
        let mut s = self.state();
        let bcd = s.bcd;
        let generation = s.generation + 1;
        let dfu = s.dfu.after_power_cycle();
        *s = State::power_on(bcd);
        s.generation = generation;
        s.dfu = dfu;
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

    pub fn select_knob(&self, role: KnobRole) {
        self.state().knob_role = role;
    }

    /// Turn the panel knob by `steps` dB in its current role.
    pub fn turn_knob(&self, steps: f32) {
        let mut s = self.state();
        match s.knob_role {
            KnobRole::Monitor => {
                let v = (f32::from(s.monitor[7]) / 256.0 + steps).clamp(-128.0, 0.0);
                s.monitor[7] = crate::protocol::db_to_i16(v);
                s.store_set((CAT_MON, 0, 7), true);
            }
            KnobRole::Phones => {
                // The knob writes the store; the GET of FU 0x0a reads the
                // shadow, which keeps the last host write (protocol §4).
                let v = (f32::from(s.out_vol[4]) / 256.0 + steps).clamp(-128.0, 0.0);
                let raw = crate::protocol::db_to_i16(v);
                s.out_vol[4] = raw;
                s.out_vol[5] = raw;
                s.store_set((CAT_OUT, 4, 0), true);
            }
            KnobRole::Scroll => {}
        }
    }

    /// Press the knob: cut in monitor role, phones mute in phones role.
    pub fn press_knob(&self) {
        let mut s = self.state();
        match s.knob_role {
            KnobRole::Monitor => {
                s.monitor[2] = i16::from(s.monitor[2] == 0);
                s.store_set((CAT_MON, 0, 2), true);
            }
            KnobRole::Phones => {
                let m = u8::from(s.out_mute[4] == 0);
                s.out_mute[4] = m;
                s.out_mute[5] = m;
                s.store_set((CAT_OUT, 4, 1), true);
            }
            KnobRole::Scroll => {}
        }
    }

    /// Press the function key: toggles the monitor register it is set to.
    pub fn press_fkey(&self) {
        let mut s = self.state();
        let code = s.fkey;
        if code < 0 {
            return;
        }
        if let Some(p) = mon_param(code as u8) {
            s.monitor[p as usize] = i16::from(s.monitor[p as usize] == 0);
            s.store_set((CAT_MON, 0, p), true);
        }
    }

    /// Linear gain from matrix row `row` to physical output channel `ch`
    /// (0..5), through routing, mixer, masters, monitor section and FU 10.
    pub fn gain(&self, ch: usize, row: usize) -> f32 {
        let s = self.state();
        gain(&s, ch, row)
    }

    /// Gain on record channel `c` (0..11) from matrix row `row`.
    pub fn rec_gain(&self, c: usize, row: usize) -> f32 {
        let s = self.state();
        source_gain(&s, s.rec_routing(c), row)
    }
}

fn lin(v: i16) -> f32 {
    if v == i16::MIN { 0.0 } else { 10f32.powf(f32::from(v) / 256.0 / 20.0) }
}

/// Gain of the bus column from a row: matrix cell times the master.
fn bus_gain(s: &State, col: usize, row: usize) -> f32 {
    let cell = lin(s.matrix[row * 6 + col]);
    // Main's master only scales the meter (protocol §9).
    let master = if col < 2 { 1.0 } else { lin(s.bus_master[col + 1]) };
    cell * master
}

/// Gain of a routing source code from a row (protocol §8).
fn source_gain(s: &State, code: u8, row: usize) -> f32 {
    let daw_row = |n: usize| 10 + n;
    let mono = |c0: usize| 0.5 * (bus_gain(s, c0, row) + bus_gain(s, c0 + 1, row));
    let mon = |v: i16| lin(v);
    let main_after_mono = |side: usize| {
        if s.monitor[0] != 0 {
            match s.mono_mode {
                1 => bus_gain(s, 0, row),
                2 => bus_gain(s, 1, row),
                _ => mono(0),
            }
        } else {
            bus_gain(s, side, row)
        }
    };
    match code {
        0x00..=0x05 => f32::from(u8::from(daw_row(code as usize) == row)),
        0x06..=0x0f => f32::from(u8::from((code - 6) as usize == row)),
        0x10 | 0x11 => 0.0,
        0x12 | 0x13 => bus_gain(s, (code - 0x12) as usize, row),
        0x14..=0x17 => bus_gain(s, (code - 0x12) as usize, row),
        0x18 => mono(0),
        0x19 => mono(2),
        0x1a => mono(4),
        0x1b | 0x1c => {
            if s.monitor[6] != 0 || s.monitor[2] != 0 {
                return 0.0;
            }
            let dim = if s.monitor[3] != 0 { mon(s.monitor[8]) } else { 1.0 };
            main_after_mono((code - 0x1b) as usize) * mon(s.monitor[7]) * dim
        }
        0x1d | 0x1e => {
            if s.monitor[6] == 0 || s.monitor[2] != 0 {
                return 0.0;
            }
            let dim = if s.monitor[3] != 0 { mon(s.monitor[8]) } else { 1.0 };
            main_after_mono((code - 0x1d) as usize) * mon(s.monitor[7]) * dim * mon(s.monitor[9])
        }
        0x1f | 0x20 => main_after_mono((code - 0x1f) as usize),
        _ => 0.0,
    }
}

fn gain(s: &State, ch: usize, row: usize) -> f32 {
    let g = source_gain(s, s.out_routing(ch), row);
    // FU 10 acts on the phones pair; the line outputs follow the monitor.
    if ch >= 4 {
        if s.out_mute[ch] != 0 {
            return 0.0;
        }
        g * lin(s.out_vol[ch])
    } else {
        g
    }
}

/// The raw side of a simulated card. It belongs to one enumeration: after
/// a re-enumeration it answers "disconnected", like a stale usbfs handle.
pub struct SimTransport {
    card: SimCard,
    generation: u32,
}

impl SimTransport {
    pub fn card(&self) -> &SimCard {
        &self.card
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
    /// The firmware did not recognise the request: STALL, no harm.
    Stall,
    /// The control thread stops for good.
    Hang(&'static str),
}

impl RawTransport for SimTransport {
    fn control_in(&mut self, setup: Setup) -> Result<Vec<u8>, UsbError> {
        let mut s = self.enter()?;
        s.received.push(setup);
        let answer = if setup.request_type == RT_GET && setup.unit() == 0 && setup.interface() == 4 || s.mode == dfu::Mode::Dfu {
            match s.dfu.control_in(setup) {
                Ok(d) => Answer::Data(d),
                Err(dfu::DfuError::Stall) => Answer::Stall,
            }
        } else {
            get(&mut s, setup)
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
        if setup.request_type == RT_SET && setup.unit() == 0 && setup.interface() == 4 || s.mode == dfu::Mode::Dfu {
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
        match set(&mut s, setup, data) {
            Answer::Data(_) => Ok(()),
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
        let hang_in_dfu = s.hang_in_dfu;
        *s = State::power_on(bcd);
        s.hang_in_dfu = hang_in_dfu;
        s.generation = generation;
        s.mode = mode;
        s.dfu = dfu;
    }
}

fn get(s: &mut State, setup: Setup) -> Answer {
    let (unit, cs, cn) = (setup.unit(), setup.cs(), setup.cn() as usize);
    if setup.request == REQ_MEM {
        if unit != 0x3c {
            return Answer::Stall;
        }
        return match setup.value {
            0 => Answer::Data(meter_inputs(s)),
            1 => Answer::Data(meter_buses(s)),
            2 => Answer::Data(s.in_clip.to_vec()),
            3 => Answer::Data(vec![0; 6]),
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
    let i16a = |v: i16| Answer::Data(v.to_le_bytes().to_vec());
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
            1 if (1..=6).contains(&cn) => Answer::Data(vec![s.out_mute[cn - 1]]),
            2 if cn <= 6 => i16a(s.out_vol_shadow[cn]),
            _ => Answer::Stall,
        },
        0x0b => {
            if cn > 12 {
                return Answer::Hang("FU 11 CN out of bounds");
            }
            match cs {
                1 => Answer::Data(vec![s.input_fu[cn][0] as u8]),
                2 => i16a(s.input_fu[cn][1]),
                0x0b => i16a(s.input_fu[cn][2]),
                0x0d => Answer::Data(vec![s.input_fu[cn][3] as u8]),
                _ => Answer::Stall,
            }
        }
        0x0c => match cs {
            2 if cn <= 6 => i16a(s.bus_master[cn]),
            _ => Answer::Stall,
        },
        0x36 => match cs {
            0x12 | 0x06 => i16a(s.monitor[mon_param(cs).unwrap() as usize]),
            0x17 => i16a(s.monitor[9]),
            0x01 => Answer::Data(vec![s.mono_mode]),
            0x15 => Answer::Data(vec![s.cue_solo]),
            // The talkback source read back 0 after a write on the card.
            0x08 => Answer::Data(vec![0]),
            0x00 | 0x03 | 0x04 | 0x05 | 0x07 | 0x0c => Answer::Data(vec![s.monitor[mon_param(cs).unwrap() as usize] as u8]),
            // The length comes from a register the call does not keep: zero
            // or a multiple of 64 hangs the thread (protocol §3).
            0x10 => Answer::Hang("GET 0x36 CS 0x10"),
            _ => Answer::Stall,
        },
        0x3e => match cs {
            0 => Answer::Data(s.rate.to_le_bytes().to_vec()),
            1 => Answer::Data(vec![s.clock_sel]),
            2 => Answer::Data(vec![s.sys_param2]),
            6 => Answer::Data(pop_event(s).to_vec()),
            _ => Answer::Stall,
        },
        0x28 if cs == 1 => Answer::Data(vec![s.clock_sel]),
        0x29 => match cs {
            1 => Answer::Data(s.rate.to_le_bytes().to_vec()),
            2 => Answer::Data(vec![1]),
            _ => Answer::Stall,
        },
        0x2c => match cs {
            1 => Answer::Data(44100u32.to_le_bytes().to_vec()),
            2 => Answer::Data(vec![0]),
            _ => Answer::Stall,
        },
        0x01 if cs == 0 => Answer::Data(vec![s.optical, 0, 0, 0]),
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
        }
        0x34 => {
            if cn >= 12 {
                return Answer::Hang("0x34 CN out of bounds");
            }
            s.rec_shadow[cn + 1] = data[0];
        }
        0x3c => {
            if cn >= 96 {
                return Answer::Hang("mixer CN out of bounds");
            }
            let Some(v) = v16 else { return Answer::Stall };
            s.matrix[cn] = v;
        }
        0x32 if cs == 6 && cn < 16 => s.mixsel[cn] = if data[0] == 0xff { 0x18 } else { data[0] },
        0x0c if cs == 2 && cn <= 6 => {
            let Some(v) = v16 else { return Answer::Stall };
            s.bus_master[cn] = v;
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
                        // The firmware clamps the outputs to [−128, 0] dB;
                        // the pair is linked.
                        let v = v.min(0);
                        let i = cn - 1;
                        s.out_vol[i] = v;
                        s.out_vol[i ^ 1] = v;
                        s.out_vol_shadow[(i ^ 1) + 1] = v;
                        s.store_set((CAT_OUT, i as u8, 0), true);
                    }
                }
                1 if cn >= 1 => {
                    let i = cn - 1;
                    s.out_mute[i] = data[0];
                    s.out_mute[i ^ 1] = data[0];
                    s.store_set((CAT_OUT, i as u8, 1), true);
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
            0x17
                // Alt trim lives on CN 1 only; another CN is ignored.
                if cn == 1 => {
                    let v = v16.unwrap_or(0);
                    // A write of the value already stored raises no flag
                    // (alt trim on the card, protocol §11).
                    let changed = s.monitor[9] != v;
                    s.monitor[9] = v;
                    s.store_set((CAT_MON, 0, 9), changed);
                }
            0x12 | 0x06 => {
                // The monitor section takes any int16 (protocol §3).
                let p = mon_param(cs).unwrap();
                let v = v16.unwrap_or(0);
                let changed = s.monitor[p as usize] != v;
                s.monitor[p as usize] = v;
                s.store_set((CAT_MON, 0, p), changed);
            }
            0x00 | 0x03 | 0x04 | 0x05 | 0x07 | 0x08 | 0x0c => {
                let p = mon_param(cs).unwrap();
                let v = i16::from(data[0]);
                let changed = s.monitor[p as usize] != v;
                s.monitor[p as usize] = v;
                s.store_set((CAT_MON, 0, p), changed);
            }
            0x01 => s.mono_mode = data[0],
            0x15 => s.cue_solo = data[0],
            0x10
                if cn == 0 => {
                    s.fkey = v16.unwrap_or(-1);
                    s.store_set((CAT_SYS, 0, 6), true);
                }
            0x18 => {}
            0x19 => return Answer::Stall,
            _ => {}
        },
        0x3e => match cs {
            1 => {
                s.clock_sel = data[0];
                s.store_set((CAT_SYS, 0, 1), true);
            }
            2 => {
                s.sys_param2 = data[0];
                s.store_set((CAT_SYS, 0, 2), true);
            }
            // Chip reset: the simulator treats it as a power cycle.
            0xff => {
                let bcd = s.bcd;
                let generation = s.generation + 1;
                *s = State::power_on(bcd);
                s.generation = generation;
            }
            _ => return Answer::Stall,
        },
        0x28 if cs == 1 => {
            s.clock_sel = data[0];
            s.store_set((CAT_SYS, 0, 1), true);
        }
        0x29 if cs == 1 => {
            let Some(rate) = bytes_u32(data) else { return Answer::Stall };
            if rate != s.rate && (22_579_200 % rate == 0 || 24_576_000 % rate == 0) {
                s.rate = rate;
                s.store_set((CAT_SYS, 0, 0), true);
            }
        }
        0x01 if cs == 0 => {
            s.optical = data[0];
            s.store_set((CAT_OPT, 0, 2), true);
        }
        _ => return Answer::Stall,
    }
    Answer::Data(Vec::new())
}

/// Take the lowest raised flag and encode it (protocol §11).
fn pop_event(s: &mut State) -> [u8; 4] {
    let Some(key) = s.flags.iter().next().copied() else {
        return [0, 0, 0, 0xff];
    };
    s.flags.remove(&key);
    let (cat, idx, p) = key;
    match cat {
        CAT_OUT => [
            match p {
                0 => 2,
                1 => 1,
                _ => 0xff,
            },
            idx,
            0,
            0x0a,
        ],
        CAT_OPT => {
            if p == 2 {
                [0, 0, 0, 0x01]
            } else {
                [p + 1, 0, 0, 0x2c + idx]
            }
        }
        CAT_SYS => match p {
            1 => [1, 0, 0, 0x28],
            6 => [0x10, 0, 0, 0x36],
            _ => [0, 0, 0, 0xff],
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

fn meter_inputs(s: &State) -> Vec<u8> {
    s.input_level.iter().flat_map(|&l| level_word(l)).collect()
}

fn meter_buses(s: &State) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    for col in 0..6 {
        // A bus meter sits after its master, Main's included (protocol §9).
        let master = lin(s.bus_master[col + 1]);
        let peak = (0..16)
            .map(|row| {
                let l = s.input_level[row];
                if l.is_finite() { 10f32.powf(l / 20.0) * lin(s.matrix[row * 6 + col]) * master } else { 0.0 }
            })
            .fold(0.0f32, f32::max);
        out.extend(level_word(if peak > 0.0 { 20.0 * peak.log10() } else { f32::NEG_INFINITY }));
    }
    out
}

#[cfg(test)]
mod tests;
