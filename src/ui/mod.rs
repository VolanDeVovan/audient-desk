//! The mixer window (spec §8), on iced.

pub mod controls;
mod hotkeys;
pub mod link;
mod message;
pub mod model;
pub mod preview;
mod state;
pub mod theme;
mod update;
mod view;
mod window_file;

use iced::futures::SinkExt;

pub use message::Message;
pub use state::App;

/// The window's listener, taken by its subscription.
static RAISE: std::sync::Mutex<Option<std::os::unix::net::UnixListener>> = std::sync::Mutex::new(None);

/// One window per user (spec §5.1): a window already open is raised (the
/// connection is the request) and this process ends.
pub fn run() -> iced::Result {
    use std::os::unix::net::{UnixListener, UnixStream};
    let path = crate::runtime::mixer_socket_path();
    // Two launches at once: the lock makes one of them find the other's
    // socket, not delete it. Held until this window listens.
    let lock = std::fs::File::create(path.with_extension("lock"));
    if let Ok(f) = &lock {
        let _ = rustix::fs::flock(f, rustix::fs::FlockOperation::LockExclusive);
    }
    if UnixStream::connect(&path).is_ok() {
        tracing::info!("the mixer window is open: raised it");
        return Ok(());
    }
    // Nobody answers: a socket left by a window that died. A window that
    // cannot listen still opens; only the raising is lost.
    let _ = std::fs::remove_file(&path);
    *RAISE.lock().unwrap() = UnixListener::bind(&path).inspect_err(|e| tracing::warn!("{}: {e}", path.display())).ok();
    drop(lock);
    let s = theme::settings();
    iced::application(App::new, App::update, App::view)
        .title("audient-desk")
        .theme(|_: &App| theme::theme())
        .subscription(App::subscription)
        .default_font(s.default_font)
        .font(theme::fonts()[0].clone())
        .settings(s)
        // `window` replaces all window settings, so the size comes after.
        .window(iced::window::Settings {
            min_size: Some(iced::Size::new(900.0, 560.0)),
            // The basename of the desktop file: without it a Wayland panel
            // cannot match the window to its icon and name.
            platform_specific: iced::window::settings::PlatformSpecific { application_id: "audient-desk".into(), ..Default::default() },
            ..Default::default()
        })
        .window_size((1200.0, 760.0))
        .run()
}

/// Raise requests from a second `mixer`: each connection is one.
fn raise_requests() -> impl iced::futures::Stream<Item = ()> {
    iced::stream::channel(4, async |mut out: iced::futures::channel::mpsc::Sender<()>| {
        use iced::futures::StreamExt;
        let Some(listener) = RAISE.lock().unwrap().take() else { return };
        let (tx, mut rx) = iced::futures::channel::mpsc::unbounded::<()>();
        std::thread::spawn(move || {
            for c in listener.incoming() {
                if c.is_ok() && tx.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
        while let Some(()) = rx.next().await {
            let _ = out.send(()).await;
        }
    })
}
