//! No Flatpak outside Linux: the same calls as `flatpak.rs`, doing nothing.

pub fn wake_relay() {}

pub fn active() -> bool {
    false
}

pub fn run_relay_if_asked() -> bool {
    false
}

pub struct RelayKeeper;

pub fn start_relay() -> Option<RelayKeeper> {
    None
}
