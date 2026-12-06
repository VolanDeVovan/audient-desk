//! Firmware checks and updates in the hub (spec §6.5). The update runs on
//! its own thread; while it runs, the hub leaves the card alone.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Hub, Msg};
use crate::firmware::dfu::{DfuError, Stage, Updater};
use crate::firmware::index::{self, Release, parse_version};
use crate::firmware::{container, dfu};
use crate::ipc::{DaemonError, FirmwareJob, FirmwareOffer, FirmwareStatus, FirmwareTask, Reply};
use crate::profile::{self, Profile};
use crate::transport::usb::CardInfo;

/// The index is read when a card connects, once a day, and on request.
const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
/// A card that comes and goes does not fetch the index every time.
const ON_CONNECT: Duration = Duration::from_secs(10 * 60);

/// The index location: `AUDIENT_DESK_FIRMWARE_INDEX` (a URL or a file) or
/// the vendor's.
pub fn index_source() -> Option<String> {
    Some(std::env::var("AUDIENT_DESK_FIRMWARE_INDEX").unwrap_or_else(|_| index::URL.into()))
}

#[derive(Default)]
pub(super) struct State {
    pub(super) job: Option<Job>,
    /// The card that stopped answering during an update: its model and the
    /// bus addresses it had (none known: any card of the model). Nothing is sent to it until it leaves them (a
    /// replug gives a new address, however fast); closing the result does
    /// not clear it, nor does a new job.
    pub(super) hung: Option<((u16, u16), Vec<String>)>,
    /// The updater thread, joined before the daemon exits.
    pub(super) thread: Option<std::thread::JoinHandle<()>>,
    /// Cards seen in DFU mode at the last scan.
    pub(super) in_update_mode: Vec<CardInfo>,
    indexes: BTreeMap<String, Index>,
}

#[derive(Default)]
struct Index {
    releases: Vec<Release>,
    fetched: Option<Instant>,
    fetching: bool,
    error: Option<String>,
    /// Clients waiting for a check: (client, request id).
    waiting: Vec<(u64, u64)>,
}

pub(super) struct Job {
    vendor: u16,
    product: u16,
    pub(super) status: FirmwareJob,
    /// The image is still being fetched, for this card as the client named
    /// it: until it is in, the card stays with the mixer.
    fetching: Option<Option<String>>,
}

pub enum Progress {
    Stage(Stage),
    Done { outcome: Result<String, String>, hung: bool },
}

impl State {
    /// The update owns this card: it runs, or it left the card hung.
    pub(super) fn owns(&self, info: &CardInfo) -> bool {
        let usb = (info.vendor, info.product);
        self.is_hung(info) || self.job.as_ref().is_some_and(|j| j.status.running && j.fetching.is_none() && (j.vendor, j.product) == usb)
    }

    pub(super) fn running(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.status.running)
    }

    pub(super) fn is_hung(&self, info: &CardInfo) -> bool {
        self.hung.as_ref().is_some_and(|(usb, at)| *usb == (info.vendor, info.product) && (at.is_empty() || at.contains(&info.instance())))
    }

    /// A hung card that left its address is cured; returns whether that
    /// changed.
    pub(super) fn forget_replugged(&mut self, found: &[CardInfo]) -> bool {
        if self.hung.is_some() && !found.iter().any(|i| self.is_hung(i)) {
            self.hung = None;
            return true;
        }
        false
    }
}

/// The card an update is for.
struct Target {
    profile: Arc<Profile>,
    info: CardInfo,
    inst: Option<String>,
}

fn percent(s: &Stage) -> Option<usize> {
    match s {
        Stage::Writing { done, total } | Stage::Checking { done, total } => Some(done * 100 / (*total).max(1)),
        _ => None,
    }
}

impl Hub {
    pub(super) fn fetch_index(&mut self, p: &Profile, forced: bool) {
        let (Some(source), Some(slug)) = (self.cfg.firmware_index.clone(), p.file.device.update_slug.clone()) else { return };
        // `check_firmware = false` in settings.toml leaves only the button.
        if !forced && !self.cfg.store.load_settings().value.unwrap_or_default().check_firmware {
            return;
        }
        let ix = self.fw.indexes.entry(slug.clone()).or_default();
        if ix.fetching || (!forced && ix.fetched.is_some_and(|t| t.elapsed() < ON_CONNECT)) {
            return;
        }
        ix.fetching = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = index::fetch(&source).and_then(|json| index::releases(&json, &slug));
            let _ = tx.send(Msg::Index(slug, r));
        });
    }

    pub(super) fn fetch_daily(&mut self) {
        if !self.cfg.store.load_settings().value.unwrap_or_default().check_firmware {
            return;
        }
        let due: Vec<Arc<Profile>> = self
            .sessions
            .values()
            .filter(|s| {
                let slug = s.profile.file.device.update_slug.as_ref();
                slug.and_then(|k| self.fw.indexes.get(k)).is_some_and(|ix| ix.fetched.is_some_and(|t| t.elapsed() >= DAILY))
            })
            .map(|s| s.profile.clone())
            .collect();
        for p in due {
            self.fetch_index(&p, true);
        }
    }

    pub(super) fn index_in(&mut self, slug: String, r: Result<Vec<Release>, String>) {
        let ix = self.fw.indexes.entry(slug.clone()).or_default();
        ix.fetching = false;
        ix.fetched = Some(Instant::now());
        match r {
            Ok(releases) => {
                ix.releases = releases;
                ix.error = None;
            }
            Err(e) => {
                tracing::warn!("{e}");
                ix.error = Some(e);
            }
        }
        let waiting = std::mem::take(&mut ix.waiting);
        let target = self
            .sessions
            .values()
            .map(|s| (s.profile.clone(), s.info.bcd))
            .chain(self.fw.in_update_mode.iter().filter_map(|i| profile::for_usb(i.vendor, i.product).map(|p| (Arc::new(p), i.bcd))))
            .find(|(p, _)| p.file.device.update_slug.as_deref() == Some(slug.as_str()));
        let status = target.map(|(p, bcd)| self.firmware_status(&p, bcd)).unwrap_or_default();
        for (client, id) in waiting {
            self.reply(client, id, Ok(Reply::Firmware(status.clone())));
        }
        self.broadcast();
    }

    /// Start a check whose reply waits for the index.
    pub(super) fn firmware_check(&mut self, device: &Option<String>, client: u64, id: u64) -> Result<(), DaemonError> {
        let t = self.firmware_target(device)?;
        let slug =
            t.profile.file.device.update_slug.clone().ok_or_else(|| DaemonError::Other("no firmware index for this model".into()))?;
        if self.cfg.firmware_index.is_none() {
            return Err(DaemonError::Other("firmware checks are off".into()));
        }
        self.fw.indexes.entry(slug).or_default().waiting.push((client, id));
        self.fetch_index(&t.profile, true);
        Ok(())
    }

    /// What the index offers a card running `bcd`.
    pub(super) fn firmware_status(&self, p: &Profile, bcd: u16) -> FirmwareStatus {
        let Some(ix) = p.file.device.update_slug.as_ref().and_then(|k| self.fw.indexes.get(k)) else { return FirmwareStatus::default() };
        let running = parse_version(&profile::firmware_from_bcd(bcd));
        let offer = |r: &Release| FirmwareOffer { version: r.version.clone(), changelog: r.changelog.clone() };
        // Releases come newest first.
        let mut newer = ix.releases.iter().filter(|r| parse_version(&r.version) > running);
        let update = newer.clone().find(|r| p.tested_firmware(&r.version));
        let untested = newer
            .find(|r| !p.tested_firmware(&r.version))
            .filter(|u| update.is_none_or(|t| parse_version(&u.version) > parse_version(&t.version)));
        FirmwareStatus {
            update: update.map(offer),
            untested: untested.map(offer),
            checked: ix.fetched.is_some() && ix.error.is_none(),
            error: ix.error.clone(),
        }
    }

    fn firmware_target(&self, device: &Option<String>) -> Result<Target, DaemonError> {
        let session = |inst: String| {
            let s = &self.sessions[&inst];
            Target { profile: s.profile.clone(), info: s.info.clone(), inst: Some(inst) }
        };
        let dfu = |i: &CardInfo| {
            profile::for_usb(i.vendor, i.product).map(|p| Target { profile: Arc::new(p), info: i.clone(), inst: Some(i.instance()) })
        };
        match (self.pick(device), device) {
            (Ok(inst), _) => Ok(session(inst)),
            (Err(_), Some(d)) => self
                .fw
                .in_update_mode
                .iter()
                .find(|i| &i.instance() == d)
                .and_then(dfu)
                .ok_or_else(|| DaemonError::UnknownDevice(d.clone())),
            (Err(DaemonError::NoDevice), None) => match self.fw.in_update_mode.as_slice() {
                [one] => dfu(one).ok_or(DaemonError::NoDevice),
                [] => Err(DaemonError::NoDevice),
                _ => Err(DaemonError::Ambiguous),
            },
            (Err(e), None) => Err(e),
        }
    }

    pub(super) fn firmware_update(
        &mut self,
        device: &Option<String>,
        version: Option<String>,
        file: Option<String>,
        untested: bool,
    ) -> Result<Reply, DaemonError> {
        if self.fw.job.as_ref().is_some_and(|j| j.status.running) {
            return Err(DaemonError::FirmwareBusy);
        }
        let t = self.firmware_target(device)?;
        let p = t.profile.clone();
        let usb = (p.file.device.usb.vendor, p.file.device.usb.product);
        let path = file.clone();
        let source =
            match file {
                // A file is read and checked now, so a wrong one is refused
                // before the card is touched.
                Some(path) => {
                    let bytes = index::read_file(&path).map_err(DaemonError::Other)?;
                    let fw = container::parse(&bytes).map_err(|e| DaemonError::Other(format!("{path}: {e}")))?;
                    fw.check_device(usb.0, usb.1).map_err(|e| DaemonError::Other(e.to_string()))?;
                    Source::File(fw)
                }
                None => {
                    let slug =
                        p.file.device.update_slug.as_ref().ok_or_else(|| DaemonError::Other("no firmware index for this model".into()))?;
                    let ix =
                        self.fw.indexes.get(slug).filter(|ix| ix.fetched.is_some()).ok_or_else(|| {
                            DaemonError::Other("the firmware index has not been read yet: check for updates first".into())
                        })?;
                    let release = match &version {
                        Some(v) => {
                            let want = parse_version(v).ok_or_else(|| DaemonError::Other(format!("{v} is not a version")))?;
                            ix.releases.iter().find(|r| parse_version(&r.version) == Some(want))
                        }
                        None => ix.releases.iter().find(|r| p.tested_firmware(&r.version)),
                    };
                    let release = release.cloned().ok_or_else(|| {
                        DaemonError::Other(format!("firmware {} is not in the index", version.as_deref().unwrap_or("tested")))
                    })?;
                    let running = profile::firmware_from_bcd(t.info.bcd);
                    if version.is_none() && release.version == running && !dfu::is_dfu_mode(&t.info) {
                        return Err(DaemonError::Nothing(format!("update: firmware {running} is already running")));
                    }
                    Source::Index(release)
                }
            };
        let want = match &source {
            Source::File(fw) => fw.version.clone(),
            Source::Index(r) => Some(r.version.clone()),
        };
        if !untested && !want.as_ref().is_some_and(|v| p.tested_firmware(v)) {
            return Err(DaemonError::UntestedFirmware(want.unwrap_or_else(|| "of unknown version".into())));
        }
        self.firmware_start(device, FirmwareTask::Update { version: want }, Some(source), path)
    }

    pub(super) fn firmware_start(
        &mut self,
        device: &Option<String>,
        task: FirmwareTask,
        source: Option<Source>,
        file: Option<String>,
    ) -> Result<Reply, DaemonError> {
        if self.fw.job.as_ref().is_some_and(|j| j.status.running) {
            return Err(DaemonError::FirmwareBusy);
        }
        let t = self.firmware_ready(device, &task)?;
        let p = t.profile.clone();
        let usb = (p.file.device.usb.vendor, p.file.device.usb.product);
        let status = FirmwareJob { name: p.file.device.name.clone(), task, stage: None, running: true, outcome: None, hung: false, file };
        tracing::info!("firmware: {:?} on {}", status.task, status.name);
        let started = match source {
            // The file is fetched and checked before the card is taken from
            // the mixer: a download that fails costs the user nothing.
            Some(Source::Index(release)) => {
                let status = FirmwareJob { stage: Some(Stage::Downloading), ..status };
                self.fw.job = Some(Job { vendor: usb.0, product: usb.1, status, fetching: Some(device.clone()) });
                let tx = self.tx.clone();
                std::thread::Builder::new()
                    .name("audient-download".into())
                    .spawn(move || {
                        let _ = tx.send(Msg::Image(fetch_image(&release, usb)));
                    })
                    .map(|_| ())
                    .map_err(|e| DaemonError::Other(e.to_string()))
            }
            source => {
                self.fw.job = Some(Job { vendor: usb.0, product: usb.1, status, fetching: None });
                let payload = match source {
                    Some(Source::File(fw)) => Some(fw.payload),
                    _ => None,
                };
                self.firmware_run(t, payload)
            }
        };
        if let Err(e) = started {
            self.fw.job = None;
            return Err(e);
        }
        self.broadcast();
        Ok(Reply::Done)
    }

    /// The image of a job that waited for its download is in, or is not.
    pub(super) fn firmware_image(&mut self, image: Result<container::Firmware, String>) {
        let Some(job) = &mut self.fw.job else { return };
        let Some(device) = job.fetching.take() else { return };
        let task = job.status.task.clone();
        // The card may have gone, hung or got company meanwhile.
        let started = match image {
            Ok(fw) => self.firmware_ready(&device, &task).and_then(|t| self.firmware_run(t, Some(fw.payload))).map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        match started {
            Ok(()) => self.broadcast(),
            Err(e) => self.firmware_progress(Progress::Done { outcome: Err(e), hung: false }),
        }
    }

    /// The card a job may start on now.
    fn firmware_ready(&mut self, device: &Option<String>, task: &FirmwareTask) -> Result<Target, DaemonError> {
        let t = self.firmware_target(device)?;
        let usb = (t.profile.file.device.usb.vendor, t.profile.file.device.usb.product);
        let stopped = DaemonError::Other("the interface stopped responding: replug its USB cable".into());
        if self.fw.is_hung(&t.info) {
            return Err(stopped);
        }
        // After a timeout nothing more is sent to the card, an update
        // included (AGENTS.md); a marker outlives the daemon that wrote it.
        let halted =
            t.inst.as_deref().and_then(|i| self.sessions.get(i)).is_some_and(|s| matches!(s.state, crate::ipc::CardState::Halted { .. }));
        if halted || (self.bus.real() && crate::runtime::halt_marker(&t.info.instance()).exists()) {
            return Err(stopped);
        }
        // The updater finds the card by model, also across its restarts
        // into and out of update mode: with two on the bus it could take
        // the other one.
        // A failed listing proves nothing about a second card: refuse.
        let listed = self.bus.scan().ok_or_else(|| DaemonError::Other("the USB devices could not be listed".into()))?;
        let same = listed.iter().filter(|i| (i.vendor, i.product) == usb).count();
        if same > 1 {
            return Err(DaemonError::Other(format!("{} interfaces of this model are connected: unplug the others for the update", same)));
        }
        if matches!(task, FirmwareTask::Restart) && !dfu::is_dfu_mode(&t.info) {
            return Err(DaemonError::Nothing("restart: the interface is not in update mode".into()));
        }
        Ok(t)
    }

    /// Take the card from the mixer and hand it to the updater's thread.
    fn firmware_run(&mut self, t: Target, payload: Option<Vec<u8>>) -> Result<(), DaemonError> {
        let Some(job) = &self.fw.job else { return Err(DaemonError::Other("no firmware job".into())) };
        let (usb, task) = ((job.vendor, job.product), job.status.task.clone());
        // Our worker lets go of the card before the updater takes it.
        let worker = t.inst.as_deref().and_then(|i| self.close(i));
        let mut port = self.bus.firmware_port();
        let marker = self.bus.real().then(|| crate::runtime::halt_marker(&t.info.instance()));
        let tx = self.tx.clone();
        let thread = std::thread::Builder::new().name("audient-firmware".into()).spawn(move || {
            if let Some(w) = worker {
                let _ = w.join();
            }
            let send = |m| {
                let _ = tx.send(Msg::Firmware(m));
            };
            // A mixer request in flight at the check above may have timed
            // out since: then nothing goes to the card.
            if marker.is_some_and(|m| m.exists()) {
                send(Progress::Done { outcome: Err("the interface stopped responding: replug its USB cable".into()), hung: true });
                return;
            }
            let mut progress = |s: Stage| send(Progress::Stage(s));
            let r = run(&mut *port, usb, &task, payload, &mut progress);
            let hung = matches!(r, Err(Failure::Dfu(DfuError::Hung)));
            let outcome = r.map(profile::firmware_from_bcd).map_err(|e| e.to_string());
            send(Progress::Done { outcome, hung });
        });
        self.fw.thread = Some(thread.map_err(|e| DaemonError::Other(e.to_string()))?);
        Ok(())
    }

    /// Leave a mark of the hang that a daemon started later honours.
    fn mark_hung(&mut self, usb: (u16, u16)) {
        let cards: Vec<CardInfo> = self.bus.scan().unwrap_or_default().into_iter().filter(|i| (i.vendor, i.product) == usb).collect();
        self.fw.hung = Some((usb, cards.iter().map(|i| i.instance()).collect()));
        if !self.bus.real() {
            return;
        }
        for info in &cards {
            let path = crate::runtime::halt_marker(&info.instance());
            let _ = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, "firmware update"));
        }
    }

    /// The update's end while the daemon stops: the hang is recorded, and
    /// the card is not opened again, which would start a write the exit
    /// cuts short.
    pub(super) fn firmware_finished_at_exit(&mut self, p: Progress) {
        if let Progress::Done { hung: true, .. } = p
            && let Some(job) = &self.fw.job
        {
            let usb = (job.vendor, job.product);
            self.mark_hung(usb);
        }
    }

    pub(super) fn firmware_progress(&mut self, p: Progress) {
        let Some(job) = &mut self.fw.job else { return };
        match p {
            Progress::Stage(s) => {
                // One broadcast per percent, not per block.
                let same = job
                    .status
                    .stage
                    .as_ref()
                    .is_some_and(|old| std::mem::discriminant(old) == std::mem::discriminant(&s) && percent(old) == percent(&s));
                job.status.stage = Some(s);
                if same {
                    return;
                }
            }
            Progress::Done { outcome, hung } => {
                match &outcome {
                    Ok(v) => tracing::info!("firmware: done, running {v}"),
                    Err(e) => tracing::error!("firmware: {e}"),
                }
                job.status.running = false;
                job.status.outcome = Some(outcome);
                job.status.hung = hung;
                if hung {
                    let usb = (job.vendor, job.product);
                    self.mark_hung(usb);
                }
                self.scan();
            }
        }
        self.broadcast();
    }
}

pub(super) enum Source {
    File(container::Firmware),
    Index(Release),
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0}")]
    Dfu(DfuError),
    #[error("{0}")]
    Other(String),
}

impl From<DfuError> for Failure {
    fn from(e: DfuError) -> Self {
        Failure::Dfu(e)
    }
}

/// A release's file from the index, checked as far as it can be without
/// the card: the checksum, the device it is for and its version.
fn fetch_image(r: &Release, usb: (u16, u16)) -> Result<container::Firmware, String> {
    let bytes = index::download(r)?;
    let fw = container::parse(&bytes).map_err(|e| format!("firmware {}: {e}", r.version))?;
    fw.check_device(usb.0, usb.1).map_err(|e| e.to_string())?;
    // The tested-version gate was passed on the index's label: the file
    // must be that version.
    if let Some(v) = &fw.version
        && *v != r.version
    {
        return Err(format!("the index lists firmware {} but the file is {v}", r.version));
    }
    Ok(fw)
}

/// The update itself, on its own thread. Returns the bcdDevice after it.
fn run(
    port: &mut dyn dfu::Port,
    usb: (u16, u16),
    task: &FirmwareTask,
    payload: Option<Vec<u8>>,
    progress: &mut dyn FnMut(Stage),
) -> Result<u16, Failure> {
    let mut u = Updater { port, vendor: usb.0, product: usb.1, progress, poll: Duration::from_millis(200) };
    let bcd = match (task, payload) {
        (FirmwareTask::Update { .. }, Some(p)) => u.install(&p)?,
        (FirmwareTask::Revert, _) => u.revert()?,
        (FirmwareTask::Restart, _) => u.restart()?,
        (FirmwareTask::Update { .. }, None) => return Err(Failure::Other("no image".into())),
    };
    if let FirmwareTask::Update { version: Some(v) } = task
        && profile::firmware_from_bcd(bcd) != *v
    {
        return Err(Failure::Other(format!("the interface runs {} after the update, not {v}", profile::firmware_from_bcd(bcd))));
    }
    Ok(bcd)
}
