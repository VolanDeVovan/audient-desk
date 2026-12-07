//! One TOML file on disk, as the driver's store and the window's own
//! file keep theirs: written through a temporary file and `rename`, and a
//! file that cannot be read is renamed to `.broken` and replaced by
//! defaults.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};

#[derive(Debug, thiserror::Error)]
#[error("{path}: {source}")]
pub struct Error {
    pub path: PathBuf,
    pub source: std::io::Error,
}

/// The result of a load: the value and, if the file was broken, why.
pub struct Loaded<T> {
    pub value: Option<T>,
    pub broken: Option<PathBuf>,
}

/// Load a TOML file. A missing file is `None`; a file that does not parse
/// or fails `ok` is renamed to `.broken`.
pub fn load<T: DeserializeOwned>(path: &Path, ok: impl Fn(&T) -> bool) -> Loaded<T> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded { value: None, broken: None },
        Err(_) => return Loaded { value: None, broken: quarantine(path) },
    };
    match toml::from_str::<T>(&text) {
        Ok(v) if ok(&v) => Loaded { value: Some(v), broken: None },
        Ok(_) | Err(_) => {
            tracing::warn!("{} could not be read; starting with defaults", path.display());
            Loaded { value: None, broken: quarantine(path) }
        }
    }
}

/// Rename a file that cannot be used out of the way; where it went.
pub fn quarantine(path: &Path) -> Option<PathBuf> {
    let mut broken = path.with_extension("toml.broken");
    let mut n = 1;
    while broken.exists() {
        broken = path.with_extension(format!("toml.broken.{n}"));
        n += 1;
    }
    std::fs::rename(path, &broken).ok().map(|()| broken)
}

/// Write through a temporary file in the same directory and rename it over
/// the target, so a crash leaves either the old or the new file.
pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<(), Error> {
    let io = |source| Error { path: path.to_path_buf(), source };
    let text = toml::to_string_pretty(value).map_err(|e| io(std::io::Error::other(e)))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(io)?;
    let tmp = dir.join(format!(".{}.tmp-{}", path.file_name().unwrap().to_string_lossy(), std::process::id()));
    let mut f = std::fs::File::create(&tmp).map_err(io)?;
    f.write_all(text.as_bytes()).map_err(io)?;
    f.sync_all().map_err(io)?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(io)?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}
