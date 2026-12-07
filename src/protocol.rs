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

/// One class request to a unit of the card. A GET has a length and no
/// data, a SET data and no length of its own, a memory read a block in
/// place of a control: no other shape can be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Get {
        unit: u8,
        cs: u8,
        cn: u8,
        len: u16,
    },
    Set {
        unit: u8,
        cs: u8,
        cn: u8,
        data: Vec<u8>,
    },
    /// The meter blocks: the block number is wValue.
    GetMem {
        unit: u8,
        block: u8,
        len: u16,
    },
}

impl Request {
    pub fn get(unit: u8, cs: u8, cn: u8, len: u16) -> Self {
        Request::Get { unit, cs, cn, len }
    }

    pub fn set(unit: u8, cs: u8, cn: u8, data: Vec<u8>) -> Self {
        Request::Set { unit, cs, cn, data }
    }

    pub fn get_mem(unit: u8, block: u8, len: u16) -> Self {
        Request::GetMem { unit, block, len }
    }

    pub fn dir(&self) -> Dir {
        match self {
            Request::Get { .. } => Dir::Get,
            Request::Set { .. } => Dir::Set,
            Request::GetMem { .. } => Dir::GetMem,
        }
    }

    pub fn unit(&self) -> u8 {
        match self {
            Request::Get { unit, .. } | Request::Set { unit, .. } | Request::GetMem { unit, .. } => *unit,
        }
    }

    /// The control selector; 0 for a memory read, which has none.
    pub fn cs(&self) -> u8 {
        match self {
            Request::Get { cs, .. } | Request::Set { cs, .. } => *cs,
            Request::GetMem { .. } => 0,
        }
    }

    /// The channel, or the block of a memory read: the low byte of wValue.
    pub fn cn(&self) -> u8 {
        match self {
            Request::Get { cn, .. } | Request::Set { cn, .. } => *cn,
            Request::GetMem { block, .. } => *block,
        }
    }

    /// wLength. Data too long for it counts as the longest: no row of a
    /// safe list is that long, so the request is refused.
    pub fn w_length(&self) -> u16 {
        match self {
            Request::Get { len, .. } | Request::GetMem { len, .. } => *len,
            Request::Set { data, .. } => u16::try_from(data.len()).unwrap_or(u16::MAX),
        }
    }

    /// What a SET carries; empty for a read.
    pub fn data(&self) -> &[u8] {
        match self {
            Request::Set { data, .. } => data,
            _ => &[],
        }
    }

    pub fn w_value(&self) -> u16 {
        u16::from(self.cs()) << 8 | u16::from(self.cn())
    }

    /// The interface byte is the card's free DFU interface: the firmware
    /// routes by the unit in the high byte and ignores the low one
    /// (protocol §1).
    pub fn w_index(&self, interface: u8) -> u16 {
        u16::from(self.unit()) << 8 | u16::from(interface)
    }

    pub fn setup(&self, interface: u8) -> Setup {
        let (request_type, request) = match self.dir() {
            Dir::Get => (RT_GET, REQ_CUR),
            Dir::GetMem => (RT_GET, REQ_MEM),
            Dir::Set => (RT_SET, REQ_CUR),
        };
        Setup { request_type, request, value: self.w_value(), index: self.w_index(interface), length: self.w_length() }
    }
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Request::Get { unit, cs, cn, len } => write!(f, "GET unit 0x{unit:02x} CS 0x{cs:02x} CN {cn} len {len}"),
            Request::GetMem { unit, block, len } => write!(f, "GET MEM unit 0x{unit:02x} block {block} len {len}"),
            Request::Set { unit, cs, cn, data } => write!(f, "SET unit 0x{unit:02x} CS 0x{cs:02x} CN {cn} data {}", hex(data)),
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
