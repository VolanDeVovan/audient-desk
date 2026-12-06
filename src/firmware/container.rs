//! The `AUDIENT_FIRMWARE` container and the image inside it (protocol §14).

/// The first 16 bytes of an `.img` file.
pub const SIGNATURE: &[u8; 16] = b"AUDIENT_FIRMWARE";

/// Largest update image the firmware writes (protocol §16).
pub const MAX_IMAGE: usize = 0x20000;

/// A firmware file checked and unpacked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firmware {
    /// VID and PID from the container; a `.bin` file carries none.
    pub usb: Option<(u16, u16)>,
    /// The version from the container, "1.1.2".
    pub version: Option<String>,
    /// What goes to the card: the record of an `.img`, a `.bin` whole.
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContainerError {
    #[error("the file is too short to be firmware")]
    Short,
    #[error("the file holds {0} images; audient-desk loads files with one")]
    Records(u8),
    #[error("the image lies outside the file")]
    OutOfFile,
    #[error("the image is {0} bytes; the interface takes at most {MAX_IMAGE}")]
    TooBig(usize),
    #[error("the image header gives a size of {0} bytes, which does not fit the file")]
    ImageSize(usize),
    #[error("not a firmware image: the image tag is missing")]
    NoTag,
    #[error("this firmware is for another device ({vendor:04x}:{product:04x})")]
    OtherDevice { vendor: u16, product: u16 },
}

/// XMOS stores the image with the nibbles of every byte swapped; swapped
/// back, the first word is the `libflash` tag `0x0FF51DE`.
pub fn image_tag_ok(payload: &[u8]) -> bool {
    let swap = |b: u8| b.rotate_left(4);
    payload.len() >= 4 && u32::from_le_bytes([swap(payload[0]), swap(payload[1]), swap(payload[2]), swap(payload[3])]) == 0x00FF_51DE
}

/// The image's own length from its `libflash` header (the word at +16,
/// nibbles swapped back). The payload may be longer: the vendor's files pad
/// it with zeros (0x13ab8 of 0x13b00 in 1.1.2), and the firmware's UPLOAD
/// reads back only the image this word gives (protocol §16).
pub fn image_size(payload: &[u8]) -> Option<usize> {
    let swap = |b: u8| b.rotate_left(4);
    let w = payload.get(16..20)?;
    Some(u32::from_le_bytes([swap(w[0]), swap(w[1]), swap(w[2]), swap(w[3])]) as usize)
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, ContainerError> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or(ContainerError::Short)
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, ContainerError> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or(ContainerError::Short)
}

/// Read an `.img` container or a bare `.bin` image.
pub fn parse(file: &[u8]) -> Result<Firmware, ContainerError> {
    let fw = if let Some(h) = file.strip_prefix(SIGNATURE.as_slice()) {
        let size = u32_at(h, 0)? as usize;
        let (vendor, product) = (u16_at(h, 4)?, u16_at(h, 6)?);
        let v = h.get(8..11).ok_or(ContainerError::Short)?;
        let count = *h.get(11).ok_or(ContainerError::Short)?;
        if count != 1 {
            return Err(ContainerError::Records(count));
        }
        let rec = SIGNATURE.len().checked_add(size).ok_or(ContainerError::OutOfFile)?;
        let (off, len) = (u32_at(file, rec)? as usize, u32_at(file, rec + 4)? as usize);
        let end = off.checked_add(len).ok_or(ContainerError::OutOfFile)?;
        let payload = file.get(off..end).ok_or(ContainerError::OutOfFile)?.to_vec();
        Firmware { usb: Some((vendor, product)), version: Some(format!("{}.{}.{}", v[0], v[1], v[2])), payload }
    } else {
        Firmware { usb: None, version: None, payload: file.to_vec() }
    };
    if fw.payload.len() > MAX_IMAGE {
        return Err(ContainerError::TooBig(fw.payload.len()));
    }
    if !image_tag_ok(&fw.payload) {
        return Err(ContainerError::NoTag);
    }
    // The header alone is 0x40 bytes; a size past the payload would have
    // the read-back ask for bytes that were never sent.
    match image_size(&fw.payload) {
        Some(n) if (0x40..=fw.payload.len()).contains(&n) => Ok(fw),
        n => Err(ContainerError::ImageSize(n.unwrap_or(0))),
    }
}

impl Firmware {
    /// The firmware writes an image of any model (the tag is the same for
    /// every XMOS part): the container is the only check (protocol §16).
    pub fn check_device(&self, vendor: u16, product: u16) -> Result<(), ContainerError> {
        match self.usb {
            Some((v, p)) if (v, p) != (vendor, product) => Err(ContainerError::OtherDevice { vendor: v, product: p }),
            _ => Ok(()),
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_img_gives_its_record_and_a_bin_itself() {
        let payload = sample_payload((1, 1, 2), 1000);
        let fw = parse(&sample_container((0x2708, 0x0008), (1, 1, 2), &payload)).unwrap();
        assert_eq!(fw.payload, payload);
        assert_eq!(fw.version.as_deref(), Some("1.1.2"));
        assert!(fw.check_device(0x2708, 0x0008).is_ok());
        assert_eq!(fw.check_device(0x2708, 0x0009), Err(ContainerError::OtherDevice { vendor: 0x2708, product: 0x0008 }));
        let bin = parse(&payload).unwrap();
        assert_eq!((bin.usb, bin.payload.len()), (None, 1000));
    }

    #[test]
    fn broken_files_are_refused() {
        let payload = sample_payload((1, 1, 2), 200);
        let mut f = sample_container((0x2708, 0x0008), (1, 1, 2), &payload);
        f.truncate(f.len() - 1);
        assert_eq!(parse(&f), Err(ContainerError::OutOfFile));
        assert_eq!(parse(b"not firmware"), Err(ContainerError::NoTag));
        assert_eq!(parse(&sample_payload((1, 1, 2), MAX_IMAGE + 1)), Err(ContainerError::TooBig(MAX_IMAGE + 1)));
        let mut two = sample_container((0x2708, 0x0008), (1, 1, 2), &payload);
        two[16 + 11] = 2;
        assert_eq!(parse(&two), Err(ContainerError::Records(2)));
        let mut long = payload.clone();
        long[16] = 0xff;
        assert!(matches!(parse(&long), Err(ContainerError::ImageSize(_))));
    }

    /// The vendor's own file, from the folder `AUDIENT_DESK_VENDOR_FILES`
    /// names (it is never committed).
    #[test]
    fn the_vendor_file_parses() {
        let Ok(dir) = std::env::var("AUDIENT_DESK_VENDOR_FILES") else { return };
        let path = std::path::Path::new(&dir).join("id14mk2_UPGRADE_firmware_v1_1_2.img");
        let Ok(file) = std::fs::read(path) else { return };
        let fw = parse(&file).unwrap();
        assert_eq!((fw.usb, fw.version.as_deref(), fw.payload.len()), (Some((0x2708, 0x0008)), Some("1.1.2"), 0x13b00));
        assert_eq!(image_size(&fw.payload), Some(0x13ab8));
    }
}
