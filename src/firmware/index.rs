//! The vendor's firmware index, `update.audient.com/products.json`
//! (spec §6.5).

use serde::{Deserialize, Serialize};
use std::time::Duration;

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

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IndexError {
    #[error("the firmware index is unreadable: {0}")]
    Unreadable(String),
    #[error("{path}: {why}")]
    File { path: String, why: String },
    #[error("fetching the firmware index: {0}")]
    Fetch(String),
    #[error("downloading firmware {version}: {why}")]
    Download { version: String, why: String },
    #[error("firmware {version}: {url} is not an https address")]
    NotHttps { version: String, url: String },
    #[error("firmware {0}: the index gives no checksum for it")]
    NoChecksum(String),
    #[error("firmware {version}: the download is damaged (checksum {got}, the index says {want})")]
    Damaged { version: String, got: String, want: String },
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
pub fn releases(json: &str, slug: &str) -> Result<Vec<Release>, IndexError> {
    let index: Index = serde_json::from_str(json).map_err(|e| IndexError::Unreadable(e.to_string()))?;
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

/// The largest file read: an image is 128 KiB, its container a little more.
const MAX_FILE: u64 = 4 << 20;

/// A server that stops answering ends the request instead of holding the
/// card closed: the index answers a waiting client within its 10 s reply
/// time, and a download fails long before anyone gives up on it.
fn agent(total: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(5))).timeout_global(Some(total)).build().into()
}

/// A local firmware or index file, refused if it is not a plain file of
/// reasonable size (a FIFO or a device would block the daemon).
pub fn read_file(path: &str) -> Result<Vec<u8>, IndexError> {
    let file = |why: String| IndexError::File { path: path.to_string(), why };
    let m = std::fs::metadata(path).map_err(|e| file(e.to_string()))?;
    if !m.is_file() || m.len() > MAX_FILE {
        return Err(file("not a firmware file".into()));
    }
    std::fs::read(path).map_err(|e| file(e.to_string()))
}

/// The index text from a URL, or from a file for tests and offline use.
pub fn fetch(source: &str) -> Result<String, IndexError> {
    if let Some(path) = local(source) {
        return String::from_utf8(read_file(path)?).map_err(|e| IndexError::Unreadable(e.to_string()));
    }
    let fetch = |e: ureq::Error| IndexError::Fetch(e.to_string());
    agent(Duration::from_secs(8)).get(source).call().map_err(fetch)?.body_mut().read_to_string().map_err(fetch)
}

/// The bytes of a release file, checked against the index's MD5. `index`
/// is where the index came from: only an index that is a local file may
/// name local files, so an index from the network cannot make the daemon
/// read a file of the user's; from the network a file comes over https.
pub fn download(r: &Release, index: &str) -> Result<Vec<u8>, IndexError> {
    let version = || r.version.clone();
    let bytes = match local(&r.url) {
        Some(path) if local(index).is_some() => read_file(path)?,
        _ if r.url.starts_with("https://") => {
            let failed = |e: ureq::Error| IndexError::Download { version: version(), why: e.to_string() };
            let mut answer = agent(Duration::from_secs(60)).get(&r.url).call().map_err(failed)?;
            answer.body_mut().with_config().limit(MAX_FILE).read_to_vec().map_err(failed)?
        }
        _ => return Err(IndexError::NotHttps { version: version(), url: r.url.clone() }),
    };
    // A `.bin` has no check of its own but the tag: without the index's
    // checksum a cut download would pass.
    let want = r.md5.as_ref().ok_or_else(|| IndexError::NoChecksum(version()))?;
    use md5::Digest;
    let got: String = md5::Md5::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if !got.eq_ignore_ascii_case(want) {
        return Err(IndexError::Damaged { version: version(), got, want: want.clone() });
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

    /// The index as the vendor serves it.
    #[test]
    #[ignore = "needs a copy of the vendor's index, in the folder AUDIENT_DESK_VENDOR_FILES names"]
    fn the_vendor_index_has_the_id14_mkii() {
        let path = std::path::Path::new(&std::env::var("AUDIENT_DESK_VENDOR_FILES").unwrap()).join("products.json");
        let r = releases(&std::fs::read_to_string(path).unwrap(), "id14-mkii").unwrap();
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
        let index = dir.join("products.json").display().to_string();
        assert_eq!(download(&r, &index).unwrap(), b"abc");
        // An index from the network names no file of this machine, and
        // nothing is fetched without https.
        assert!(matches!(download(&r, URL), Err(IndexError::NotHttps { .. })));
        r.url = "http://update.audient.com/f.img".into();
        assert!(matches!(download(&r, URL), Err(IndexError::NotHttps { .. })));
        r.url = path.display().to_string();
        r.md5 = Some("00000000000000000000000000000000".into());
        assert!(matches!(download(&r, &index), Err(IndexError::Damaged { .. })));
        let _ = std::fs::remove_dir_all(dir);
    }
}
