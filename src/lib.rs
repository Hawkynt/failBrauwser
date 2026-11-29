//! failBrauwser core library: everything that does not need a display lives here
//! so it can be unit tested headless.

pub mod actions;
pub mod appearance;
pub mod archive;
pub mod blockdev;
pub mod chooser;
pub mod clipformat;
pub mod fs;
pub mod fsformat;
pub mod config;
pub mod desktoplink;
pub mod devices;
pub mod drives;
pub mod links;
pub mod location;
pub mod lvm;
pub mod network;
pub mod ops;
pub mod osprim;
pub mod pathcomplete;
#[cfg(windows)]
pub mod remote_fs;
pub mod remote;
pub mod vcs;
pub mod search;
pub mod servers;
pub mod sshconfig;
pub mod state;
pub mod shortcuts;
pub mod thumbs;
pub mod trash;
pub mod update;
pub mod wmtheme;
#[cfg(windows)]
pub mod win;
#[cfg(windows)]
pub mod wpd;
