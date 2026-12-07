//! Device profiles: a model of the card as data (spec §5.3, docs/profiles.md).
//!
//! The profile is the only place that knows entity numbers, codes and which
//! of them are verified, by a test on the card or by proof from the firmware
//! code. Everything that reaches the card is checked against it.

mod routing;
mod safe;
mod targets;
mod validate;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Deserializer};

pub use safe::{Refusal, SafeList};
pub use targets::WriteTarget;
pub use validate::Invalid;

/// How a code was verified (profiles §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// The closed loop: tone in, record channel 11 switched to the code.
    Loopback,
    /// A cable from an output to the inputs.
    Jumper,
    /// The official app's requests captured with usbmon.
    Usbmon,
    /// Another program wrote it on the card and the result was heard.
    Listening,
    /// Proof from the code, no card test: the request's path read in the
    /// firmware listing from the USB handler to the sample, with every range
    /// check on the way, and the app code that sends it. Holds for the
    /// values the proof covers and the firmware in `tested_firmware`.
    Firmware,
    /// Only read back. Proves the GET, not the effect of a SET.
    Read,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Verified {
    pub date: String,
    pub method: Method,
    #[serde(default)]
    pub note: Option<String>,
}

impl Verified {
    /// A code may be written when its effect was observed, not only read.
    pub fn allows_write(&self) -> bool {
        self.method != Method::Read
    }
}

pub fn writable(v: &Option<Verified>) -> bool {
    v.as_ref().is_some_and(Verified::allows_write)
}

/// How a register value is encoded on the wire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Enc {
    U8,
    Bool8,
    I16,
    Bytes4,
    Db256 { min: f32, max: f32 },
    U8Max { max: u8 },
}

impl Enc {
    pub fn wire_len(&self) -> u16 {
        match self {
            Enc::U8 | Enc::Bool8 | Enc::U8Max { .. } => 1,
            Enc::I16 | Enc::Db256 { .. } => 2,
            Enc::Bytes4 => 4,
        }
    }
}

/// What a GET of the register returns (protocol §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Readable {
    /// The value in effect, including changes made on the panel.
    Truth,
    /// What the host wrote last; nothing about the state before that.
    Shadow,
    /// Reading it can stop the card: never sent.
    Forbidden,
}

/// A register as the file gives it. `source` here, and `source`, `means`
/// and `verified` on codes, events and meters, are parsed and not read:
/// the file is the record of where each fact comes from, and a field
/// that is required cannot be left out of it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegDef {
    pub unit: String,
    pub cs: u8,
    #[serde(default)]
    pub cn: Option<u8>,
    #[serde(deserialize_with = "de_enc")]
    pub enc: Enc,
    pub read: Readable,
    pub source: String,
    #[serde(default)]
    pub verified: Option<Verified>,
}

fn de_enc<'de, D: Deserializer<'de>>(d: D) -> Result<Enc, D::Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    enum Tagged {
        Db256 { min: f32, max: f32 },
        U8 { max: u8 },
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Name(String),
        Tagged(Tagged),
    }
    Ok(match Raw::deserialize(d)? {
        Raw::Name(n) => match n.as_str() {
            "u8" => Enc::U8,
            "bool8" => Enc::Bool8,
            "i16" => Enc::I16,
            "bytes4" => Enc::Bytes4,
            other => return Err(serde::de::Error::custom(format!("unknown encoding {other}"))),
        },
        Raw::Tagged(Tagged::Db256 { min, max }) => Enc::Db256 { min, max },
        Raw::Tagged(Tagged::U8 { max }) => Enc::U8Max { max },
    })
}

/// A register with its unit resolved to a number.
#[derive(Debug, Clone)]
pub struct Reg {
    pub unit: u8,
    pub cs: u8,
    pub cn: u8,
    pub enc: Enc,
    pub read: Readable,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceInfo {
    pub model: String,
    pub name: String,
    pub app_name: String,
    pub usb: UsbId,
    pub tested_firmware: Vec<String>,
    pub control_interface: u8,
    /// The card's name in PipeWire, without the `alsa_card.` prefix.
    #[serde(default)]
    pub pipewire_card: Option<String>,
    /// The product's slug in the vendor's firmware index.
    #[serde(default)]
    pub update_slug: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsbId {
    pub vendor: u16,
    pub product: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Feature,
    Mixer,
    Extension,
    ClockSelector,
    InputTerminal,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    pub id: u8,
    pub kind: EntityKind,
    #[serde(default)]
    pub channels: Option<u8>,
    #[serde(default)]
    pub inputs: Option<u8>,
    #[serde(default)]
    pub outputs: Option<u8>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSource {
    pub id: u8,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Analogue,
    Digital,
    Daw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Cap {
    #[default]
    None,
    Hardware,
    Software,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Caps {
    #[serde(default)]
    pub boost: bool,
    #[serde(default)]
    pub polarity: bool,
    #[serde(default)]
    pub phantom: Cap,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub key: String,
    pub label: String,
    pub hw_name: String,
    pub kind: InputKind,
    pub row: u8,
    pub source_code: u8,
    #[serde(default)]
    pub pair: Option<String>,
    #[serde(default)]
    pub input_fu_cn: Option<u8>,
    /// Highest sample rate at which the channel carries audio (ADAT SMUX).
    #[serde(default)]
    pub max_rate: Option<u32>,
    #[serde(default)]
    pub usb_channel: Option<u8>,
    #[serde(default)]
    pub caps: Caps,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub key: String,
    pub label: String,
    pub inputs: [String; 2],
    /// Linked by default.
    pub stereo: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BusKind {
    Main,
    Cue,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Master {
    pub cn: [u8; 2],
    /// False for Main: FU 0x0c CN 2 scales Main R only and CN 1 nothing
    /// (protocol §9), so both are held at 0 dB.
    pub audible: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bus {
    pub key: String,
    pub label: String,
    pub hw_name: String,
    pub kind: BusKind,
    pub columns: [u8; 2],
    #[serde(default)]
    pub master: Option<Master>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutKind {
    Line,
    Phones,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorRole {
    Main,
    Alt,
    None,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    pub key: String,
    pub label: String,
    pub hw_name: String,
    pub kind: OutKind,
    pub routing_cn: Vec<u8>,
    pub monitor_role: MonitorRole,
    #[serde(default)]
    pub phones_index: Option<u8>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeDef {
    pub value: u8,
    pub means: String,
    pub source: String,
    #[serde(default)]
    pub verified: Option<Verified>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MainCodes {
    #[serde(default)]
    pub line: Option<[u8; 2]>,
    #[serde(default)]
    pub phones: Option<[u8; 2]>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutRouting {
    #[serde(default)]
    pub main: MainCodes,
    #[serde(default)]
    pub alt: Option<[u8; 2]>,
    #[serde(default)]
    pub cue: BTreeMap<String, [u8; 2]>,
    #[serde(default)]
    pub mono_sum: BTreeMap<String, u8>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecRouting {
    #[serde(default)]
    pub main: Option<[u8; 2]>,
    #[serde(default)]
    pub cue: BTreeMap<String, [u8; 2]>,
    #[serde(default)]
    pub mono_sum: BTreeMap<String, u8>,
    #[serde(default)]
    pub loopback_cn: Option<[u8; 2]>,
    pub channels: u8,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Routing {
    #[serde(default)]
    pub out_reg: Option<RegDef>,
    #[serde(default)]
    pub rec_reg: Option<RegDef>,
    #[serde(default)]
    pub codes: Vec<CodeDef>,
    pub out: OutRouting,
    pub rec: RecRouting,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorDef {
    pub dim_depth_default: f32,
    #[serde(default)]
    pub level: Option<RegDef>,
    #[serde(default)]
    pub cut: Option<RegDef>,
    #[serde(default)]
    pub dim: Option<RegDef>,
    #[serde(default)]
    pub dim_depth: Option<RegDef>,
    #[serde(default)]
    pub alt: Option<RegDef>,
    #[serde(default)]
    pub alt_trim: Option<RegDef>,
    #[serde(default)]
    pub mono: Option<RegDef>,
    #[serde(default)]
    pub mono_mode: Option<RegDef>,
    #[serde(default)]
    pub polarity: Option<RegDef>,
    #[serde(default)]
    pub talkback: Option<RegDef>,
    #[serde(default)]
    pub talkback_src: Option<RegDef>,
    #[serde(default)]
    pub cue_solo: Option<RegDef>,
    #[serde(default)]
    pub phones_level: Option<RegDef>,
    #[serde(default)]
    pub phones_mute: Option<RegDef>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct InputControls {
    #[serde(default)]
    pub polarity: Option<RegDef>,
    #[serde(default)]
    pub gain: Option<RegDef>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Optical {
    pub reg: RegDef,
    pub adat: u8,
    pub spdif: u8,
}

/// The clock selector and the values that name its sources (protocol §6).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockDef {
    pub selector: RegDef,
    pub internal: u8,
    pub optical: u8,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct FunctionKeys {
    pub count: u8,
    #[serde(default)]
    pub reg: Option<RegDef>,
    #[serde(default)]
    pub forbidden: Vec<i16>,
    #[serde(default)]
    pub codes: BTreeMap<String, i16>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsDef {
    pub unit: String,
    pub cs: u8,
    pub len: u16,
    pub source: String,
    #[serde(default)]
    pub verified: Option<Verified>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeterBlock {
    pub block: u8,
    pub len: u16,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetersDef {
    pub unit: String,
    pub inputs: MeterBlock,
    pub buses: MeterBlock,
    pub in_clip: MeterBlock,
    pub bus_clip: MeterBlock,
    #[serde(default)]
    pub verified: Option<Verified>,
}

/// The profile file as written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileFile {
    pub schema: u32,
    pub device: DeviceInfo,
    pub entities: BTreeMap<String, Entity>,
    #[serde(default)]
    pub clock_sources: Vec<ClockSource>,
    pub inputs: Vec<Input>,
    #[serde(default)]
    pub pairs: Vec<Pair>,
    pub buses: Vec<Bus>,
    pub outputs: Vec<Output>,
    #[serde(default)]
    pub matrix: Option<RegDef>,
    #[serde(default)]
    pub bus_master: Option<RegDef>,
    pub routing: Routing,
    pub monitor: MonitorDef,
    #[serde(default)]
    pub input_controls: InputControls,
    #[serde(default)]
    pub optical: Option<Optical>,
    #[serde(default)]
    pub clock: Option<ClockDef>,
    #[serde(default)]
    pub function_keys: FunctionKeys,
    #[serde(default)]
    pub events: Option<EventsDef>,
    pub meters: MetersDef,
    pub safe: safe::SafeFile,
}

/// A loaded, validated profile.
#[derive(Debug, Clone)]
pub struct Profile {
    pub file: ProfileFile,
    pub safe: SafeList,
    /// The registers that may be written, built from `file`.
    targets: Vec<WriteTarget>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("profile {0}: {1}")]
    Parse(String, toml::de::Error),
    #[error("profile {0}: {1}")]
    Invalid(String, Invalid),
}

const SOURCES: &[(&str, &str)] = &[("id14mk2", include_str!("id14mk2.toml"))];

/// The profiles built into the binary, parsed once: the tray asks for one
/// on every menu it draws, the hub on every scan.
static BUILTIN: LazyLock<Vec<Arc<Profile>>> =
    LazyLock::new(|| SOURCES.iter().map(|(name, text)| Arc::new(Profile::parse(name, text).expect("built-in profile is valid"))).collect());

/// All profiles built into the binary.
pub fn builtin() -> &'static [Arc<Profile>] {
    &BUILTIN
}

pub fn for_usb(vendor: u16, product: u16) -> Option<Arc<Profile>> {
    builtin().iter().find(|p| p.file.device.usb.vendor == vendor && p.file.device.usb.product == product).cloned()
}

pub fn by_model(model: &str) -> Option<Arc<Profile>> {
    builtin().iter().find(|p| p.file.device.model == model).cloned()
}

/// Vendor ID shared by every Audient interface.
pub const AUDIENT_VENDOR: u16 = 0x2708;

impl Profile {
    pub fn parse(name: &str, text: &str) -> Result<Self, ProfileError> {
        let file: ProfileFile = toml::from_str(text).map_err(|e| ProfileError::Parse(name.to_string(), e))?;
        let invalid = |e| ProfileError::Invalid(name.to_string(), e);
        let safe = SafeList::build(&file).map_err(invalid)?;
        let targets = targets::build(&file);
        let p = Profile { file, safe, targets };
        p.validate().map_err(invalid)?;
        Ok(p)
    }

    pub fn model(&self) -> &str {
        &self.file.device.model
    }

    pub fn unit(&self, role: &str) -> Option<u8> {
        self.file.entities.get(role).map(|e| e.id)
    }

    pub fn interface(&self) -> u8 {
        self.file.device.control_interface
    }

    /// Resolve a register definition; `None` when the file has no such unit.
    pub fn reg(&self, def: &RegDef) -> Option<Reg> {
        Some(Reg { unit: self.unit(&def.unit)?, cs: def.cs, cn: def.cn.unwrap_or(0), enc: def.enc, read: def.read })
    }

    pub fn reg_opt(&self, def: &Option<RegDef>) -> Option<Reg> {
        def.as_ref().and_then(|d| self.reg(d))
    }

    pub fn input(&self, key: &str) -> Option<&Input> {
        self.file.inputs.iter().find(|i| i.key == key)
    }

    pub fn bus(&self, key: &str) -> Option<&Bus> {
        self.file.buses.iter().find(|b| b.key == key)
    }

    pub fn output(&self, key: &str) -> Option<&Output> {
        self.file.outputs.iter().find(|o| o.key == key)
    }

    pub fn code(&self, value: u8) -> Option<&CodeDef> {
        self.file.routing.codes.iter().find(|c| c.value == value)
    }

    pub fn code_writable(&self, value: u8) -> bool {
        self.code(value).is_some_and(|c| writable(&c.verified))
    }

    /// Codes the firmware takes on the routing units.
    pub fn code_known(&self, value: u8) -> bool {
        self.code(value).is_some()
    }

    pub fn tested_firmware(&self, version: &str) -> bool {
        self.file.device.tested_firmware.iter().any(|v| v == version)
    }

    /// Every register definition in the profile.
    #[cfg(test)]
    pub fn reg_defs(&self) -> Vec<&RegDef> {
        targets::reg_defs(&self.file)
    }
}

impl fmt::Display for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.file.device.name)
    }
}

/// Firmware version from bcdDevice: 0x0112 → "1.1.2".
pub fn firmware_from_bcd(bcd: u16) -> String {
    format!("{}.{}.{}", bcd >> 8, (bcd >> 4) & 0xf, bcd & 0xf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_profiles_load() {
        let all = builtin();
        assert_eq!(all.len(), 1);
        let p = for_usb(0x2708, 0x0008).unwrap();
        assert_eq!(p.model(), "id14mk2");
        assert_eq!(p.file.inputs.len(), 16);
        assert_eq!(p.file.buses.len(), 3);
        assert_eq!(p.unit("monitor"), Some(0x36));
        assert_eq!(p.interface(), 4);
    }

    #[test]
    fn bcd_maps_to_version() {
        assert_eq!(firmware_from_bcd(0x0112), "1.1.2");
        assert_eq!(firmware_from_bcd(0x0109), "1.0.9");
    }

    #[test]
    fn id14_verification_matches_protocol() {
        let p = by_model("id14mk2").unwrap();
        let m = &p.file.monitor;
        let f = &p.file;
        // Verified on the card (protocol §13).
        for def in [&m.level, &m.cut, &m.dim, &m.dim_depth, &m.alt, &m.alt_trim, &m.mono, &m.mono_mode, &m.polarity, &m.cue_solo] {
            let v = def.as_ref().unwrap().verified.as_ref().unwrap();
            assert_ne!(v.method, Method::Firmware, "CS 0x{:02x}", def.as_ref().unwrap().cs);
        }
        assert!(writable(&f.matrix.as_ref().unwrap().verified));
        assert!(writable(&f.input_controls.gain.as_ref().unwrap().verified));
        // Proven from the firmware and app code (protocol §5, §6, §9).
        for def in [&m.talkback, &m.talkback_src, &f.input_controls.polarity, &f.function_keys.reg] {
            assert_eq!(def.as_ref().unwrap().verified.as_ref().unwrap().method, Method::Firmware);
        }
        assert_eq!(f.optical.as_ref().unwrap().reg.verified.as_ref().unwrap().method, Method::Firmware);
        assert_eq!(f.clock.as_ref().unwrap().selector.verified.as_ref().unwrap().method, Method::Firmware);
        for code in [0x00, 0x03, 0x04, 0x07, 0x08, 0x0f, 0x1b, 0x20] {
            assert!(p.code_writable(code), "0x{code:02x}");
        }
        // Not inputs, and "no source" plays a DC offset (protocol §8).
        for code in [0x10, 0x11, 0xff] {
            assert!(!p.code_writable(code), "0x{code:02x}");
        }
        // What reads the truth (protocol §4), and the two never read.
        for def in [&m.level, &m.cut, &m.dim, &m.alt, &m.mono, &m.polarity, &m.talkback, &m.mono_mode, &m.cue_solo] {
            assert_eq!(def.as_ref().unwrap().read, Readable::Truth);
        }
        assert_eq!(m.talkback_src.as_ref().unwrap().read, Readable::Forbidden);
        assert_eq!(f.function_keys.reg.as_ref().unwrap().read, Readable::Forbidden);
    }
}
