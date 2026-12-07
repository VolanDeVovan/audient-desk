//! Presets: the menu in the header and the list on the Device page.

use iced::Task;

use super::*;

impl App {
    /// A preset is picked, loaded, saved or moved in or out as a file.
    pub(super) fn preset_update(&mut self, m: PresetMsg) -> Task<Message> {
        match m {
            PresetMsg::List(v) => self.presets = v,
            PresetMsg::Pick(n) => self.preset_pick = Some(n),
            PresetMsg::Load(name) => {
                self.menu = None;
                return self.load_preset(name, false, None);
            }
            PresetMsg::Save => {
                self.menu = None;
                if let Some(name) = self.device().and_then(|d| d.preset.clone()) {
                    return self.send(Req::PresetSave { name }).chain(self.fetch_presets());
                }
            }
            PresetMsg::Revert => {
                self.menu = None;
                if let Some(name) = self.device().and_then(|d| d.preset.clone()) {
                    return self.load_preset(name, false, None);
                }
            }
            PresetMsg::SaveAs(t) => {
                self.menu = None;
                let opened = self.save_as.is_none() && t.is_some();
                self.save_as = t;
                if opened {
                    return focus_edit();
                }
            }
            PresetMsg::SaveAsDone => {
                let name = self.save_as.as_deref().unwrap_or_default().trim().to_string();
                if !name.is_empty() {
                    self.save_as = None;
                    self.preset_pick = Some(name.clone());
                    return self.send(Req::PresetSave { name }).chain(self.fetch_presets());
                }
            }
            PresetMsg::Delete(name) => return self.send(Req::PresetDelete { name }).chain(self.fetch_presets()),
            PresetMsg::Export(name) => {
                return self.send_then(Req::PresetExport { name: name.clone() }, move |r| match r {
                    Reply::Text(t) => Message::Preset(PresetMsg::SaveExport(name.clone(), t)),
                    _ => Message::Nothing,
                });
            }
            PresetMsg::Import => {
                return Task::perform(
                    async {
                        let f = rfd::AsyncFileDialog::new().add_filter("Preset", &["toml"]).pick_file().await?;
                        Some(String::from_utf8_lossy(&f.read().await).into_owned())
                    },
                    |t| t.map_or(Message::Nothing, |x| Message::Preset(PresetMsg::ImportText(x))),
                );
            }
            PresetMsg::SaveExport(name, toml) => {
                return Task::perform(
                    async move {
                        let Some(f) = rfd::AsyncFileDialog::new().set_file_name(format!("{name}.toml")).save_file().await else {
                            return Ok(());
                        };
                        f.write(toml.as_bytes()).await.map_err(|e| e.to_string())
                    },
                    done,
                );
            }
            PresetMsg::ImportText(toml) => return self.send(Req::PresetImport { toml }).chain(self.fetch_presets()),
        }
        Task::none()
    }

    pub(super) fn fetch_presets(&self) -> Task<Message> {
        self.send_then(Req::Presets, |r| match r {
            Reply::Presets(v) => Message::Preset(PresetMsg::List(v)),
            _ => Message::Nothing,
        })
    }

    pub(super) fn load_preset(&self, name: String, confirmed: bool, unmute: Option<bool>) -> Task<Message> {
        self.send(Req::PresetLoad { name, confirmed, unmute })
    }
}
