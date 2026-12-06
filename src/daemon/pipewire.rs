//! The PipeWire side, off the hub thread (spec §7): reads the graph every
//! few seconds for the window, and keeps the Mix recording node muted for
//! "Mics only". The node may appear after the card (WirePlumber starts
//! late at login) and comes back with a new id after a PipeWire restart,
//! so the wanted state is applied again whenever the node it was applied
//! to is gone.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use crate::neighbours;
use crate::pwnodes::{self, Graph};

const RECHECK: Duration = Duration::from_secs(5);
/// After a mute is asked for or PipeWire restarts, the node is looked for
/// this often, for this long: it may come back unmuted with a new id.
const FAST: Duration = Duration::from_millis(250);
const FAST_FOR: Duration = Duration::from_secs(10);

type Ack = Box<dyn FnOnce() + Send>;

enum Cmd {
    /// The wanted mute, and who waits for it to be applied (or for the
    /// node to be found absent: then nothing records it).
    MuteMixRecording(bool, Option<Ack>),
    Recheck,
    /// The card's PipeWire name, once a card is open.
    Card(String),
}

pub struct PipeWire {
    tx: Sender<Cmd>,
}

impl PipeWire {
    pub fn spawn(graph: impl Fn(Graph) + Send + 'static) -> PipeWire {
        let (tx, rx) = channel();
        std::thread::Builder::new().name("audient-pipewire".into()).spawn(move || run(rx, graph)).expect("spawn pipewire thread");
        PipeWire { tx }
    }

    /// Mute the Mix recording node (`true`) or let it through.
    pub fn mute_mix_recording(&self, on: bool) {
        let _ = self.tx.send(Cmd::MuteMixRecording(on, None));
    }

    /// Mute the node and call `ack` once it is muted or known absent.
    pub fn mute_then(&self, ack: Ack) {
        let _ = self.tx.send(Cmd::MuteMixRecording(true, Some(ack)));
    }

    /// Look for the node again soon (PipeWire restarts).
    pub fn recheck_soon(&self) {
        let _ = self.tx.send(Cmd::Recheck);
    }

    pub fn card(&self, name: &str) {
        let _ = self.tx.send(Cmd::Card(name.into()));
    }
}

fn run(rx: Receiver<Cmd>, report: impl Fn(Graph)) {
    let mut want: Option<bool> = None;
    let mut card: Option<String> = None;
    // The node id and state last applied.
    let mut applied: Option<(u64, bool)> = None;
    let mut last: Option<Graph> = None;
    let mut warned = false;
    let mut acks: Vec<Ack> = Vec::new();
    // At start the node may still be on its way (WirePlumber starts late).
    let mut fast_until = Instant::now() + FAST_FOR;
    loop {
        let wait = if Instant::now() < fast_until { FAST } else { RECHECK };
        match rx.recv_timeout(wait) {
            Ok(Cmd::MuteMixRecording(on, ack)) => {
                want = Some(on);
                acks.extend(ack);
                fast_until = Instant::now() + FAST_FOR;
            }
            Ok(Cmd::Recheck) => {
                fast_until = Instant::now() + FAST_FOR;
                applied = None;
            }
            Ok(Cmd::Card(c)) => card = Some(c),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        step(&mut want, &card, &mut applied, &mut last, &mut warned, &report);
        // Applied, absent or failing: the writer waits no longer either way
        // (a failure is logged; the hub has its own time limit).
        for a in acks.drain(..) {
            a();
        }
    }
}

fn step(
    want: &mut Option<bool>,
    card: &Option<String>,
    applied: &mut Option<(u64, bool)>,
    last: &mut Option<Graph>,
    warned: &mut bool,
    report: &impl Fn(Graph),
) {
    let dump = match neighbours::pw_dump() {
        Ok(d) => d,
        Err(e) => {
            if !*warned {
                tracing::warn!("reading the PipeWire graph: {e}");
                *warned = true;
            }
            // PipeWire may be restarting: the node it brings back is new.
            *applied = None;
            return;
        }
    };
    *warned = false;
    if let Some(c) = card {
        let g = pwnodes::parse_graph(&dump, c);
        if last.as_ref() != Some(&g) {
            *last = Some(g.clone());
            report(g);
        }
    }
    let Some(on) = *want else { return };
    let Some((id, muted)) = neighbours::node_mute_in(&dump, neighbours::MIX_RECORDING_NODE) else {
        *applied = None;
        return;
    };
    // The node's own state decides: anything may have unmuted it, and a
    // node PipeWire brought back may carry the old id.
    if muted == Some(on) || (muted.is_none() && *applied == Some((id, on))) {
        *applied = Some((id, on));
        return;
    }
    match neighbours::set_mute(id, on) {
        Ok(true) => *applied = Some((id, on)),
        _ => tracing::warn!("could not {} {}", if on { "mute" } else { "unmute" }, neighbours::MIX_RECORDING_NODE),
    }
}
