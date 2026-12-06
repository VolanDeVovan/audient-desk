//! Wire encoding of the Audient class requests (protocol §1).

use std::fmt;

/// bmRequestType of a class SET to an interface.
pub const RT_SET: u8 = 0x21;
/// bmRequestType of a class GET from an interface.
pub const RT_GET: u8 = 0xa1;
/// bRequest CUR.
pub const REQ_CUR: u8 = 1;
/// bRequest MEM, used only for the meter blocks.
pub const REQ_MEM: u8 = 3;

/// What a request does, as the safe list classifies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    Get,
    Set,
    GetMem,
}

/// One class request to a unit of the card.
///
/// `cs` and `cn` form wValue; for `GetMem` the block number is wValue and
/// travels in `cn` with `cs` = 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub dir: Dir,
    pub unit: u8,
    pub cs: u8,
    pub cn: u8,
    /// wLength of a GET; ignored for SET, whose length is `data.len()`.
    pub len: u16,
    pub data: Vec<u8>,
}

impl Request {
    pub fn get(unit: u8, cs: u8, cn: u8, len: u16) -> Self {
        Self { dir: Dir::Get, unit, cs, cn, len, data: Vec::new() }
    }

    pub fn set(unit: u8, cs: u8, cn: u8, data: Vec<u8>) -> Self {
        let len = data.len() as u16;
        Self { dir: Dir::Set, unit, cs, cn, len, data }
    }

    pub fn get_mem(unit: u8, block: u8, len: u16) -> Self {
        Self { dir: Dir::GetMem, unit, cs: 0, cn: block, len, data: Vec::new() }
    }

    pub fn w_value(&self) -> u16 {
        u16::from(self.cs) << 8 | u16::from(self.cn)
    }

    /// The interface byte is the card's free DFU interface: the firmware
    /// routes by the unit in the high byte and ignores the low one (§1).
    pub fn w_index(&self, interface: u8) -> u16 {
        u16::from(self.unit) << 8 | u16::from(interface)
    }

    pub fn setup(&self, interface: u8) -> Setup {
        let (request_type, request) = match self.dir {
            Dir::Get => (RT_GET, REQ_CUR),
            Dir::GetMem => (RT_GET, REQ_MEM),
            Dir::Set => (RT_SET, REQ_CUR),
        };
        let length = match self.dir {
            Dir::Set => self.data.len() as u16,
            _ => self.len,
        };
        Setup { request_type, request, value: self.w_value(), index: self.w_index(interface), length }
    }
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.dir {
            Dir::Get => write!(f, "GET unit 0x{:02x} CS 0x{:02x} CN {} len {}", self.unit, self.cs, self.cn, self.len),
            Dir::GetMem => write!(f, "GET MEM unit 0x{:02x} block {} len {}", self.unit, self.cn, self.len),
            Dir::Set => write!(f, "SET unit 0x{:02x} CS 0x{:02x} CN {} data {}", self.unit, self.cs, self.cn, hex(&self.data)),
        }
    }
}

/// A raw USB setup packet as it goes on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    pub fn is_in(&self) -> bool {
        self.request_type & 0x80 != 0
    }
    pub fn unit(&self) -> u8 {
        (self.index >> 8) as u8
    }
    pub fn interface(&self) -> u8 {
        self.index as u8
    }
    pub fn cs(&self) -> u8 {
        (self.value >> 8) as u8
    }
    pub fn cn(&self) -> u8 {
        self.value as u8
    }
}

impl fmt::Display for Setup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "bmRequestType 0x{:02x} bRequest 0x{:02x} wValue 0x{:04x} wIndex 0x{:04x} wLength {}",
            self.request_type, self.request, self.value, self.index, self.length
        )
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

/// Lowest level the card represents: int16 −32768 is −128 dB.
pub const DB_FLOOR: f32 = -128.0;

/// dB → UAC int16 in 1/256 dB, rounded and saturated.
pub fn db_to_i16(db: f32) -> i16 {
    if !db.is_finite() {
        return if db > 0.0 { i16::MAX } else { i16::MIN };
    }
    (db * 256.0).round().clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

pub fn i16_to_db(v: i16) -> f32 {
    f32::from(v) / 256.0
}

pub fn db_bytes(db: f32) -> Vec<u8> {
    db_to_i16(db).to_le_bytes().to_vec()
}

pub fn bytes_i16(b: &[u8]) -> Option<i16> {
    Some(i16::from_le_bytes([*b.first()?, *b.get(1)?]))
}

pub fn bytes_u32(b: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_packs_cs_cn_unit_and_interface() {
        let s = Request::set(0x36, 0x12, 0, db_bytes(-20.0)).setup(4);
        assert_eq!(s.request_type, 0x21);
        assert_eq!(s.request, 1);
        assert_eq!(s.value, 0x1200);
        assert_eq!(s.index, 0x3604);
        assert_eq!(s.length, 2);

        let g = Request::get(0x3c, 1, 95, 2).setup(4);
        assert_eq!((g.request_type, g.value, g.index, g.length), (0xa1, 0x015f, 0x3c04, 2));

        let m = Request::get_mem(0x3c, 3, 6).setup(4);
        assert_eq!((m.request_type, m.request, m.value, m.index, m.length), (0xa1, 3, 0x0003, 0x3c04, 6));
    }

    #[test]
    fn db_encoding_matches_uac() {
        assert_eq!(db_to_i16(0.0), 0);
        assert_eq!(db_to_i16(-128.0), i16::MIN);
        assert_eq!(db_to_i16(-15.0), -15 * 256);
        assert_eq!(db_to_i16(10.0), 0x0a00);
        assert_eq!(db_to_i16(-10.0) as u16, 0xf600);
        // Saturates instead of wrapping: +200 dB must not turn into a negative level.
        assert_eq!(db_to_i16(200.0), i16::MAX);
        assert_eq!(db_to_i16(f32::NEG_INFINITY), i16::MIN);
        assert_eq!(db_to_i16(f32::NAN), i16::MIN);
        assert_eq!(db_bytes(-6.0), vec![0x00, 0xfa]);
    }
}
