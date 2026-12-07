//! The status clients are told: the card, its clock, its PipeWire nodes.

use super::clock::clock_status;
use super::pipewire;
use super::session::Session;
use crate::device::access::Standing;
use crate::ipc::{self, CardState, DeviceStatus};
use crate::profile;

pub(super) fn reason(s: &Standing) -> String {
    match s {
        Standing::Ok => "ok".into(),
        Standing::ProfileMismatch { problems } => format!("profile does not match the device: {}", problems.join("; ")),
        Standing::FirmwareUntested { version } => format!("firmware {version} is not tested; update the firmware to use the mixer"),
    }
}

pub(super) fn device_status(
    s: &Session,
    graph: Option<&pipewire::Graph>,
    pipewire: bool,
    firmware_update: ipc::FirmwareStatus,
) -> DeviceStatus {
    let preset_changed = s.preset.as_ref().is_some_and(|x| x.differs(&s.profile, &s.file.desk));
    DeviceStatus {
        model: s.profile.model().into(),
        name: s.profile.file.device.name.clone(),
        firmware: profile::firmware_from_bcd(s.info.bcd),
        state: if s.state == CardState::Ok && s.start.waits_long() {
            CardState::ReadOnly { reason: "waiting for the kernel's sound card".into() }
        } else {
            s.state.clone()
        },
        desk: s.file.desk.clone(),
        first_run_done: s.file.first_run_done,
        preset: s.file.preset.clone(),
        preset_changed,
        undo: s.history.can_undo().map(str::to_string),
        redo: s.history.can_redo().map(str::to_string),
        changed_outside: s.changed_outside.clone(),
        unverified_skipped: s.sync.unapplied.len(),
        clock: clock_status(&s.profile, &s.clock, s.file.desk.clock),
        talkback_dropped: s.talkback_dropped.clone(),
        broken_state: s.broken_state.clone(),
        pipewire: pipewire.then(|| pipewire_status(s, graph)),
        serial: s.info.serial.clone().filter(|x| !x.is_empty()),
        standing: s.standing.clone(),
        firmware_update,
    }
}

pub(super) fn pipewire_status(s: &Session, graph: Option<&pipewire::Graph>) -> ipc::PipeWireStatus {
    let nodes = pipewire::nodes::nodes(&s.profile, &s.file.desk)
        .into_iter()
        .map(|n| {
            let seen = graph.and_then(|g| g.nodes.get(&n.name));
            ipc::PipeWireNode {
                running: seen.map(|x| x.description.clone()),
                apps: seen.map(|x| x.apps.clone()).unwrap_or_default(),
                key: n.key().to_string(),
                name: n.name,
                wanted: n.description,
            }
        })
        .collect();
    ipc::PipeWireStatus { profile: graph.and_then(|g| g.profile.clone()), config_current: s.names_written, nodes }
}
