//! The safe request list (protocol §3): what the firmware takes without
//! stopping its control thread, with exact wLength and value ranges.

use std::fmt;

use serde::Deserialize;

use super::ProfileFile;
use crate::protocol::{Dir, Request, bytes_i16, bytes_u32};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeFile {
    /// Firmware versions whose request handlers this list was derived from.
    pub firmware: Vec<String>,
    #[serde(default)]
    pub get: Vec<GetRow>,
    #[serde(default)]
    pub get_mem: Vec<MemRow>,
    #[serde(default)]
    pub set: Vec<SetRow>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetRow {
    pub unit: u8,
    pub cs: Vec<u8>,
    pub cn: [u8; 2],
    pub len: u16,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemRow {
    pub unit: u8,
    pub block: u8,
    pub len: u16,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetRow {
    pub unit: u8,
    pub cs: Vec<u8>,
    pub cn: [u8; 2],
    pub len: u16,
    pub values: ValueRule,
}

/// Which values a SET may carry. The firmware does not range-check most
/// of them: a +80 dB monitor level is accepted as is (protocol §3).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ValueRule {
    U8(Vec<u8>),
    U8Range([u8; 2]),
    Db256([f32; 2]),
    I16(Vec<i16>),
    U32(Vec<u32>),
    Bytes(Vec<Vec<u8>>),
    /// One of the routing codes of the profile (protocol §8).
    Codes(bool),
}

/// One row of the list as the transport checks it.
#[derive(Debug, Clone)]
pub struct SafeRow {
    pub dir: Dir,
    pub unit: u8,
    pub cs: Vec<u8>,
    pub cn: (u8, u8),
    pub len: u16,
    pub values: Option<ValueRule>,
}

#[derive(Debug, Clone, Default)]
pub struct SafeList {
    pub firmware: Vec<String>,
    rows: Vec<SafeRow>,
    codes: Vec<u8>,
}

/// Why the transport refused a request. Nothing refused reaches the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    UnitZero,
    NotInList,
    WrongLength { want: u16, got: u16 },
    BadValue(String),
    NotVerified,
    Halted,
    MetersOnly,
    NothingAllowed,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::UnitZero => write!(f, "unit 0 is the DFU interface"),
            Refusal::NotInList => write!(f, "not in the safe list"),
            Refusal::WrongLength { want, got } => write!(f, "wLength {got}, the safe list has {want}"),
            Refusal::BadValue(v) => write!(f, "value out of range: {v}"),
            Refusal::NotVerified => write!(f, "the profile does not mark this code as verified"),
            Refusal::Halted => write!(f, "the card stopped responding; all requests are off"),
            Refusal::MetersOnly => write!(f, "read-only mode: only the meter read is allowed"),
            Refusal::NothingAllowed => write!(f, "no safe list for this model or firmware: nothing is sent"),
        }
    }
}

impl SafeList {
    pub(super) fn build(file: &ProfileFile) -> Result<Self, String> {
        let s = &file.safe;
        let mut rows = Vec::new();
        for r in &s.get {
            rows.push(SafeRow { dir: Dir::Get, unit: r.unit, cs: r.cs.clone(), cn: (r.cn[0], r.cn[1]), len: r.len, values: None });
        }
        for r in &s.get_mem {
            rows.push(SafeRow { dir: Dir::GetMem, unit: r.unit, cs: vec![0], cn: (r.block, r.block), len: r.len, values: None });
        }
        for r in &s.set {
            rows.push(SafeRow {
                dir: Dir::Set,
                unit: r.unit,
                cs: r.cs.clone(),
                cn: (r.cn[0], r.cn[1]),
                len: r.len,
                values: Some(r.values.clone()),
            });
        }
        for r in &rows {
            if r.len == 0 {
                return Err(format!("unit 0x{:02x}: wLength 0", r.unit));
            }
            if r.unit == 0 {
                return Err("the safe list names unit 0".into());
            }
            if r.cn.0 > r.cn.1 {
                return Err(format!("unit 0x{:02x}: CN range is reversed", r.unit));
            }
        }
        if !rows.is_empty() && s.firmware.is_empty() {
            return Err("a safe list must name the firmware it was derived from".into());
        }
        let codes = file.routing.codes.iter().map(|c| c.value).collect();
        Ok(SafeList { firmware: s.firmware.clone(), rows, codes })
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn covers_firmware(&self, version: &str) -> bool {
        self.firmware.iter().any(|v| v == version)
    }

    pub fn rows(&self) -> &[SafeRow] {
        &self.rows
    }

    pub fn has_set(&self, unit: u8, cs: u8) -> bool {
        self.rows.iter().any(|r| r.dir == Dir::Set && r.unit == unit && r.cs.contains(&cs))
    }

    /// Check one request against the list. This decides alone whether a
    /// request may go on the wire; the verification gate comes on top.
    pub fn check(&self, req: &Request) -> Result<(), Refusal> {
        if req.unit == 0 {
            return Err(Refusal::UnitZero);
        }
        let row = self
            .rows
            .iter()
            .find(|r| r.dir == req.dir && r.unit == req.unit && r.cs.contains(&req.cs) && (r.cn.0..=r.cn.1).contains(&req.cn))
            .ok_or(Refusal::NotInList)?;
        let got = match req.dir {
            Dir::Set => req.data.len() as u16,
            _ => req.len,
        };
        if got != row.len {
            return Err(Refusal::WrongLength { want: row.len, got });
        }
        if req.dir == Dir::Set {
            let rule = row.values.as_ref().ok_or(Refusal::NotInList)?;
            check_value(rule, &req.data, &self.codes)?;
        }
        Ok(())
    }
}

fn check_value(rule: &ValueRule, data: &[u8], codes: &[u8]) -> Result<(), Refusal> {
    let bad = || Refusal::BadValue(crate::protocol::hex(data));
    match rule {
        ValueRule::U8(list) => list.contains(&data[0]).then_some(()).ok_or_else(bad),
        ValueRule::U8Range([lo, hi]) => (*lo..=*hi).contains(&data[0]).then_some(()).ok_or_else(bad),
        ValueRule::Db256([min, max]) => {
            let v = bytes_i16(data).ok_or_else(bad)?;
            let db = f32::from(v) / 256.0;
            (db >= *min && db <= *max).then_some(()).ok_or_else(bad)
        }
        ValueRule::I16(list) => list.contains(&bytes_i16(data).ok_or_else(bad)?).then_some(()).ok_or_else(bad),
        ValueRule::U32(list) => list.contains(&bytes_u32(data).ok_or_else(bad)?).then_some(()).ok_or_else(bad),
        ValueRule::Bytes(list) => list.iter().any(|b| b == data).then_some(()).ok_or_else(bad),
        ValueRule::Codes(_) => codes.contains(&data[0]).then_some(()).ok_or_else(bad),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::by_model;
    use crate::protocol::db_bytes;

    fn list() -> SafeList {
        by_model("id14mk2").unwrap().safe.clone()
    }

    /// Protocol §3 copied by hand, independent of the profile TOML:
    /// (unit, CS list, CN range, wLength).
    type Row = (u8, &'static [u8], (u8, u8), u16);
    const GET_3: &[Row] = &[
        (0x01, &[0], (0, 0), 4),
        (0x0a, &[1], (1, 6), 1),
        (0x0a, &[2], (1, 6), 2),
        (0x0b, &[1, 0x0d], (0, 12), 1),
        (0x0b, &[2, 0x0b], (0, 12), 2),
        (0x0c, &[2], (0, 6), 2),
        (0x28, &[1], (0, 0), 1),
        (0x29, &[1], (0, 0), 4),
        (0x2c, &[1], (0, 0), 4),
        (0x29, &[2], (0, 0), 1),
        (0x2c, &[2], (0, 0), 1),
        (0x32, &[6], (0, 15), 1),
        (0x33, &[6], (0, 5), 1),
        (0x34, &[6], (0, 11), 1),
        (0x36, &[0, 1, 3, 4, 5, 7, 0x0c, 0x15], (0, 0), 1),
        (0x36, &[6, 0x12], (0, 0), 2),
        (0x36, &[0x17], (1, 1), 2),
        (0x3c, &[1], (0, 95), 2),
        (0x3e, &[0], (0, 0), 4),
        (0x3e, &[1, 2], (0, 0), 1),
        (0x3e, &[6], (0, 0), 4),
    ];
    const SET_3: &[Row] = &[
        (0x01, &[0], (0, 0), 4),
        (0x0a, &[1], (5, 6), 1),
        (0x0a, &[2], (5, 6), 2),
        (0x0b, &[0x0d], (1, 10), 1),
        (0x0b, &[0x0b], (1, 2), 2),
        (0x0c, &[2], (1, 6), 2),
        (0x28, &[1], (0, 0), 1),
        (0x33, &[6], (0, 5), 1),
        (0x34, &[6], (0, 11), 1),
        (0x36, &[0, 1, 3, 4, 5, 7, 8, 0x0c, 0x15], (0, 0), 1),
        (0x36, &[6, 0x12], (0, 0), 2),
        (0x36, &[0x10], (0, 0), 2),
        (0x36, &[0x17], (1, 1), 2),
        (0x3c, &[1], (0, 95), 2),
    ];
    const MEM_3: [u16; 4] = [32, 12, 16, 6];

    fn in_table(t: &[Row], r: &Request) -> bool {
        t.iter().any(|(u, cs, (lo, hi), len)| *u == r.unit && cs.contains(&r.cs) && (*lo..=*hi).contains(&r.cn) && *len == r.len)
    }

    /// Passes the structural part of the check (a value refusal still means
    /// the shape is in the list).
    fn shape_ok(list: &SafeList, r: &Request) -> bool {
        matches!(list.check(r), Ok(()) | Err(Refusal::BadValue(_)))
    }

    #[test]
    fn every_request_the_list_passes_is_in_protocol_3() {
        let p = by_model("id14mk2").unwrap();
        let lens = [1u16, 2, 3, 4, 5, 6, 8, 12, 16, 32, 64];
        // Every unit and CS of the descriptor and the firmware tables lie
        // below 0x40; the high values stand for the rest.
        let units: Vec<u8> = (0..=0x40).chain([0x7f, 0x80, 0xfe, 0xff]).collect();
        let css: Vec<u8> = (0..=0x20).chain([0x7f, 0x80, 0xff]).collect();
        for &unit in &units {
            for &cs in &css {
                for cn in 0..=0xffu8 {
                    for &len in &lens {
                        let g = Request::get(unit, cs, cn, len);
                        assert!(!shape_ok(&p.safe, &g) || in_table(GET_3, &g), "GET {g}");
                        let s = Request::set(unit, cs, cn, vec![0; usize::from(len)]);
                        assert!(!shape_ok(&p.safe, &s) || in_table(SET_3, &s), "SET {s}");
                    }
                }
            }
        }
        for unit in 0..=0xffu8 {
            for block in 0..=0xffu8 {
                for len in 0..=64u16 {
                    let m = Request::get_mem(unit, block, len);
                    let ok = unit == 0x3c && usize::from(block) < MEM_3.len() && MEM_3[usize::from(block)] == len;
                    assert!(!shape_ok(&p.safe, &m) || ok, "MEM {m}");
                }
            }
        }
    }

    #[test]
    fn refuses_the_requests_that_stop_the_card() {
        let s = list();
        // Array bounds in the firmware (protocol §3, mechanism 1).
        for cn in 6..=255u8 {
            assert_eq!(s.check(&Request::get(0x33, 6, cn, 1)), Err(Refusal::NotInList), "0x33 GET CN {cn}");
            assert_eq!(s.check(&Request::set(0x33, 6, cn, vec![0x1b])), Err(Refusal::NotInList), "0x33 SET CN {cn}");
        }
        for cn in 12..=255u8 {
            assert_eq!(s.check(&Request::get(0x34, 6, cn, 1)), Err(Refusal::NotInList));
            assert_eq!(s.check(&Request::set(0x34, 6, cn, vec![0x12])), Err(Refusal::NotInList));
        }
        for cn in 96..=255u8 {
            assert_eq!(s.check(&Request::get(0x3c, 1, cn, 2)), Err(Refusal::NotInList));
            assert_eq!(s.check(&Request::set(0x3c, 1, cn, db_bytes(0.0))), Err(Refusal::NotInList));
        }
        // Zero-length answers (mechanism 2).
        for block in 4..=255u8 {
            assert_eq!(s.check(&Request::get_mem(0x3c, block, 64)), Err(Refusal::NotInList));
        }
        for cn in 0..=255u8 {
            for len in [0, 1, 2, 4, 64] {
                assert_eq!(s.check(&Request::get(0x36, 0x10, cn, len)), Err(Refusal::NotInList), "0x36/0x10 CN {cn}");
            }
        }
        // Unit 0 on interface 4 is a DFU request.
        for dir in [Dir::Get, Dir::Set, Dir::GetMem] {
            let r = Request { dir, unit: 0, cs: 0, cn: 0, len: 0, data: vec![] };
            assert_eq!(s.check(&r), Err(Refusal::UnitZero));
        }
        // Never: chip reboot and "store standalone state".
        assert_eq!(s.check(&Request::set(0x3e, 0xff, 0, vec![0])), Err(Refusal::NotInList));
        assert_eq!(s.check(&Request::set(0x36, 0x18, 0, vec![0; 4])), Err(Refusal::NotInList));
    }

    #[test]
    fn exact_wlength_only() {
        let s = list();
        assert!(s.check(&Request::get(0x33, 6, 5, 1)).is_ok());
        assert_eq!(s.check(&Request::get(0x33, 6, 5, 2)), Err(Refusal::WrongLength { want: 1, got: 2 }));
        assert_eq!(s.check(&Request::get(0x33, 6, 5, 64)), Err(Refusal::WrongLength { want: 1, got: 64 }));
        assert_eq!(s.check(&Request::get_mem(0x3c, 0, 64)), Err(Refusal::WrongLength { want: 32, got: 64 }));
        assert_eq!(s.check(&Request::set(0x36, 0x12, 0, vec![0, 0, 0])), Err(Refusal::WrongLength { want: 2, got: 3 }));
        assert!(s.check(&Request::get_mem(0x3c, 3, 6)).is_ok());
    }

    #[test]
    fn levels_outside_the_profile_range_never_pass() {
        let s = list();
        // +80 dB, the firmware would take it (protocol §3).
        assert!(matches!(s.check(&Request::set(0x36, 0x12, 0, vec![0x00, 0x50])), Err(Refusal::BadValue(_))));
        for db in [0.004, 0.5, 1.0, 6.0, 80.0, 127.0] {
            assert!(s.check(&Request::set(0x36, 0x12, 0, db_bytes(db))).is_err(), "monitor {db}");
            assert!(s.check(&Request::set(0x0a, 2, 5, db_bytes(db))).is_err(), "phones {db}");
            assert!(s.check(&Request::set(0x0c, 2, 3, db_bytes(db))).is_err(), "master {db}");
            assert!(s.check(&Request::set(0x36, 6, 0, db_bytes(db))).is_err(), "dim depth {db}");
        }
        for db in [6.01, 7.0, 20.0, 127.0] {
            assert!(s.check(&Request::set(0x3c, 1, 0, db_bytes(db))).is_err(), "matrix {db}");
        }
        for db in [-12.01, 6.01, 12.0, 20.0, -40.0] {
            assert!(s.check(&Request::set(0x36, 0x17, 1, db_bytes(db))).is_err(), "alt trim {db}");
        }
        assert!(s.check(&Request::set(0x36, 0x17, 1, db_bytes(6.0))).is_ok());
        assert!(s.check(&Request::set(0x36, 0x12, 0, db_bytes(0.0))).is_ok());
        assert!(s.check(&Request::set(0x36, 0x12, 0, db_bytes(-128.0))).is_ok());
        assert!(s.check(&Request::set(0x3c, 1, 95, db_bytes(6.0))).is_ok());
        assert!(s.check(&Request::set(0x36, 0x17, 1, db_bytes(-12.0))).is_ok());
    }

    #[test]
    fn routing_codes_come_from_the_code_list() {
        let s = list();
        assert!(s.check(&Request::set(0x33, 6, 0, vec![0x1b])).is_ok());
        assert!(s.check(&Request::set(0x34, 6, 10, vec![0xff])).is_ok());
        for code in [0x21u8, 0x30, 0x80, 0xfe] {
            assert!(s.check(&Request::set(0x33, 6, 0, vec![code])).is_err());
        }
        assert!(s.check(&Request::set(0x36, 1, 0, vec![3])).is_err(), "mono mode 3");
        assert!(s.check(&Request::set(0x36, 4, 0, vec![2])).is_err(), "cut 2");
        assert!(s.check(&Request::set(0x0b, 0x0b, 1, db_bytes(20.0))).is_err(), "boost +20");
        assert!(s.check(&Request::set(0x29, 1, 0, 12345u32.to_le_bytes().to_vec())).is_err());
    }

    fn bad(s: &SafeList, r: Request) {
        assert!(matches!(s.check(&r), Err(Refusal::BadValue(_))), "{r}");
    }

    fn absent(s: &SafeList, r: Request) {
        assert_eq!(s.check(&r), Err(Refusal::NotInList), "{r}");
    }

    /// The ranges the firmware does not check itself (protocol §3, §9): one
    /// assertion per boundary.
    #[test]
    fn values_the_firmware_indexes_with_stay_in_range() {
        let s = list();
        // Talkback source: a store index on tile 1.
        assert!(s.check(&Request::set(0x36, 8, 0, vec![15])).is_ok());
        assert!(s.check(&Request::set(0x36, 8, 0, vec![0xff])).is_ok());
        bad(&s, Request::set(0x36, 8, 0, vec![16]));
        bad(&s, Request::set(0x36, 8, 0, vec![0x21]));
        bad(&s, Request::set(0x36, 8, 0, vec![0xfe]));
        bad(&s, Request::set(0x36, 7, 0, vec![2]));
        // The function key: six modes, exactly two bytes, CN 0 only.
        for mode in [-1i16, 0, 3, 5, 7, 0x0c] {
            assert!(s.check(&Request::set(0x36, 0x10, 0, mode.to_le_bytes().to_vec())).is_ok(), "{mode}");
        }
        for mode in [4i16, 8, 1] {
            bad(&s, Request::set(0x36, 0x10, 0, mode.to_le_bytes().to_vec()));
        }
        assert_eq!(s.check(&Request::set(0x36, 0x10, 0, vec![0])), Err(Refusal::WrongLength { want: 2, got: 1 }));
        absent(&s, Request::set(0x36, 0x10, 1, vec![0, 0]));
        // Input polarity: a byte 0/1 on CN 1..10.
        bad(&s, Request::set(0x0b, 0x0d, 1, vec![2]));
        assert!(s.check(&Request::set(0x0b, 0x0d, 10, vec![1])).is_ok());
        absent(&s, Request::set(0x0b, 0x0d, 11, vec![1]));
        absent(&s, Request::set(0x0b, 0x0d, 0, vec![1]));
        // Boost on the mics only, and never volume or mute.
        absent(&s, Request::set(0x0b, 0x0b, 3, vec![0, 0]));
        absent(&s, Request::set(0x0b, 1, 1, vec![0]));
        absent(&s, Request::set(0x0b, 2, 1, vec![0, 0]));
        // Optical mode.
        bad(&s, Request::set(0x01, 0, 0, vec![2, 0, 0, 0]));
        // Clock selector: Internal or Optical 1.
        bad(&s, Request::set(0x28, 1, 0, vec![0]));
        bad(&s, Request::set(0x28, 1, 0, vec![3]));
        assert!(s.check(&Request::set(0x28, 1, 0, vec![1])).is_ok());
        assert!(s.check(&Request::set(0x28, 1, 0, vec![2])).is_ok());
        // FU 0x0a CN 1..4: the monitor level, CUT and the Line 3/4 DAC.
        for cn in 1..=4 {
            absent(&s, Request::set(0x0a, 1, cn, vec![0]));
            absent(&s, Request::set(0x0a, 2, cn, vec![0, 0x80]));
        }
        assert!(s.check(&Request::set(0x0a, 2, 6, db_bytes(-20.0))).is_ok());
        // The rate, the mixer input selection and 0x3e are never written.
        absent(&s, Request::set(0x29, 1, 0, 48000u32.to_le_bytes().to_vec()));
        absent(&s, Request::set(0x32, 6, 0, vec![0]));
        absent(&s, Request::set(0x3e, 1, 0, vec![1]));
        // The talkback source never reads.
        absent(&s, Request::get(0x36, 8, 0, 1));
        // Alt trim up to +6 dB.
        bad(&s, Request::set(0x36, 0x17, 1, db_bytes(6.01)));
    }

    /// No row takes a SET of 0 bytes or of more than one packet.
    #[test]
    fn no_set_of_zero_or_65_bytes() {
        let s = list();
        for r in s.rows().iter().filter(|r| r.dir == Dir::Set) {
            for cs in &r.cs {
                for len in [0usize, 65] {
                    let q = Request::set(r.unit, *cs, r.cn.0, vec![0; len]);
                    assert!(matches!(s.check(&q), Err(Refusal::WrongLength { .. })), "{q}");
                }
            }
        }
    }
}
