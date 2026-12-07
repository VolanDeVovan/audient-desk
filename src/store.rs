//! State, presets and settings on disk (spec §5.5). Every file carries a
//! schema version and is kept as [`crate::toml_file`] keeps one.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::desk::Desk;
use crate::desk::preset::Preset;
use crate::profile::Profile;
use crate::toml_file::{Error, Loaded, load, quarantine, save};

pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceFile {
    pub schema: u32,
    pub model: String,
    /// The first run was finished in the window: the daemon may write.
    pub first_run_done: bool,
    /// The preset last loaded or saved, for the "changed" mark.
    pub preset: Option<String>,
    pub desk: Desk,
    /// The desk the first run wrote: what Reset returns to (spec §8.5).
    pub first_run_desk: Option<Desk>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    // A hand-written file names only what it changes.
    #[serde(default = "schema")]
    pub schema: u32,
    #[serde(default = "yes")]
    pub check_firmware: bool,
}

fn yes() -> bool {
    true
}

fn schema() -> u32 {
    SCHEMA
}

impl Default for Settings {
    fn default() -> Self {
        Settings { schema: SCHEMA, check_firmware: true }
    }
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Store { root }
    }

    pub fn default_location() -> Self {
        Store::new(crate::runtime::config_dir())
    }

    /// The state of the model's card: the driver serves one card, so one
    /// file per model is all there is.
    pub fn device_path(&self, model: &str) -> PathBuf {
        self.root.join("devices").join(format!("{model}-default.toml"))
    }

    pub fn presets_dir(&self, model: &str) -> PathBuf {
        self.root.join("presets").join(model)
    }

    pub fn preset_path(&self, model: &str, name: &str) -> PathBuf {
        self.presets_dir(model).join(format!("{}.toml", file_stem(name)))
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join("settings.toml")
    }

    pub fn load_device(&self, p: &Profile) -> Loaded<DeviceFile> {
        let mut l: Loaded<DeviceFile> = load(&self.device_path(p.model()), |f: &DeviceFile| f.schema == SCHEMA && f.model == p.model());
        if let Some(f) = &mut l.value {
            f.desk.reconcile(p);
        }
        l
    }

    pub fn save_device(&self, p: &Profile, f: &DeviceFile) -> Result<(), Error> {
        save(&self.device_path(p.model()), f)
    }

    pub fn load_settings(&self) -> Loaded<Settings> {
        load(&self.settings_path(), |s: &Settings| s.schema == SCHEMA)
    }

    /// Saved presets of a model, by name.
    pub fn presets(&self, model: &str) -> Vec<Preset> {
        let Ok(dir) = std::fs::read_dir(self.presets_dir(model)) else { return vec![] };
        let mut out: Vec<Preset> = dir
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
            .filter_map(|e| load_preset(&e.path(), model))
            .collect();
        out.sort_by_key(|a| a.name.to_lowercase());
        out
    }

    pub fn save_preset(&self, preset: &Preset) -> Result<(), Error> {
        save(&self.preset_path(&preset.model, &preset.name), preset)
    }

    pub fn delete_preset(&self, model: &str, name: &str) -> Result<(), Error> {
        let path = self.preset_path(model, name);
        std::fs::remove_file(&path).map_err(|source| Error { path, source })
    }
}

/// A file name from a preset name: separators, control characters and a
/// leading dot are escaped as `%XX`, so two names never share a file.
fn file_stem(name: &str) -> String {
    let mut s = String::new();
    for (i, c) in name.chars().enumerate() {
        if c == '/' || c == '\\' || c == '%' || c.is_control() || (i == 0 && c == '.') {
            for b in c.to_string().bytes() {
                s += &format!("%{b:02X}");
            }
        } else {
            s.push(c);
        }
    }
    s
}

/// A preset file; one that does not parse is
/// renamed to `.broken`, one of another model is left alone.
fn load_preset(path: &Path, model: &str) -> Option<Preset> {
    let text = std::fs::read_to_string(path).ok()?;
    match Preset::parse(&text) {
        Ok(x) => (x.model == model).then_some(x),
        Err(e) => {
            tracing::warn!("{}: {e}", path.display());
            quarantine(path);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::ops::{Op, apply};
    use crate::profile::by_model;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("audient-desk-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn device_state_round_trips() {
        let p = by_model("id14mk2").unwrap();
        let s = Store::new(tmp("rt"));
        let mut desk = Desk::factory(&p);
        apply(&p, &mut desk, &Op::SendPan { input: "mic1".into(), mix: "a".into(), pan: -0.3 }).unwrap();
        apply(&p, &mut desk, &Op::Loopback { mix: None }).unwrap();
        apply(
            &p,
            &mut desk,
            &Op::OutputSource {
                output: "phones".into(),
                source: crate::desk::OutSource::Sides(crate::desk::Side::Mono("a".into()), crate::desk::Side::Mono("b".into())),
                confirmed: true,
            },
        )
        .unwrap();
        let f = DeviceFile {
            schema: SCHEMA,
            model: p.model().into(),
            first_run_done: true,
            preset: Some("Call".into()),
            desk,
            first_run_desk: None,
        };
        s.save_device(&p, &f).unwrap();
        let l = s.load_device(&p);
        assert_eq!(l.value.unwrap(), f);
        assert!(l.broken.is_none());
        let _ = std::fs::remove_dir_all(&s.root);
    }

    #[test]
    fn broken_file_is_set_aside() {
        let p = by_model("id14mk2").unwrap();
        let s = Store::new(tmp("broken"));
        let path = s.device_path("id14mk2");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "schema = 1\ndesk = [garbage").unwrap();
        let l = s.load_device(&p);
        assert!(l.value.is_none());
        let broken = l.broken.unwrap();
        assert!(broken.exists() && !path.exists());
        assert!(std::fs::read_to_string(broken).unwrap().contains("garbage"));
        // A second broken file does not overwrite the first.
        std::fs::write(&path, "x").unwrap();
        assert_ne!(s.load_device(&p).broken.unwrap(), path.with_extension("toml.broken"));
        let _ = std::fs::remove_dir_all(&s.root);
    }

    /// A state file as an install in use holds it; it carries a `port` key
    /// this build does not know, which must not make the file unreadable.
    #[test]
    fn a_state_file_in_use_still_loads() {
        let p = by_model("id14mk2").unwrap();
        let s = Store::new(tmp("in-use"));
        let path = s.device_path("id14mk2");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, include_str!("../tests/fixtures/state-id14mk2.toml")).unwrap();
        let l = s.load_device(&p);
        assert!(l.broken.is_none());
        let f = l.value.unwrap();
        assert!(f.first_run_done && f.first_run_desk.is_some());
        assert_eq!(f.preset.as_deref(), Some("Everyday"));
        assert_eq!(f.desk.inputs[0].sends[1].level, -8.0);
        assert_eq!(f.desk.monitor.level, -78.0);
        let _ = std::fs::remove_dir_all(&s.root);
    }

    #[test]
    fn newer_schema_is_not_trusted() {
        let p = by_model("id14mk2").unwrap();
        let s = Store::new(tmp("schema"));
        let f = DeviceFile {
            schema: SCHEMA + 1,
            model: "id14mk2".into(),
            first_run_done: true,
            preset: None,
            desk: Desk::factory(&p),
            first_run_desk: None,
        };
        s.save_device(&p, &f).unwrap();
        assert!(s.load_device(&p).value.is_none());
        let _ = std::fs::remove_dir_all(&s.root);
    }

    #[test]
    fn a_hand_written_settings_file_names_only_what_it_changes() {
        let dir = tmp("settings");
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "check_firmware = false\n").unwrap();
        let l = load::<Settings>(&path, |s| s.schema == SCHEMA);
        assert!(l.broken.is_none());
        assert!(!l.value.unwrap().check_firmware);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_replaces_atomically_and_leaves_no_temp() {
        let dir = tmp("atomic");
        let path = dir.join("settings.toml");
        save(&path, &Settings::default()).unwrap();
        save(&path, &Settings { schema: SCHEMA, check_firmware: false }).unwrap();
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(!load::<Settings>(&path, |_| true).value.unwrap().check_firmware);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn preset_names_cannot_escape_the_directory() {
        let s = Store::new(PathBuf::from("/x"));
        assert_eq!(s.preset_path("id14mk2", "../../etc/passwd"), PathBuf::from("/x/presets/id14mk2/%2E.%2F..%2Fetc%2Fpasswd.toml"));
        // Distinct names stay distinct files.
        assert_ne!(s.preset_path("id14mk2", "a/b"), s.preset_path("id14mk2", "a_b"));
    }
}
