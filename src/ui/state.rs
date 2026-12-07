//! What the window holds: the driver's status and what the user has open,
//! typed and dragged on top of it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::{Task, keyboard};

use super::controls::Bar;
use super::link::Link;
use super::message::{Confirm, Drag, Field, FwAction, Menu, Message, Page};
use super::model::{self, GroupKind};
use super::window_file;
use crate::desk::firstrun::{self, Connected, HearSelf};
use crate::desk::ops::Op;
use crate::desk::{Desk, OFF_DB};
use crate::ipc::{CardState, DeviceStatus, Meters, PresetInfo, Status};
use crate::profile::{InputKind, Profile};
use crate::systemd;

pub(super) const HOLD: Duration = Duration::from_secs(2);

/// How fast a meter falls once the signal drops, in dB per second. The
/// card is read at 20 Hz; the window draws every frame between reads, so
/// a level rises at once and falls smoothly instead of in 50 ms steps.
pub(super) const FALL_DB_S: f32 = 24.0;

/// Below this width the window takes its 900 px layout (spec §8.6).
const NARROW: f32 = 1080.0;

/// The width the column is drawn for; it is never narrower.
pub(super) const MIN_WIDTH: f32 = 300.0;

const MAX_WIDTH: f32 = 560.0;

/// What the pages keep beside a dragged-out column.
const PAGE_ROOM: f32 = 600.0;

pub struct App {
    pub(super) status: Option<Status>,
    /// The daemon's last status as it came, without the local changes: a
    /// refused change is undone on screen by showing it again.
    pub(super) truth: Option<Status>,
    pub(super) profile: Option<Arc<Profile>>,
    pub(super) lost: Option<String>,
    pub(super) older: Option<String>,
    pub(super) editing: usize,
    pub(super) page: Page,
    pub(super) matrix: bool,
    pub(super) width: f32,
    /// The right column's width as dragged; kept in `window.toml`.
    pub(super) side: f32,
    pub(super) folded_digital: bool,
    pub(super) folded_computer: bool,
    pub(super) menu: Option<Menu>,
    pub(super) typing: Option<(Field, String)>,
    pub(super) presets: Vec<PresetInfo>,
    pub(super) preset_pick: Option<String>,
    pub(super) save_as: Option<String>,
    pub(super) confirm: Option<Confirm>,
    pub(super) fw_confirm: Option<FwAction>,
    pub(super) fw_checking: bool,
    pub(super) wizard: Option<Wizard>,
    pub(super) meters_only: bool,
    /// The last card shown, drawn under the sheet once it is gone.
    pub(super) ghost: Option<DeviceStatus>,
    pub(super) unit: Option<systemd::Unit>,
    pub(super) log: Option<iced::widget::text_editor::Content>,
    pub(super) error: Option<(String, Instant)>,
    pub(super) panel: Option<(String, Instant)>,
    pub(super) meters: Option<Meters>,
    /// What the meters show: the card's levels with their fall and hold.
    pub(super) shown_in: Vec<Shown>,
    pub(super) shown_bus: Vec<Shown>,
    pub(super) last_frame: Option<Instant>,
    pub(super) mods: keyboard::Modifiers,
    pub(super) link: Link,
    /// A drag's change on its way to the daemon, by kind: one at a time
    /// goes, the newest waits in `queued`, the ones between are dropped.
    pub(super) in_flight: HashMap<Drag, Op>,
    pub(super) queued: HashMap<Drag, Op>,
    /// Which changes the card may get, for the desk they were asked of.
    pub(super) offered: std::cell::RefCell<Offered>,
}

/// The answers `App::offers` gave for one desk: a frame asks each many times.
#[derive(Debug, Default)]
pub(super) struct Offered {
    desk: Option<Desk>,
    ops: Vec<(Op, bool)>,
}

/// An analogue input in the first run: is a microphone on it, and its name.
#[derive(Debug, Clone)]
pub struct WizardMic {
    pub key: String,
    pub connected: bool,
    pub name: String,
}

/// The first-run answers while the user gives them.
#[derive(Debug, Clone)]
pub struct Wizard {
    pub step: u8,
    pub speakers: bool,
    pub second_speakers: bool,
    pub headphones: bool,
    /// The analogue inputs.
    pub mics: Vec<WizardMic>,
    /// `None` until the user picks; the suggestion stands in.
    pub hear: Option<HearSelf>,
}

impl Wizard {
    pub fn new(p: &Profile) -> Wizard {
        let mics = p
            .file
            .inputs
            .iter()
            .filter(|i| i.kind == InputKind::Analogue)
            .map(|i| WizardMic { key: i.key.clone(), connected: false, name: i.label.clone() })
            .collect();
        Wizard { step: 1, speakers: true, second_speakers: false, headphones: true, mics, hear: None }
    }

    pub fn connected(&self) -> Connected {
        Connected {
            speakers: self.speakers,
            second_speakers: self.second_speakers,
            headphones: self.headphones,
            mics: self.mics.iter().filter(|m| m.connected).map(|m| (m.key.clone(), m.name.trim().to_string())).collect(),
        }
    }

    pub fn hear(&self) -> HearSelf {
        self.hear.unwrap_or_else(|| firstrun::suggest(&self.connected()))
    }
}

impl App {
    pub(super) fn new() -> (App, Task<Message>) {
        (App::with_link(Link::driver()), Task::none())
    }

    /// A window that talks to no daemon: its requests go nowhere. Tests and
    /// screenshots must never reach a running driver, hence a card.
    pub(super) fn detached() -> App {
        App::with_link(Link::null())
    }

    pub(super) fn with_link(link: Link) -> App {
        App {
            status: None,
            truth: None,
            profile: None,
            lost: None,
            older: None,
            editing: 0,
            page: Page::Mixer,
            matrix: false,
            width: 1200.0,
            side: window_file::load_width(),
            folded_digital: true,
            folded_computer: false,
            menu: None,
            typing: None,
            presets: Vec::new(),
            preset_pick: None,
            save_as: None,
            confirm: None,
            fw_confirm: None,
            fw_checking: false,
            wizard: None,
            meters_only: false,
            ghost: None,
            unit: None,
            log: None,
            error: None,
            panel: None,
            meters: None,
            shown_in: vec![],
            shown_bus: vec![],
            last_frame: None,
            mods: keyboard::Modifiers::empty(),
            link,
            in_flight: HashMap::new(),
            queued: HashMap::new(),
            offered: Default::default(),
        }
    }

    /// The pages are laid out narrow when the room left of the right
    /// column is what a 1080 px window leaves beside a column at its least.
    pub(super) fn narrow(&self) -> bool {
        self.width - self.side_width() < NARROW - MIN_WIDTH
    }

    /// The dragged width within what the window has room for now.
    pub(super) fn side_width(&self) -> f32 {
        let max = MAX_WIDTH.min(self.width - PAGE_ROOM).max(MIN_WIDTH);
        self.side.clamp(MIN_WIDTH, max)
    }

    pub(super) fn device(&self) -> Option<&DeviceStatus> {
        self.status.as_ref()?.device.as_deref()
    }

    pub(super) fn device_mut(&mut self) -> Option<&mut DeviceStatus> {
        self.status.as_mut()?.device.as_deref_mut()
    }

    pub(super) fn mix_key(&self, k: usize) -> String {
        self.device().and_then(|d| d.desk.mixes.get(k)).map(|m| m.key.clone()).unwrap_or_default()
    }

    /// Is a group folded into a narrow column? At 900 px the two foldable
    /// groups work as an accordion: one of them is open.
    pub(super) fn folded(&self, g: GroupKind) -> bool {
        match g {
            GroupKind::Mics => false,
            GroupKind::Digital => self.folded_digital || (self.narrow() && !self.folded_computer),
            GroupKind::Computer => self.folded_computer,
        }
    }

    /// One meter channel of an input row or a bus column.
    pub(super) fn bar(&self, bus: bool, k: usize) -> Bar {
        let Some(m) = &self.meters else { return Bar::SILENT };
        let (shown, clips) = if bus { (&self.shown_bus, &m.bus_clip) } else { (&self.shown_in, &m.in_clip) };
        let s = shown.get(k);
        Bar { level: s.map_or(OFF_DB, |s| s.level), peak: s.map_or(OFF_DB, |s| s.peak), clip: clips.get(k).copied().unwrap_or(false) }
    }

    pub(super) fn bus_bars(&self, p: &Profile, k: usize) -> Vec<Bar> {
        p.file.buses.get(k).map(|b| b.columns.iter().map(|c| self.bar(true, usize::from(*c))).collect()).unwrap_or_default()
    }

    pub(super) fn tap_levels(&self, p: &Profile, taps: &[model::Tap]) -> Vec<f32> {
        taps.iter()
            .flat_map(|t| match t {
                model::Tap::Bus(k) => self.bus_bars(p, *k),
                model::Tap::Row(r) => vec![self.bar(false, *r)],
            })
            .map(|b| b.level)
            .collect()
    }

    /// Whether the window offers `op`: on the real card only changes whose
    /// writes are verified (spec §6.2, §8.6); the simulator takes all.
    pub(super) fn offers(&self, p: &Profile, desk: &Desk, op: &Op) -> bool {
        if crate::runtime::simulated() {
            return true;
        }
        let mut c = self.offered.borrow_mut();
        if c.desk.as_ref() != Some(desk) {
            *c = Offered { desk: Some(desk.clone()), ops: vec![] };
        }
        if let Some((_, yes)) = c.ops.iter().find(|(o, _)| o == op) {
            return *yes;
        }
        let yes = crate::desk::image::op_verified(p, desk, op);
        c.ops.push((op.clone(), yes));
        yes
    }

    pub(super) fn meters_move(&self) -> bool {
        let Some(m) = &self.meters else { return false };
        let moving = |shown: &[Shown], levels: &[f32]| shown.iter().zip(levels).any(|(s, &l)| s.moving(l));
        moving(&self.shown_in, &m.inputs) || moving(&self.shown_bus, &m.buses)
    }

    /// The first run takes the whole window (spec §8.8).
    pub(super) fn first_run_shown(&self) -> bool {
        self.profile.is_some()
            && self.wizard.is_some()
            && self.device().is_some_and(|d| !d.first_run_done && d.state == CardState::Ok)
            && self.status.as_ref().is_none_or(|s| s.firmware.is_none())
    }
}

/// One meter channel as drawn: the level falls at `FALL_DB_S`, the peak
/// stays for `HOLD`, then falls the same way.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shown {
    level: f32,
    peak: f32,
    /// When the peak was last raised.
    since: Instant,
}

impl Shown {
    /// Below the meter's floor nothing is drawn, so nothing moves.
    const FLOOR: f32 = -66.0;

    fn moving(&self, card: f32) -> bool {
        (self.level > card && self.level > Self::FLOOR) || (self.peak > self.level && self.peak > Self::FLOOR)
    }
}

/// A read from the card: a level rises at once.
pub(super) fn rise(shown: &mut Vec<Shown>, levels: &[f32], now: Instant) {
    shown.resize(levels.len(), Shown { level: OFF_DB, peak: OFF_DB, since: now });
    for (s, &l) in shown.iter_mut().zip(levels) {
        s.level = s.level.max(l);
        if l >= s.peak {
            s.peak = l;
            s.since = now;
        }
    }
}

/// A frame `dt` seconds after the last: levels fall toward the card's.
pub(super) fn fall(shown: &mut [Shown], levels: &[f32], now: Instant, dt: f32) {
    let step = FALL_DB_S * dt;
    for (s, &l) in shown.iter_mut().zip(levels) {
        s.level = (s.level - step).max(l);
        if s.level < Shown::FLOOR {
            s.level = l;
        }
        if now.saturating_duration_since(s.since) > HOLD {
            s.peak = (s.peak - step).max(s.level);
        }
        if s.peak < Shown::FLOOR {
            s.peak = s.level;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A connected card for tests: the iD14 MKII, written, nothing else.
    pub(crate) fn device(p: &Profile) -> DeviceStatus {
        DeviceStatus {
            model: p.model().to_string(),
            name: p.file.device.name.clone(),
            firmware: "1.1.2".into(),
            serial: None,
            standing: crate::ipc::Standing::Ok,
            state: CardState::Ok,
            desk: Desk::factory(p),
            first_run_done: true,
            preset: None,
            preset_changed: false,
            undo: None,
            redo: None,
            changed_outside: None,
            unverified_skipped: 0,
            clock: None,
            talkback_dropped: None,
            broken_state: None,
            pipewire: None,
            firmware_update: Default::default(),
        }
    }

    #[test]
    fn meters_rise_at_once_and_fall_smoothly() {
        let t0 = Instant::now();
        let mut shown = Vec::new();
        rise(&mut shown, &[-6.0], t0);
        assert_eq!((shown[0].level, shown[0].peak), (-6.0, -6.0));
        // The signal stops: the level falls by FALL_DB_S per second, not at once.
        rise(&mut shown, &[-128.0], t0);
        fall(&mut shown, &[-128.0], t0 + Duration::from_millis(100), 0.1);
        assert!((shown[0].level - (-6.0 - FALL_DB_S * 0.1)).abs() < 1e-3);
        assert!(shown[0].moving(-128.0));
        // The peak stays for HOLD, then falls toward the level.
        assert_eq!(shown[0].peak, -6.0);
        let late = t0 + HOLD + Duration::from_millis(100);
        fall(&mut shown, &[-128.0], late, 0.1);
        assert!(shown[0].peak < -6.0 && shown[0].peak >= shown[0].level);
        // Under the floor nothing is drawn, so the meter rests.
        for k in 0..100 {
            fall(&mut shown, &[-128.0], late + Duration::from_millis(100 * k), 0.1);
        }
        assert_eq!((shown[0].level, shown[0].peak), (-128.0, -128.0));
        assert!(!shown[0].moving(-128.0));
    }
}
