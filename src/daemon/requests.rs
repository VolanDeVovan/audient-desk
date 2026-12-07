//! What clients ask for.

use super::hub::Hub;
use super::session::find_preset;
use crate::desk::Desk;
use crate::desk::image;
use crate::desk::ops;
use crate::desk::preset::{self, Preset};
use crate::device::Cmd;
use crate::ipc::{self, CardState, DaemonError, PresetInfo, Reply, Req};

/// How a request is answered.
pub(super) enum Answer {
    Now(Result<Reply, DaemonError>),
    /// When what it waits for has come in.
    Later,
    /// With `Done`, and the daemon stops.
    Quit,
}

impl Hub {
    fn step(&mut self, undo: bool) -> Result<Reply, DaemonError> {
        self.writable()?;
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        let before = s.file.desk.clone();
        let stepped = if undo { s.history.undo(&before) } else { s.history.redo(&before) };
        let (_, mut desk) = stepped.ok_or_else(|| DaemonError::Nothing(if undo { "undo" } else { "redo" }.into()))?;
        desk.guard_bypass(&s.profile, &before);
        s.file.desk = desk;
        self.commit(&before);
        self.broadcast();
        Ok(Reply::Done)
    }

    /// Take a client's request; `id` is the request's, for an answer that
    /// comes later.
    pub(super) fn handle(&mut self, client: u64, id: u64, req: Req) -> Answer {
        Answer::Now(match req {
            // Quitting mid-write would cut the image short.
            Req::Quit if self.fw.running() => Err(DaemonError::FirmwareBusy),
            Req::Quit => return Answer::Quit,
            // The reply waits for the index to come in.
            Req::FirmwareCheck => match self.firmware_check(client, id) {
                Ok(()) => return Answer::Later,
                Err(e) => Err(e),
            },
            Req::Status => Ok(Reply::Status(self.status())),
            Req::Rescan => {
                self.settings = self.cfg.store.load_settings().value.unwrap_or_default();
                self.scan();
                Ok(Reply::Status(self.status()))
            }
            Req::ClearClips => self.clear_clips(),
            Req::Subscribe { meters } => self.subscribe(client, meters),
            Req::Apply { op } => self.change(op),
            Req::Undo => self.step(true),
            Req::Redo => self.step(false),
            Req::Presets => self.presets(),
            Req::PresetLoad { name, confirmed, unmute } => self.preset_load(name, confirmed, unmute),
            Req::PresetSave { name } => self.preset_save(name),
            Req::PresetDelete { name } => self.preset_delete(name),
            Req::FirstRun { desk } => self.first_run(desk),
            Req::Restore => self.restore(),
            Req::Accept => self.accept(),
            Req::Reset => self.reset(),
            Req::PresetExport { name } => self.preset_export(name),
            Req::PresetImport { toml } => self.preset_import(toml),
            Req::FirmwareUpdate { version, file, untested } => self.firmware_update(version, file, untested),
            Req::FirmwareRevert => self.firmware_start(ipc::FirmwareTask::Revert, None, None),
            Req::FirmwareRestart => self.firmware_start(ipc::FirmwareTask::Restart, None, None),
            Req::FirmwareDismiss => self.firmware_dismiss(),
        })
    }

    fn clear_clips(&mut self) -> Result<Reply, DaemonError> {
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        s.clips.inputs.clear();
        s.clips.buses.clear();
        Ok(Reply::Done)
    }

    fn subscribe(&mut self, client: u64, meters: bool) -> Result<Reply, DaemonError> {
        if let Some(c) = self.clients.get_mut(&client) {
            c.subscribed = true;
            c.meters = meters;
        }
        self.update_watch();
        Ok(Reply::Status(self.status()))
    }

    /// A change to the model (spec §5.3).
    fn change(&mut self, op: ops::Op) -> Result<Reply, DaemonError> {
        // Quieter is taken while the saved state waits to be
        // written: the full write carries the mute bits.
        let quieter = matches!(op, ops::Op::Cut { on: true } | ops::Op::Dim { on: true } | ops::Op::PhonesMute { on: true });
        if quieter
            && let Some(s) = self.session.as_mut()
            && s.start.deferred().is_some()
            && s.state == CardState::Ok
        {
            ops::apply(&s.profile, &mut s.file.desk, &op)?;
            self.dirty = true;
            self.broadcast();
            return Ok(Reply::Done);
        }
        self.writable()?;
        let real = self.bus.real();
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        let before = s.file.desk.clone();
        // A step goes into the history as the level it reached.
        let op = op.resolve(&s.profile, &before)?;
        ops::apply(&s.profile, &mut s.file.desk, &op)?;
        if s.file.desk == before {
            return Ok(Reply::Done);
        }
        // On the real card a single change that needs an unverified
        // code is refused whole: the model must not claim what the
        // card never got.
        if real && let Some(old) = &s.sync.written {
            let reqs = image::build_over(&s.profile, &s.file.desk, Some(old)).diff(old);
            if reqs.iter().any(|r| !s.profile.write_verified(r)) {
                s.file.desk = before;
                return Err(DaemonError::Unverified(op.describe()));
            }
        }
        // A source chosen again answers the note that one was dropped.
        if matches!(op, ops::Op::TalkbackSource { .. }) {
            s.talkback_dropped = None;
        }
        if !op.is_momentary() {
            s.history.record_gesture(op.describe(), op.gesture(), before.clone(), s.file.desk.clone());
        }
        self.commit(&before);
        self.broadcast();
        Ok(Reply::Done)
    }

    fn presets(&self) -> Result<Reply, DaemonError> {
        let p = &self.session.as_ref().ok_or(DaemonError::NoDevice)?.profile;
        let mut v: Vec<PresetInfo> = preset::BUILTIN
            .iter()
            .filter(|n| preset::builtin(p, n).is_some())
            .map(|n| PresetInfo { name: n.to_string(), builtin: true, holds: vec![] })
            .collect();
        v.extend(self.cfg.store.presets(p.model()).into_iter().map(|x| PresetInfo {
            holds: x.holds().into_iter().map(str::to_string).collect(),
            name: x.name,
            builtin: false,
        }));
        Ok(Reply::Presets(v))
    }

    fn preset_load(&mut self, name: String, confirmed: bool, unmute: Option<bool>) -> Result<Reply, DaemonError> {
        self.writable()?;
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        let preset = find_preset(&self.cfg.store, &s.profile, &name).ok_or_else(|| DaemonError::Preset(format!("no preset {name}")))?;
        if !confirmed && let Some(preset::Confirm::Bypass(output)) = preset.needs_confirm(&s.profile, &s.file.desk) {
            return Err(DaemonError::Op(ops::OpError::NeedsConfirm { output, lowers_master_to: None }));
        }
        if unmute.is_none() && preset.unmutes(&s.file.desk) {
            return Err(DaemonError::PresetUnmutes(name));
        }
        let before = s.file.desk.clone();
        s.file.desk = preset.apply_to(&s.profile, &before, unmute.unwrap_or(false));
        s.file.preset = Some(name.clone());
        s.preset = Some(preset);
        // A load that changes nothing (Revert with no changes) must
        // not take the redo branch away.
        if s.file.desk != before {
            s.history.record(format!("Load preset {name}"), before.clone(), s.file.desk.clone());
        }
        self.commit(&before);
        self.broadcast();
        Ok(Reply::Done)
    }

    fn preset_save(&mut self, name: String) -> Result<Reply, DaemonError> {
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        let name = name.trim().to_string();
        if preset::BUILTIN.contains(&name.as_str()) {
            return Err(DaemonError::Preset(format!("{name} is built in; save under another name")));
        }
        let preset = Preset::capture(&s.profile, &s.file.desk, &name);
        if preset.name.is_empty() {
            return Err(DaemonError::Preset("a preset needs a name".into()));
        }
        self.cfg.store.save_preset(&preset).map_err(|e| DaemonError::Store(e.to_string()))?;
        s.file.preset = Some(preset.name.clone());
        s.preset = Some(preset);
        self.dirty = true;
        self.broadcast();
        Ok(Reply::Done)
    }

    fn preset_delete(&mut self, name: String) -> Result<Reply, DaemonError> {
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        self.cfg.store.delete_preset(s.profile.model(), &name).map_err(|e| DaemonError::Store(e.to_string()))?;
        if s.file.preset.as_deref() == Some(name.as_str()) {
            s.file.preset = None;
            s.preset = None;
            self.dirty = true;
        }
        self.broadcast();
        Ok(Reply::Done)
    }

    /// The first run, or the first run again (spec §8.8).
    fn first_run(&mut self, mut desk: Desk) -> Result<Reply, DaemonError> {
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        if let CardState::ReadOnly { reason } = &s.state {
            return Err(DaemonError::ReadOnly(reason.clone()));
        }
        desk.reconcile(&s.profile);
        crate::desk::ops::clean_names(&mut desk).map_err(|e| DaemonError::Other(e.to_string()))?;
        crate::desk::ops::check_first_run(&s.profile, &mut desk).map_err(|e| DaemonError::Other(e.to_string()))?;
        // A repeated first run in the wait before the deferred full
        // write would set the bypass guard from a level not yet read.
        if s.start.reading() || s.start.deferred().is_some() {
            return Err(DaemonError::NotReady { waiting_for_kernel: false });
        }
        // The monitor section stays as the card has it: the volume
        // where the knob is, Mute speakers or Quieter if pressed on
        // the panel (spec §8.8).
        desk.monitor = s.file.desk.monitor.clone();
        s.file.first_run_desk = Some(desk.clone());
        // Run again over a written card: a change like any other,
        // in the safe write order, with the monitor section kept
        // and an undo record (spec §6.2, §8.8).
        // Also before the card's first write (waiting for its ALSA
        // card): commit defers then, as for any change.
        if s.file.first_run_done {
            let before = s.file.desk.clone();
            desk.monitor = before.monitor.clone();
            desk.guard_bypass_all(&s.profile, &before);
            s.file.desk = desk;
            s.history.record("First run".into(), before.clone(), s.file.desk.clone());
            self.commit(&before);
            self.broadcast();
            return Ok(Reply::Done);
        }
        s.file.desk = desk;
        s.first_run_done();
        self.cfg.store.save_device(&s.profile, &s.file).map_err(|e| DaemonError::Store(e.to_string()))?;
        self.write_full();
        self.broadcast();
        Ok(Reply::Done)
    }

    /// Write the model over what another program changed.
    fn restore(&mut self) -> Result<Reply, DaemonError> {
        self.writable()?;
        if let Some(s) = &mut self.session {
            s.changed_outside = None;
        }
        self.write_full();
        self.broadcast();
        Ok(Reply::Done)
    }

    /// Take what another program changed into the model.
    fn accept(&mut self) -> Result<Reply, DaemonError> {
        self.writable()?;
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        if let Some(c) = &s.cmd {
            let _ = c.send(Cmd::ReadOutside);
        }
        Ok(Reply::Done)
    }

    /// Back to what the first run set.
    fn reset(&mut self) -> Result<Reply, DaemonError> {
        self.writable()?;
        let s = self.session.as_mut().ok_or(DaemonError::NoDevice)?;
        let before = s.file.desk.clone();
        let mut d = s.file.first_run_desk.clone().unwrap_or_else(|| Desk::factory(&s.profile));
        d.reconcile(&s.profile);
        // Reset clears mixes, outputs and names; the monitor section
        // (volume, Mute speakers, Quieter, headphone mute) stays as
        // the user left it, so nothing gets louder (spec §8.5).
        d.monitor = before.monitor.clone();
        d.guard_bypass_all(&s.profile, &before);
        s.file.desk = d;
        s.file.preset = None;
        s.preset = None;
        s.history.record("Reset".into(), before.clone(), s.file.desk.clone());
        self.commit(&before);
        self.broadcast();
        Ok(Reply::Done)
    }

    fn preset_export(&self, name: String) -> Result<Reply, DaemonError> {
        let s = self.session.as_ref().ok_or(DaemonError::NoDevice)?;
        let preset = find_preset(&self.cfg.store, &s.profile, &name).ok_or_else(|| DaemonError::Preset(format!("no preset {name}")))?;
        toml::to_string_pretty(&preset).map(Reply::Text).map_err(|e| DaemonError::Preset(e.to_string()))
    }

    fn preset_import(&mut self, toml: String) -> Result<Reply, DaemonError> {
        let s = self.session.as_ref().ok_or(DaemonError::NoDevice)?;
        // Read as the presets folder reads it: a file that loads
        // from there imports too.
        let mut preset = Preset::parse(&toml).map_err(DaemonError::Preset)?;
        if preset.model != s.profile.model() {
            return Err(DaemonError::Preset(format!("this preset is for {}", preset.model)));
        }
        preset.name = preset.name.trim().to_string();
        if preset.name.is_empty() || preset::BUILTIN.contains(&preset.name.as_str()) {
            return Err(DaemonError::Preset(format!("a preset cannot be called {:?}", preset.name)));
        }
        self.cfg.store.save_preset(&preset).map_err(|e| DaemonError::Store(e.to_string()))?;
        self.broadcast();
        Ok(Reply::Done)
    }

    fn firmware_dismiss(&mut self) -> Result<Reply, DaemonError> {
        if self.fw.job.as_ref().is_some_and(|j| !j.status.running) {
            self.fw.job = None;
            self.broadcast();
        }
        Ok(Reply::Done)
    }
}
