//! The socket: clients are accepted, greeted and read, each on its own
//! thread; what they send goes to the hub.

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Sender, SyncSender, sync_channel};
use std::time::Duration;

use anyhow::{Context, Result};

use super::hub::Msg;
use crate::ipc::{self, ClientMsg, Hello, ServerMsg, Welcome};

pub(super) fn bind(path: &PathBuf) -> Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if path.exists() {
        // A socket nobody answers on is left from a crash.
        if UnixStream::connect(path).is_ok() {
            anyhow::bail!("another daemon answers on {}", path.display());
        }
        std::fs::remove_file(path)?;
    }
    UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))
}

pub(super) fn accept(listener: UnixListener, tx: Sender<Msg>) {
    let mut id = 0u64;
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                // Out of file descriptors and the like: do not spin.
                tracing::warn!("accepting a client: {e}");
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        id += 1;
        let tx = tx.clone();
        let _ = std::thread::Builder::new().name(format!("client-{id}")).spawn(move || serve(id, stream, tx));
    }
}

/// Messages a client may have waiting; a client that stops reading loses
/// what does not fit instead of growing the daemon (meters come at 20 Hz).
const CLIENT_QUEUE: usize = 256;

pub(super) fn serve(id: u64, mut stream: UnixStream, tx: Sender<Msg>) {
    let Ok(Some(b)) = ipc::read_frame(&mut stream) else { return };
    let mut welcome = Welcome { protocol: ipc::PROTOCOL, version: env!("CARGO_PKG_VERSION").into(), refused: None };
    let Ok(hello) = serde_json::from_slice::<Hello>(&b) else {
        welcome.refused = Some("the first message is not a hello".into());
        if let Ok(w) = serde_json::to_vec(&welcome) {
            let _ = ipc::write_frame(&mut stream, &w);
        }
        return;
    };
    if hello.protocol != ipc::PROTOCOL {
        welcome.refused = Some(format!("protocol {} is not {}", hello.protocol, ipc::PROTOCOL));
    }
    let Ok(w) = serde_json::to_vec(&welcome) else { return };
    if ipc::write_frame(&mut stream, &w).is_err() || welcome.refused.is_some() {
        return;
    }
    let enc = hello.encoding;
    let (otx, orx) = sync_channel::<ServerMsg>(CLIENT_QUEUE);
    let Ok(mut out) = stream.try_clone() else { return };
    std::thread::spawn(move || {
        for m in orx {
            let Ok(b) = ipc::encode(enc, &m) else { continue };
            if ipc::write_frame(&mut out, &b).is_err() {
                break;
            }
        }
        // The hub dropped this client (or it went away): close both
        // directions, so a client waiting for a reply gets an error.
        let _ = out.shutdown(std::net::Shutdown::Both);
    });
    if tx.send(Msg::Joined(id, otx)).is_err() {
        return;
    }
    while let Ok(Some(b)) = ipc::read_frame(&mut stream) {
        match ipc::decode::<ClientMsg>(enc, &b) {
            Ok(m) => {
                if tx.send(Msg::Client(id, m)).is_err() {
                    return;
                }
            }
            Err(e) => {
                // Without an id there is nothing to answer: hang up, so the
                // client gets an error instead of waiting forever.
                tracing::warn!("client {id}: bad message: {e}");
                break;
            }
        }
    }
    let _ = tx.send(Msg::Left(id));
}

pub(super) struct Client {
    pub(super) tx: SyncSender<ServerMsg>,
    pub(super) subscribed: bool,
    pub(super) meters: bool,
}
