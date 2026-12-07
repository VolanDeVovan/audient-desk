//! The window's way to the driver: requests out, events in. A window made
//! for a test or a screenshot gets `Link::null()`, which reaches nothing.

use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use iced::futures::channel::{mpsc, oneshot};
use iced::futures::{SinkExt, Stream, StreamExt};

use crate::ipc::{self, Client, ClientError, Control, Encoding, Event, Meters, Reply, Req, Status};

/// What comes from the driver without being asked for.
#[derive(Debug, Clone)]
pub enum Incoming {
    Status(Status),
    Meters(Meters),
    Panel(Control),
    Lost(String),
    /// The running driver speaks an older protocol; its version.
    Older(String),
}

pub(super) type Job = (Req, oneshot::Sender<Result<Reply, ClientError>>);

/// Requests go to a thread in the order they were made: a drag's last
/// value must be the last applied. What the driver answers only after a
/// while (a firmware check, a PipeWire restart) goes to a second one, so
/// that it holds no control meanwhile.
pub struct Link {
    edits: Sender<Job>,
    slow: Sender<Job>,
    live: bool,
}

impl Link {
    /// The driver of this user; it is started if it does not run.
    pub fn driver() -> Link {
        Link { edits: request_thread("audient-requests"), slow: request_thread("audient-slow-requests"), live: true }
    }

    /// No driver: a request fails at once and no event comes.
    pub fn null() -> Link {
        Link { edits: channel().0, slow: channel().0, live: false }
    }

    /// A link whose requests come out of the receiver, for tests.
    #[cfg(test)]
    pub(super) fn recorded() -> (Link, std::sync::mpsc::Receiver<Job>) {
        let (tx, rx) = channel();
        (Link { edits: tx.clone(), slow: tx, live: false }, rx)
    }

    /// Whether events are to be listened for.
    pub(super) fn live(&self) -> bool {
        self.live
    }

    /// Send a request; the answer comes when the driver gives it.
    pub(super) fn send(&self, req: Req) -> impl Future<Output = Result<Reply, ClientError>> + Send + 'static {
        let (back, answer) = oneshot::channel();
        let queue = if matches!(req, Req::FirmwareCheck | Req::RestartPipeWire) { &self.slow } else { &self.edits };
        let _ = queue.send((req, back));
        async move { answer.await.unwrap_or_else(|_| Err(ClientError::Io(std::io::Error::other("the request thread stopped")))) }
    }
}

fn request_thread(name: &str) -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let mut client: Option<Client> = None;
            for (req, back) in rx {
                let r = match &mut client {
                    Some(c) => c.request(req),
                    None => ipc::connect(Encoding::Binary).and_then(|mut c| {
                        let r = c.request(req);
                        client = Some(c);
                        r
                    }),
                };
                // A broken connection is made again for the next request.
                if matches!(r, Err(ClientError::Io(_) | ClientError::NotRunning)) {
                    client = None;
                }
                let _ = back.send(r);
            }
        })
        .expect("spawn a request thread");
    tx
}

/// Events from the driver, reconnecting when it goes away.
pub(super) fn events() -> impl Stream<Item = Incoming> {
    iced::stream::channel(64, async |mut out: mpsc::Sender<Incoming>| {
        loop {
            // The reader blocks on the socket, so it has a thread of its
            // own; it ends when the driver is lost or nobody listens.
            let (tx, mut rx) = mpsc::unbounded::<Incoming>();
            let reader = std::thread::Builder::new()
                .name("audient-events".into())
                .spawn(move || read_events(|| ipc::connect(Encoding::Binary), &tx));
            if let Err(e) = reader {
                tracing::error!("the events thread: {e}");
                return;
            }
            while let Some(m) = rx.next().await {
                if out.send(m).await.is_err() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

/// Subscribe and pass on what comes, until the driver is lost.
fn read_events(connect: impl FnOnce() -> Result<Client, ClientError>, tx: &mpsc::UnboundedSender<Incoming>) {
    let lost = |e: ClientError| {
        let _ = tx.unbounded_send(match e {
            ClientError::DaemonOlder { daemon, .. } => Incoming::Older(daemon),
            e => Incoming::Lost(e.to_string()),
        });
    };
    let mut c = match connect() {
        Ok(c) => c,
        Err(e) => return lost(e),
    };
    match c.request(Req::Subscribe { meters: true }) {
        Ok(Reply::Status(s)) => {
            let _ = tx.unbounded_send(Incoming::Status(s));
        }
        Ok(_) => {}
        Err(e) => return lost(e),
    }
    loop {
        let msg = match c.next_event() {
            Ok(Event::Status(s)) => Incoming::Status(s),
            Ok(Event::Meters(meters)) => Incoming::Meters(meters),
            Ok(Event::Panel { control }) => Incoming::Panel(control),
            Err(e) => return lost(e),
        };
        if tx.unbounded_send(msg).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::{self, Config, bus::SimBus};
    use crate::sim::SimCard;
    use crate::store::Store;

    #[test]
    fn events_come_until_the_driver_goes() {
        let dir = std::env::temp_dir().join(format!("audient-desk-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sock = dir.join("sock");
        let cfg = Config { socket: sock.clone(), store: Store::new(dir.join("config")), neighbours: false, firmware_index: None };
        let h = daemon::spawn(cfg, Box::new(SimBus::with(SimCard::new()))).unwrap();
        let (tx, mut rx) = mpsc::unbounded();
        let reader = std::thread::spawn(move || read_events(|| Client::connect(&sock, Encoding::Binary), &tx));
        let mut next = || iced::futures::executor::block_on(rx.next());
        assert!(matches!(next(), Some(Incoming::Status(_))), "the status at once");
        h.stop().unwrap();
        // Whatever was on its way, then the loss, then the end.
        let mut last = None;
        while let Some(m) = next() {
            last = Some(m);
        }
        assert!(matches!(last, Some(Incoming::Lost(_))), "{last:?}");
        reader.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_window_without_a_driver_sends_nothing_anywhere() {
        let link = Link::null();
        assert!(!link.live());
        let answer = iced::futures::executor::block_on(link.send(Req::Status));
        assert!(matches!(answer, Err(ClientError::Io(_))));
    }
}
