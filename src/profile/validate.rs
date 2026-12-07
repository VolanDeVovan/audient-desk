//! What the code assumes of a profile, checked when it is parsed: a
//! profile that passes cannot ask the transport for a request the safe
//! list refuses, nor name a role, key or code that does not exist.

use std::collections::BTreeSet;

use super::safe::{SafeRow, ValueRule};
use super::{Enc, MeterBlock, Profile, Readable, targets, writable};
use crate::protocol::Dir;

/// The length of the event read the worker decodes (protocol §11).
const EVENT_LEN: u16 = 4;

/// Why a profile is refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Invalid {
    #[error("schema {0} is not supported")]
    Schema(u32),
    #[error("a register names unknown role {0}")]
    UnknownRole(String),
    #[error("{what} {key} is listed twice")]
    Duplicate { what: &'static str, key: String },
    #[error("input rows must be 0..n without gaps")]
    InputRows,
    #[error("bus columns must be 0..2n without gaps")]
    BusColumns,
    #[error("mixer {0} do not match the profile's list")]
    MixerSize(&'static str),
    #[error("pair {pair} names unknown input {input}")]
    PairInput { pair: String, input: String },
    #[error("input {input} names pair {pair} that does not list it")]
    InputPair { input: String, pair: String },
    #[error("routing code 0x{0:02x} is not in routing.codes")]
    UnknownCode(u8),
    #[error("verified register unit 0x{unit:02x} CS 0x{cs:02x} CN {cn} has no SET in the safe list")]
    NoSet { unit: u8, cs: u8, cn: u8 },
    #[error("register unit 0x{unit:02x} CS 0x{cs:02x} CN {cn} reads the truth and has no GET in the safe list")]
    NoGet { unit: u8, cs: u8, cn: u8 },
    #[error("register unit 0x{unit:02x} CS 0x{cs:02x} must never be read and has a GET in the safe list")]
    ForbiddenGet { unit: u8, cs: u8 },
    #[error("register unit 0x{unit:02x} CS 0x{cs:02x} is {enc} bytes long, its safe row {safe}")]
    Length { unit: u8, cs: u8, enc: u16, safe: u16 },
    #[error("register unit 0x{unit:02x} CS 0x{cs:02x}: its encoding allows values the safe list refuses")]
    Range { unit: u8, cs: u8 },
    #[error("{what} {value} is not a value the safe list takes")]
    Value { what: &'static str, value: i32 },
    #[error("meter block {block} of {len} bytes is not in the safe list")]
    Meters { block: u8, len: u16 },
    #[error("the event read is {EVENT_LEN} bytes on a control of the safe list")]
    Events,
    #[error("the safe list names unit 0")]
    SafeUnitZero,
    #[error("safe list, unit 0x{unit:02x}: wLength 0")]
    SafeNoLength { unit: u8 },
    #[error("safe list, unit 0x{unit:02x}: the CN range is reversed")]
    SafeRangeReversed { unit: u8 },
    #[error("a safe list must name the firmware it was derived from")]
    SafeNoFirmware,
}

fn unique<'a>(what: &'static str, keys: impl Iterator<Item = &'a str>) -> Result<(), Invalid> {
    let mut seen = BTreeSet::new();
    for k in keys {
        if !seen.insert(k) {
            return Err(Invalid::Duplicate { what, key: k.to_string() });
        }
    }
    Ok(())
}

/// Does every value the encoding can carry pass the row's rule?
fn within(enc: Enc, routing: bool, rule: &ValueRule) -> bool {
    match (enc, rule) {
        (Enc::Db256 { min, max }, ValueRule::Db256([lo, hi])) => lo <= &min && &max <= hi,
        (Enc::U8Max { max }, ValueRule::U8(list)) => (0..=max).all(|v| list.contains(&v)),
        (Enc::Bool8, ValueRule::U8(list)) => list.contains(&0) && list.contains(&1),
        // Single values: each is checked where the profile names it.
        (Enc::U8, ValueRule::Codes) => routing,
        (Enc::U8, ValueRule::U8(_)) => !routing,
        (Enc::I16, ValueRule::I16(_)) | (Enc::Bytes4, ValueRule::Bytes(_)) => true,
        _ => false,
    }
}

impl Profile {
    pub(super) fn validate(&self) -> Result<(), Invalid> {
        let f = &self.file;
        if f.schema != 1 {
            return Err(Invalid::Schema(f.schema));
        }
        unique("input", f.inputs.iter().map(|i| i.key.as_str()))?;
        unique("pair", f.pairs.iter().map(|p| p.key.as_str()))?;
        unique("bus", f.buses.iter().map(|b| b.key.as_str()))?;
        unique("output", f.outputs.iter().map(|o| o.key.as_str()))?;
        let hex = |v: u8| format!("0x{v:02x}");
        let codes: Vec<String> = f.routing.codes.iter().map(|c| hex(c.value)).collect();
        unique("routing code", codes.iter().map(String::as_str))?;
        let units: Vec<String> = f.entities.values().map(|e| hex(e.id)).chain(f.clock_sources.iter().map(|c| hex(c.id))).collect();
        unique("unit", units.iter().map(String::as_str))?;

        let mut rows: Vec<u8> = f.inputs.iter().map(|i| i.row).collect();
        rows.sort_unstable();
        if rows != (0..f.inputs.len() as u8).collect::<Vec<_>>() {
            return Err(Invalid::InputRows);
        }
        let mut cols: Vec<u8> = f.buses.iter().flat_map(|b| b.columns).collect();
        cols.sort_unstable();
        if cols != (0..(f.buses.len() * 2) as u8).collect::<Vec<_>>() {
            return Err(Invalid::BusColumns);
        }
        if let Some(m) = f.entities.get("mixer") {
            if m.inputs.is_some_and(|n| usize::from(n) != f.inputs.len()) {
                return Err(Invalid::MixerSize("inputs"));
            }
            if m.outputs.is_some_and(|n| usize::from(n) != f.buses.len() * 2) {
                return Err(Invalid::MixerSize("outputs"));
            }
        }
        for p in &f.pairs {
            if let Some(k) = p.inputs.iter().find(|k| self.input(k).is_none()) {
                return Err(Invalid::PairInput { pair: p.key.clone(), input: k.clone() });
            }
        }
        for i in &f.inputs {
            if let Some(p) = &i.pair
                && !f.pairs.iter().any(|x| &x.key == p && x.inputs.contains(&i.key))
            {
                return Err(Invalid::InputPair { input: i.key.clone(), pair: p.clone() });
            }
        }
        // Every code a routing table uses must be in the code list, so its
        // verification status is known.
        let r = &f.routing;
        let mut used: Vec<u8> = Vec::new();
        used.extend(r.out.main.line.iter().flatten());
        used.extend(r.out.main.phones.iter().flatten());
        used.extend(r.out.alt.iter().flatten());
        used.extend(r.out.cue.values().flatten());
        used.extend(r.out.mono_sum.values());
        used.extend(r.rec.main.iter().flatten());
        used.extend(r.rec.cue.values().flatten());
        used.extend(r.rec.mono_sum.values());
        used.extend(f.inputs.iter().map(|i| i.source_code));
        if let Some(c) = used.into_iter().find(|c| self.code(*c).is_none()) {
            return Err(Invalid::UnknownCode(c));
        }
        self.registers_fit_the_safe_list()?;
        self.values_fit_the_safe_list()?;
        self.reads_fit_the_safe_list()
    }

    /// Each register against the rows it is sent under: the length the
    /// encoding gives, the values it can carry, a SET where it is verified
    /// and a GET where it is read.
    fn registers_fit_the_safe_list(&self) -> Result<(), Invalid> {
        for e in targets::entries(&self.file) {
            let (def, cs) = (e.def, e.def.cs);
            let unit = self.unit(&def.unit).ok_or_else(|| Invalid::UnknownRole(def.unit.clone()))?;
            let len = def.enc.wire_len();
            let fits = |row: &SafeRow| if row.len == len { Ok(()) } else { Err(Invalid::Length { unit, cs, enc: len, safe: row.len }) };
            for &cn in &e.cns {
                match self.safe.row(Dir::Set, unit, cs, cn) {
                    Some(row) => {
                        fits(row)?;
                        if !row.values.as_ref().is_some_and(|rule| within(def.enc, e.routing, rule)) {
                            return Err(Invalid::Range { unit, cs });
                        }
                    }
                    // The transport would refuse what the profile allows.
                    None if writable(&def.verified) => return Err(Invalid::NoSet { unit, cs, cn }),
                    None => {}
                }
                match (self.safe.row(Dir::Get, unit, cs, cn), def.read) {
                    (Some(_), Readable::Forbidden) => return Err(Invalid::ForbiddenGet { unit, cs }),
                    (Some(row), _) => fits(row)?,
                    (None, Readable::Truth) => return Err(Invalid::NoGet { unit, cs, cn }),
                    (None, _) => {}
                }
            }
        }
        Ok(())
    }

    /// The single values the profile names, against the row of their
    /// register.
    fn values_fit_the_safe_list(&self) -> Result<(), Invalid> {
        let f = &self.file;
        let rule = |def: &super::RegDef, cn: u8| {
            let unit = self.unit(&def.unit)?;
            self.safe.row(Dir::Set, unit, def.cs, cn)?.values.as_ref()
        };
        let check = |what: &'static str, ok: bool, value: i32| if ok { Ok(()) } else { Err(Invalid::Value { what, value }) };
        if let Some(c) = &f.clock
            && let Some(ValueRule::U8(list)) = rule(&c.selector, c.selector.cn.unwrap_or(0))
        {
            for v in [c.internal, c.optical] {
                check("clock source", list.contains(&v), v.into())?;
            }
        }
        if let Some(o) = &f.optical
            && let Some(ValueRule::Bytes(list)) = rule(&o.reg, o.reg.cn.unwrap_or(0))
        {
            for v in [o.adat, o.spdif] {
                check("optical mode", list.iter().any(|b| b[..] == [v, 0, 0, 0]), v.into())?;
            }
        }
        if let Some(def) = &f.function_keys.reg {
            for k in 0..f.function_keys.count {
                if let Some(ValueRule::I16(list)) = rule(def, k) {
                    for v in f.function_keys.codes.values() {
                        check("function key code", list.contains(v), (*v).into())?;
                    }
                }
            }
        }
        // Talk's source is an input's code, or 0xff for none.
        if let Some(def) = &f.monitor.talkback_src
            && let Some(ValueRule::U8(list)) = rule(def, def.cn.unwrap_or(0))
        {
            for v in f.inputs.iter().map(|i| i.source_code).chain([0xff]) {
                check("talkback source", list.contains(&v), v.into())?;
            }
        }
        Ok(())
    }

    /// The reads that are no register: the meters and the event flags.
    fn reads_fit_the_safe_list(&self) -> Result<(), Invalid> {
        let f = &self.file;
        let m = &f.meters;
        let unit = self.unit(&m.unit).ok_or_else(|| Invalid::UnknownRole(m.unit.clone()))?;
        for MeterBlock { block, len } in [m.inputs, m.buses, m.in_clip, m.bus_clip] {
            if self.safe.row(Dir::GetMem, unit, 0, block).is_none_or(|row| row.len != len) {
                return Err(Invalid::Meters { block, len });
            }
        }
        if let Some(ev) = &f.events {
            let unit = self.unit(&ev.unit).ok_or_else(|| Invalid::UnknownRole(ev.unit.clone()))?;
            if ev.len != EVENT_LEN || self.safe.row(Dir::Get, unit, ev.cs, 0).is_none_or(|row| row.len != ev.len) {
                return Err(Invalid::Events);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ProfileError;

    const TEXT: &str = include_str!("id14mk2.toml");

    fn parse(from: &str, to: &str) -> Result<Profile, ProfileError> {
        assert!(TEXT.contains(from), "the profile no longer says {from:?}");
        Profile::parse("test", &TEXT.replacen(from, to, 1))
    }

    /// Why the built-in profile is refused with one piece of its text
    /// replaced.
    fn broken(from: &str, to: &str) -> Invalid {
        match parse(from, to) {
            Err(ProfileError::Invalid(_, e)) => e,
            Err(e) => panic!("{from:?} -> {to:?}: {e}"),
            Ok(_) => panic!("{from:?} -> {to:?} is taken"),
        }
    }

    #[test]
    fn names_and_shapes_must_agree() {
        assert_eq!(broken("schema = 1", "schema = 2"), Invalid::Schema(2));
        assert_eq!(broken("key = \"mic2\"", "key = \"mic1\""), Invalid::Duplicate { what: "input", key: "mic1".into() });
        assert_eq!(broken("id = 0x2c", "id = 0x29"), Invalid::Duplicate { what: "unit", key: "0x29".into() });
        assert_eq!(broken("source_code = 0x06", "source_code = 0x30"), Invalid::UnknownCode(0x30));
        assert_eq!(broken("kind = \"mixer\", inputs = 16", "kind = \"mixer\", inputs = 15"), Invalid::MixerSize("inputs"));
        assert_eq!(
            broken("pair = \"mics\"", "pair = \"computer12\""),
            Invalid::InputPair { input: "mic1".into(), pair: "computer12".into() }
        );
    }

    #[test]
    fn a_register_must_fit_its_safe_rows() {
        // The matrix up to +12 dB where the safe list ends at +6 dB.
        assert_eq!(
            broken("enc = { db256 = { min = -128.0, max = 6.0 } }", "enc = { db256 = { min = -128.0, max = 12.0 } }"),
            Invalid::Range { unit: 0x3c, cs: 1 }
        );
        assert_eq!(
            broken("cs = 0x0b, enc = \"i16\"", "cs = 0x0b, enc = \"u8\""),
            Invalid::Length { unit: 0x0b, cs: 0x0b, enc: 1, safe: 2 }
        );
        // The cue masters sit on CN 3 to 6 of the bus unit.
        assert_eq!(
            broken("unit = 0x0c\ncs = [2]\ncn = [1, 6]", "unit = 0x0c\ncs = [2]\ncn = [1, 4]"),
            Invalid::NoSet { unit: 0x0c, cs: 2, cn: 5 }
        );
        assert_eq!(
            broken("cs = 0x08, cn = 0, enc = \"u8\", read = \"forbidden\"", "cs = 0x08, cn = 0, enc = \"u8\", read = \"truth\""),
            Invalid::NoGet { unit: 0x36, cs: 8, cn: 0 }
        );
        assert_eq!(
            broken("cs = 0x04, cn = 0, enc = \"bool8\", read = \"truth\"", "cs = 0x04, cn = 0, enc = \"bool8\", read = \"forbidden\""),
            Invalid::ForbiddenGet { unit: 0x36, cs: 4 }
        );
    }

    #[test]
    fn a_named_value_must_be_one_the_safe_list_takes() {
        assert_eq!(broken("internal = 1", "internal = 3"), Invalid::Value { what: "clock source", value: 3 });
        assert_eq!(broken("spdif = 1", "spdif = 2"), Invalid::Value { what: "optical mode", value: 2 });
        assert_eq!(broken("talkback = 0x07,", "talkback = 0x09,"), Invalid::Value { what: "function key code", value: 9 });
    }

    #[test]
    fn meters_and_events_are_read_as_the_safe_list_has_them() {
        assert_eq!(broken("inputs = { block = 0, len = 32 }", "inputs = { block = 0, len = 64 }"), Invalid::Meters { block: 0, len: 64 });
        assert_eq!(broken("cs = 0x06\nlen = 4\nsource", "cs = 0x06\nlen = 8\nsource"), Invalid::Events);
    }

    #[test]
    fn a_safe_list_is_well_formed() {
        assert_eq!(broken("[safe]\nfirmware = [\"1.1.2\"]", "[safe]\nfirmware = []"), Invalid::SafeNoFirmware);
        assert_eq!(broken("[[safe.get]]\nunit = 0x01", "[[safe.get]]\nunit = 0x00"), Invalid::SafeUnitZero);
        assert_eq!(broken("cn = [1, 6]\nlen = 1", "cn = [6, 1]\nlen = 1"), Invalid::SafeRangeReversed { unit: 0x0a });
        assert_eq!(broken("unit = 0x3c\nblock = 0\nlen = 32", "unit = 0x3c\nblock = 0\nlen = 0"), Invalid::SafeNoLength { unit: 0x3c });
    }

    #[test]
    fn a_misspelt_field_is_refused() {
        let unknown = |from: &str, to: &str| matches!(parse(from, to), Err(ProfileError::Parse(..)));
        assert!(unknown("usb = { vendor = 0x2708,", "usb = { vendor = 0x2708, revision = 1,"));
        assert!(unknown("id = 0x29\nname", "id = 0x29\nrate = 1\nname"));
        assert!(unknown("inputs = { block = 0,", "inputs = { block = 0, unit = 1,"));
        assert!(unknown("method = \"loopback\" }", "method = \"loopback\", by = \"ear\" }"));
    }
}
