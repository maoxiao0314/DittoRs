//! The profile owner starts the native services. A worker owns only the GUI.
pub(super) mod private;
pub(super) mod proxy;
pub(super) mod service;
pub(super) mod supervisor;
pub(super) mod transport;
pub(super) mod wire;

pub(super) use transport::Link;
