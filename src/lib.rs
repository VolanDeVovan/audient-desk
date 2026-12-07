//! audient-desk: driver daemon and mixer for Audient iD interfaces.

pub mod cli;
pub mod daemon;
pub mod desk;
pub mod device;
pub mod firmware;
pub mod ipc;
pub mod lab;
pub mod profile;
pub mod protocol;
pub mod runtime;
pub mod sim;
pub mod store;
pub mod systemd;
pub mod toml_file;
pub mod transport;
pub mod tray;
pub mod ui;
