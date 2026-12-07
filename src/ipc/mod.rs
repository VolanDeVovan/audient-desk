//! The daemon socket (spec §5.2). Every message is a frame: a u32 LE
//! length and the payload. The first frame each way is the JSON
//! handshake; after it the payload is postcard, or JSON when the client
//! asked for it (`--json`).

mod client;
mod messages;
mod status;
mod wire;

pub use client::{Client, ClientError, connect, restart_driver, stop_driver};
pub use messages::*;
pub use status::*;
pub use wire::*;

// The parts of a status that other modules define: a frontend needs
// nothing of the driver's but this module.
pub use crate::device::access::Standing;
pub use crate::device::{Control, Meters};
pub use crate::firmware::dfu::Stage;

/// Bumped on any change to the messages.
pub const PROTOCOL: u32 = 9;
