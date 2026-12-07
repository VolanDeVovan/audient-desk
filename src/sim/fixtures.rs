//! Firmware files for the tests: images the simulated card takes, the
//! vendor's container around them, and an index that lists them.

use crate::firmware::container::SIGNATURE;

/// Test images: the tag, a version marker the simulator reads, the image
/// size at +16, and filler.
pub fn sample_payload(version: (u8, u8, u8), len: usize) -> Vec<u8> {
    padded_payload(version, len, 0)
}

/// A test image of `len` bytes followed by `pad` zeros, as the vendor pads.
pub fn padded_payload(version: (u8, u8, u8), len: usize, pad: usize) -> Vec<u8> {
    let swap = |b: u8| b.rotate_left(4);
    let mut p: Vec<u8> = 0x00FF_51DEu32.to_le_bytes().iter().map(|b| swap(*b)).collect();
    p.extend_from_slice(b"SIMVER");
    p.extend_from_slice(&[version.0, version.1, version.2]);
    let mut x = 0x1234_5678u32;
    while p.len() < len {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        p.push(x as u8);
    }
    let len = len.max(0x40);
    p.truncate(len);
    for (i, b) in (len as u32).to_le_bytes().iter().enumerate() {
        p[16 + i] = swap(*b);
    }
    p.resize(len + pad, 0);
    p
}

/// An `.img` container around `payload`, laid out like the vendor's files.
pub fn sample_container(usb: (u16, u16), version: (u8, u8, u8), payload: &[u8]) -> Vec<u8> {
    let mut f = SIGNATURE.to_vec();
    f.extend_from_slice(&0x10u32.to_le_bytes());
    f.extend_from_slice(&usb.0.to_le_bytes());
    f.extend_from_slice(&usb.1.to_le_bytes());
    f.extend_from_slice(&[version.0, version.1, version.2, 1]);
    f.extend_from_slice(&8u32.to_le_bytes());
    f.extend_from_slice(&0x28u32.to_le_bytes());
    f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    f.extend_from_slice(payload);
    f
}

/// A minimal index for tests: one `.img` release per entry.
pub fn sample_index(slug: &str, releases: &[(&str, u16, &str, &str)]) -> String {
    let rel: Vec<serde_json::Value> = releases
        .iter()
        .map(|(v, bcd, url, md5)| {
            serde_json::json!({"version": format!("v{v}"), "changelog": format!("Changes in {v}"), "binary": {"url": url},
                "checksum": md5, "device_release_number": bcd})
        })
        .collect();
    serde_json::json!({"products": [{"slug": slug, "components": [{"slug": "firmware-img", "releases": rel}]}]}).to_string()
}
