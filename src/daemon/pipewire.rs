//! The PipeWire side, off the hub thread (spec §7): reads the graph every
//! few seconds for the window, and keeps the Mix recording node muted for
//! "Mics only". The node may appear after the card (WirePlumber starts
//! late at login) and comes back with a new id after a PipeWire restart,
//! so the wanted state is applied again whenever the node it was applied
//! to is gone.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use crate::neighbours;
use crate::pwnodes::{self, Graph};

const RECHECK: Duration = Duration::from_secs(5);

enum Cmd {
    MuteMixRecording(bool),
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
        let _ = self.tx.send(Cmd::MuteMixRecording(on));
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
    loop {
        match rx.recv_timeout(RECHECK) {
            Ok(Cmd::MuteMixRecording(on)) => want = Some(on),
            Ok(Cmd::Card(c)) => card = Some(c),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let dump = match neighbours::pw_dump() {
            Ok(d) => d,
            Err(e) => {
                if !warned {
                    tracing::warn!("reading the PipeWire graph: {e}");
                    warned = true;
                }
                continue;
            }
        };
        warned = false;
        if let Some(c) = &card {
            let g = pwnodes::parse_graph(&dump, c);
            if last.as_ref() != Some(&g) {
                last = Some(g.clone());
                report(g);
            }
        }
        let Some(on) = want else { continue };
        let Some(id) = neighbours::node_id_in(&dump, neighbours::MIX_RECORDING_NODE) else {
            applied = None;
            continue;
        };
        if applied == Some((id, on)) {
            continue;
        }
        match neighbours::set_mute(id, on) {
            Ok(true) => applied = Some((id, on)),
            _ => tracing::warn!("could not {} {}", if on { "mute" } else { "unmute" }, neighbours::MIX_RECORDING_NODE),
        }
    }
}
