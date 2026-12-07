//! The window in a given state, without a driver: what `examples/shot.rs`
//! renders and what the tests build.

use super::link::Incoming;
use super::message::{Confirm, DriverMsg, Menu, Message, Page};
use super::state::{App, Wizard};
use crate::desk::OutSource;
use crate::ipc::{FirmwareJob, FirmwareTask, Meters, PresetInfo, Problem, Stage, Standing, Status};

/// A state of the window worth a look: the mockup's pages, the error
/// states one by one, and the sheets and menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    Mixer,
    Matrix,
    Inputs,
    Device,
    /// Device, where the caller shows a rename PipeWire has not taken.
    Names,
    /// The preset menu under the Mute speakers question.
    Menus,
    /// An output's sides menu under the knob question.
    Source,
    Talk,
    Changed,
    NotFound,
    Access,
    Bid,
    Vm,
    Stopped,
    Mismatch,
    Update,
    Older,
    Firmware,
    Log,
    FirstRun(u8),
}

impl Scene {
    pub const ALL: [Scene; 23] = [
        Scene::Mixer,
        Scene::Matrix,
        Scene::Inputs,
        Scene::Device,
        Scene::Names,
        Scene::Menus,
        Scene::Source,
        Scene::Talk,
        Scene::Changed,
        Scene::NotFound,
        Scene::Access,
        Scene::Bid,
        Scene::Vm,
        Scene::Stopped,
        Scene::Mismatch,
        Scene::Update,
        Scene::Older,
        Scene::Firmware,
        Scene::Log,
        Scene::FirstRun(1),
        Scene::FirstRun(2),
        Scene::FirstRun(3),
        Scene::FirstRun(4),
    ];

    pub fn name(self) -> &'static str {
        match self {
            Scene::Mixer => "mixer",
            Scene::Matrix => "matrix",
            Scene::Inputs => "inputs",
            Scene::Device => "device",
            Scene::Names => "names",
            Scene::Menus => "menus",
            Scene::Source => "source",
            Scene::Talk => "talk",
            Scene::Changed => "changed",
            Scene::NotFound => "notfound",
            Scene::Access => "access",
            Scene::Bid => "bid",
            Scene::Vm => "vm",
            Scene::Stopped => "stopped",
            Scene::Mismatch => "mismatch",
            Scene::Update => "update",
            Scene::Older => "older",
            Scene::Firmware => "firmware",
            Scene::Log => "log",
            Scene::FirstRun(1) => "firstrun1",
            Scene::FirstRun(2) => "firstrun2",
            Scene::FirstRun(3) => "firstrun3",
            Scene::FirstRun(_) => "firstrun4",
        }
    }

    pub fn named(name: &str) -> Option<Scene> {
        Scene::ALL.into_iter().find(|s| s.name() == name)
    }

    /// The window's height for the scene: the first run is a small window.
    pub fn height(self) -> f32 {
        if matches!(self, Scene::FirstRun(_)) { 540.0 } else { 760.0 }
    }

    /// What the driver would report in the scene, given a card in use.
    fn status(self, mut status: Status) -> Status {
        let name = status.device.as_ref().map(|d| d.name.clone()).unwrap_or_default();
        if let Some(d) = status.device.as_mut() {
            match self {
                Scene::Changed => d.changed_outside = Some("Mix A master, by alsamixer".into()),
                Scene::Mismatch => {
                    d.standing = Standing::ProfileMismatch { problems: vec![format!("{name} reports 12 outputs; its profile expects 6")] }
                }
                Scene::Update => d.standing = Standing::FirmwareUntested { version: "1.0.9".into() },
                Scene::FirstRun(_) => d.first_run_done = false,
                _ => {}
            }
        }
        if self == Scene::Firmware {
            status.firmware = Some(FirmwareJob {
                name,
                task: FirmwareTask::Update { version: Some("1.1.2".into()) },
                stage: Some(Stage::Writing { done: 30000, total: 80640 }),
                running: true,
                outcome: None,
                hung: false,
                file: None,
            });
        }
        status
    }

    /// Why no card is in use, in the error scenes.
    fn problem(self) -> Option<Problem> {
        match self {
            Scene::NotFound => Some(Problem::NotFound),
            Scene::Access => Some(Problem::NoAccess),
            Scene::Bid => Some(Problem::UsedBy { process: "bid".into(), pid: 4812 }),
            Scene::Vm => Some(Problem::InVirtualMachine),
            Scene::Stopped => Some(Problem::Stopped),
            _ => None,
        }
    }
}

impl App {
    /// The window in `scene`, `width` wide, over a driver's `status` of a
    /// card in use. It talks to no driver.
    pub fn preview(scene: Scene, status: Status, meters: Option<Meters>, presets: Vec<PresetInfo>, width: f32) -> App {
        let status = scene.status(status);
        let mut app = App::detached();
        app.feed(Incoming::Status(status.clone()));
        if let Some(m) = meters {
            app.feed(Incoming::Meters(m));
        }
        app.width = width;
        app.editing = 1;
        app.presets = presets;
        // The error states: the card is gone, its last state under the sheet.
        if let Some(pr) = scene.problem() {
            app.feed(Incoming::Status(Status { device: None, problems: vec![pr], ..status }));
        }
        app.show(scene);
        app
    }

    fn feed(&mut self, i: Incoming) {
        let _ = self.update(Message::Daemon(i));
    }

    fn show(&mut self, scene: Scene) {
        self.matrix = scene == Scene::Matrix;
        self.page = match scene {
            Scene::Inputs => Page::Inputs,
            Scene::Device | Scene::Names => Page::Device,
            _ => Page::Mixer,
        };
        match scene {
            Scene::Menus => {
                self.menu = Some(Menu::Preset);
                self.confirm = Some(Confirm::Unmute { name: "Streaming".into() });
            }
            Scene::Source => {
                self.menu = Some(Menu::Output { key: "speakers".into(), sides: true });
                let lowered = self.device().map(|d| d.desk.monitor.level);
                self.confirm = Some(Confirm::Knob { output: "speakers".into(), source: OutSource::Mix("a".into()), lowered });
            }
            Scene::Talk => self.menu = Some(Menu::Talk),
            Scene::Older => self.feed(Incoming::Older("0.1.0".into())),
            Scene::Log => {
                let lines = [
                    "12-06 16:55:50  Started audient-desk driver for Audient iD interfaces.",
                    "12-06 16:56:12  ERROR firmware: usb: short DFU answer: 56 of 64 bytes",
                    "12-06 16:57:01  ERROR nusb::error: interface is busy (errno 16)",
                    "12-06 17:03:24  audient-desk.service: Consumed 4.804s CPU time over 7min 32.517s wall clock time, 11.7M memory peak.",
                    "12-06 17:03:24  Stopped audient-desk driver for Audient iD interfaces.",
                ];
                let _ = self.update(Message::Driver(DriverMsg::Log(lines.join("\n"))));
            }
            Scene::FirstRun(step) => {
                let mut w = self.wizard.take().or_else(|| self.profile.as_deref().map(Wizard::new));
                if let Some(w) = &mut w {
                    w.step = step;
                    w.mics[0].connected = true;
                    w.mics[0].name = "MV7".into();
                }
                self.wizard = w;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::state::tests::device;
    use crate::ui::theme;

    #[test]
    fn every_scene_has_its_own_name() {
        for s in Scene::ALL {
            assert_eq!(Scene::named(s.name()), Some(s));
        }
    }

    #[test]
    fn every_scene_is_laid_out_wide_and_narrow() {
        let p = crate::profile::by_model("id14mk2").unwrap();
        let status = Status { device: Some(Box::new(device(&p))), ..Default::default() };
        for scene in Scene::ALL {
            for width in [1200.0, 900.0] {
                let app = App::preview(scene, status.clone(), None, vec![], width);
                assert_eq!(app.first_run_shown(), matches!(scene, Scene::FirstRun(_)), "{scene:?}");
                let _ = iced_test::simulator::Simulator::with_size(theme::settings(), (width, scene.height()), app.view());
            }
        }
    }
}
