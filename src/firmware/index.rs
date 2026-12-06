//! The vendor's firmware index, `update.audient.com/products.json`
//! (spec §6.5).

use serde::{Deserialize, Serialize};

pub const URL: &str = "https://update.audient.com/products.json";

/// One firmware release of a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// "1.1.2".
    pub version: String,
    /// bcdDevice the card reports when running it.
    pub bcd: Option<u16>,
    pub url: String,
    /// MD5 of the file, hex.
    pub md5: Option<String>,
    pub changelog: String,
}

#[derive(Deserialize)]
struct Index {
    products: Vec<Product>,
}

#[derive(Deserialize)]
struct Product {
    slug: String,
    components: Vec<Component>,
}

#[derive(Deserialize)]
struct Component {
    slug: String,
    #[serde(default)]
    releases: Vec<RawRelease>,
}

#[derive(Deserialize)]
struct RawRelease {
    version: String,
    #[serde(default)]
    changelog: Option<String>,
    #[serde(default)]
    binary: Option<Binary>,
    #[serde(default)]
    checksum: Option<String>,
    #[serde(default)]
    device_release_number: Option<u16>,
}

#[derive(Deserialize)]
struct Binary {
    url: Option<String>,
}

/// "v1.1.2" → (1, 1, 2).
pub fn parse_version(v: &str) -> Option<(u8, u8, u8)> {
    let mut it = v.trim().trim_start_matches(['v', 'V']).split('.').map(|p| p.parse::<u8>().ok());
    let r = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(r)
}

/// Every firmware release of the product `slug`, newest first. Both
/// component kinds count: `firmware` (`.bin`, 1.0.x) and `firmware-img`
/// (`.img`, 1.1.x).
pub fn releases(json: &str, slug: &str) -> Result<Vec<Release>, String> {
    let index: Index = serde_json::from_str(json).map_err(|e| format!("the firmware index is unreadable: {e}"))?;
    let mut out: Vec<Release> = index
        .products
        .into_iter()
        .filter(|p| p.slug == slug)
        .flat_map(|p| p.components)
        .filter(|c| c.slug == "firmware" || c.slug == "firmware-img")
        .flat_map(|c| c.releases)
        .filter_map(|r| {
            let (a, b, c) = parse_version(&r.version)?;
            Some(Release {
                version: format!("{a}.{b}.{c}"),
                bcd: r.device_release_number,
                url: r.binary?.url?,
                md5: r.checksum.filter(|c| c.len() == 32),
                changelog: r.changelog.unwrap_or_default().trim().to_string(),
            })
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(parse_version(&r.version)));
    out.dedup_by(|a, b| a.version == b.version);
    Ok(out)
}

/// The index text from a URL, or from a file for tests and offline use.
pub fn fetch(source: &str) -> Result<String, String> {
    if let Some(path) = local(source) {
        return std::fs::read_to_string(path).map_err(|e| format!("{source}: {e}"));
    }
    ureq::get(source)
        .call()
        .map_err(|e| format!("fetching the firmware index: {e}"))?
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("fetching the firmware index: {e}"))
}

/// The bytes of a release file, checked against the index's MD5.
pub fn download(r: &Release) -> Result<Vec<u8>, String> {
    let bytes = match local(&r.url) {
        Some(path) => std::fs::read(path).map_err(|e| format!("{}: {e}", r.url))?,
        None => ureq::get(&r.url)
            .call()
            .map_err(|e| format!("downloading firmware {}: {e}", r.version))?
            .body_mut()
            .with_config()
            .limit(4 << 20)
            .read_to_vec()
            .map_err(|e| format!("downloading firmware {}: {e}", r.version))?,
    };
    if let Some(want) = &r.md5 {
        use md5::Digest;
        let got: String = md5::Md5::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if !got.eq_ignore_ascii_case(want) {
            return Err(format!("firmware {}: the download is damaged (checksum {got}, the index says {want})", r.version));
        }
    }
    Ok(bytes)
}

/// `file://` URLs and plain paths are read from disk.
fn local(source: &str) -> Option<&str> {
    if let Some(p) = source.strip_prefix("file://") {
        return Some(p);
    }
    source.starts_with('/').then_some(source)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_of_both_kinds_newest_first() {
        let json = r#"{"products":[
            {"slug":"id14","components":[{"slug":"firmware","releases":[{"version":"v9.9.9","binary":{"url":"x"}}]}]},
            {"slug":"id14-mkii","components":[
              {"slug":"firmware","releases":[{"version":"v1.0.9","changelog":"Fixed volume","binary":{"url":"a.bin"},"checksum":"118d441acd91b916d5cbe15057ad31bf","device_release_number":265}]},
              {"slug":"firmware-img","releases":[{"version":"v1.1.2","binary":{"url":"b.img"},"device_release_number":274},
                                                {"version":"v1.1.10","binary":{"url":"c.img"}},
                                                {"version":"broken","binary":{"url":"d"}}]}]}]}"#;
        let r = releases(json, "id14-mkii").unwrap();
        let v: Vec<&str> = r.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(v, ["1.1.10", "1.1.2", "1.0.9"]);
        assert_eq!(r[1].bcd, Some(0x0112));
        assert_eq!(r[2].changelog, "Fixed volume");
    }

    /// The index as the vendor serves it, where the local copy exists.
    #[test]
    fn the_vendor_index_has_the_id14_mkii() {
        let Ok(dir) = std::env::var("AUDIENT_DESK_VENDOR_FILES") else { return };
        let path = std::path::Path::new(&dir).join("products.json");
        let Ok(json) = std::fs::read_to_string(path) else { return };
        let r = releases(&json, "id14-mkii").unwrap();
        assert_eq!(r[0].version, "1.1.2");
        assert_eq!(r[0].bcd, Some(0x0112));
        assert!(r[0].url.ends_with("id14mk2_UPGRADE_firmware_v1_1_2.img?disposition=attachment"));
    }

    #[test]
    fn a_damaged_download_is_refused() {
        let dir = std::env::temp_dir().join(format!("audient-desk-fw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.img");
        std::fs::write(&path, b"abc").unwrap();
        let mut r = Release {
            version: "1.1.2".into(),
            bcd: None,
            url: path.display().to_string(),
            md5: Some("900150983cd24fb0d6963f7d28e17f72".into()),
            changelog: String::new(),
        };
        assert_eq!(download(&r).unwrap(), b"abc");
        r.md5 = Some("00000000000000000000000000000000".into());
        assert!(download(&r).unwrap_err().contains("damaged"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
