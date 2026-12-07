//! The driver daemon (spec §5, §6): one thread owns the model of the
//! card, a worker thread talks USB to it, a thread per client reads its
//! socket. The daemon serves one card: a second one on the bus is left
//! alone.

mod adopt;
pub mod bus;
mod clock;
mod firmware;
mod hub;
mod neighbours;
pub mod pipewire;
mod requests;
mod server;
mod session;
mod status;

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};

use anyhow::Result;

use crate::store::Store;
use bus::Bus;
use hub::{Hub, Msg};

pub struct Config {
    pub socket: PathBuf,
    pub store: Store,
    /// PipeWire, ALSA and the process scan; off in tests.
    pub neighbours: bool,
    /// Where the firmware index comes from: a URL or a file. `None` never
    /// looks.
    pub firmware_index: Option<String>,
}

impl Config {
    /// The driver's own socket and firmware index, with this store.
    pub fn new(store: Store, neighbours: bool) -> Config {
        Config { socket: crate::runtime::socket_path(), store, neighbours, firmware_index: Some(firmware::index_source()) }
    }
}

/// A running daemon; dropping it does not stop it.
pub struct Handle {
    tx: Sender<Msg>,
    thread: std::thread::JoinHandle<Result<()>>,
}

impl Handle {
    /// The daemon ended by itself: a client told it to quit, or it failed.
    pub fn finished(&self) -> bool {
        self.thread.is_finished()
    }

    pub fn stop(self) -> Result<()> {
        let _ = self.tx.send(Msg::Stop);
        self.thread.join().map_err(|_| anyhow::anyhow!("daemon thread panicked"))?
    }
}

/// Bind the socket and run the daemon on a new thread.
pub fn spawn(cfg: Config, bus: Box<dyn Bus>) -> Result<Handle> {
    let listener = server::bind(&cfg.socket)?;
    let (tx, rx) = channel();
    let accept_tx = tx.clone();
    std::thread::Builder::new().name("accept".into()).spawn(move || server::accept(listener, accept_tx))?;
    let hub_tx = tx.clone();
    let thread = std::thread::Builder::new().name("hub".into()).spawn(move || Hub::new(cfg, bus, hub_tx).run(rx))?;
    Ok(Handle { tx, thread })
}

#[cfg(test)]
mod tests;
