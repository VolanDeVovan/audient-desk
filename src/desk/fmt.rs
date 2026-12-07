//! The text forms of levels, pans and sample rates: one set for the
//! window, the command line, the tray and the history list.

use super::{OFF_DB, is_off};

/// A level without its unit: `−∞`, `−6.0`, `0.0`, `+1.5`.
pub fn level(db: f32) -> String {
    if is_off(db) {
        "−∞".into()
    } else if db >= 0.05 {
        format!("+{db:.1}")
    } else if db <= -0.05 {
        format!("−{:.1}", -db)
    } else {
        "0.0".into()
    }
}

/// A level with its unit: `−6.0 dB`; `−∞` carries none.
pub fn db(db: f32) -> String {
    if is_off(db) { level(db) } else { format!("{} dB", level(db)) }
}

/// A level in whole decibels, for a value that is never −∞: `−20`, `0`.
pub fn whole(db: f32) -> String {
    let v = db.round() as i32;
    if v < 0 { format!("−{}", -v) } else { v.to_string() }
}

/// A level as a text field starts it: ASCII, so it can be edited.
pub fn edit(db: f32) -> String {
    if is_off(db) { "-inf".into() } else { format!("{db:.1}") }
}

/// A typed level: `-6`, `−6`, `-6,5`, `-30dB`, `-inf`, `off`.
pub fn parse_level(s: &str) -> Option<f32> {
    let t = s.trim().trim_end_matches("dB").trim_end_matches("db").trim().replace('−', "-").replace(',', ".");
    if matches!(t.as_str(), "-inf" | "-∞" | "inf" | "off") {
        return Some(OFF_DB);
    }
    t.parse::<f32>().ok().filter(|x| x.is_finite())
}

/// Pan as text: `L30`, `C`, `R100` (spec §8.6).
pub fn pan(pan: f32) -> String {
    let v = (pan * 100.0).round() as i32;
    match v {
        0 => "C".into(),
        v if v < 0 => format!("L{}", -v),
        v => format!("R{v}"),
    }
}

pub fn parse_pan(s: &str) -> Option<f32> {
    let s = s.trim().to_ascii_uppercase();
    if s == "C" || s == "0" {
        return Some(0.0);
    }
    let (sign, rest) = match s.split_at(1) {
        ("L", r) => (-1.0, r),
        ("R", r) => (1.0, r),
        _ => return s.parse::<f32>().ok().filter(|v| (-100.0..=100.0).contains(v)).map(|v| v / 100.0),
    };
    let v: f32 = rest.trim().parse().ok()?;
    (0.0..=100.0).contains(&v).then_some(sign * v / 100.0)
}

/// 44100 → "44.1 kHz", 48000 → "48 kHz".
pub fn khz(hz: u32) -> String {
    let k = f64::from(hz) / 1000.0;
    if hz.is_multiple_of(1000) { format!("{k:.0} kHz") } else { format!("{k:.1} kHz") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_reads_the_same_everywhere() {
        assert_eq!(level(OFF_DB), "−∞");
        assert_eq!(level(-100.0), "−∞", "under the faders' range");
        assert_eq!(level(-8.0), "−8.0");
        assert_eq!(level(0.0), "0.0");
        assert_eq!(level(2.0), "+2.0");
        assert_eq!(db(-8.0), "−8.0 dB");
        assert_eq!(db(OFF_DB), "−∞");
        assert_eq!(whole(-20.4), "−20");
        assert_eq!(whole(-0.2), "0");
        assert_eq!(edit(OFF_DB), "-inf");
        assert_eq!(edit(-6.5), "-6.5");
    }

    #[test]
    fn a_typed_level_is_read_in_every_spelling() {
        assert_eq!(parse_level("−6"), Some(-6.0));
        assert_eq!(parse_level("-6,5"), Some(-6.5));
        assert_eq!(parse_level("-30dB"), Some(-30.0));
        assert_eq!(parse_level("-30 db"), Some(-30.0));
        assert_eq!(parse_level("-inf"), Some(OFF_DB));
        assert_eq!(parse_level("off"), Some(OFF_DB));
        assert_eq!(parse_level("x"), None);
        assert_eq!(parse_level("nan"), None);
    }

    #[test]
    fn pan_text_round_trips() {
        assert_eq!(pan(-0.3), "L30");
        assert_eq!(pan(0.0), "C");
        assert_eq!(pan(1.0), "R100");
        assert_eq!(parse_pan("l30"), Some(-0.3));
        assert_eq!(parse_pan("R100"), Some(1.0));
        assert_eq!(parse_pan("c"), Some(0.0));
        assert_eq!(parse_pan("R101"), None);
        assert_eq!(parse_pan("X5"), None);
    }
}
