//! What the VoidConnect client and receiver share: identities, encryption, pairing and messages.
pub mod msg;
pub mod names;
pub mod net;
pub mod pair;
pub mod route;
pub mod tunnel;
pub mod update;
pub use msg::*;

pub const DEFAULT_PORT: u16 = 47800;
pub const RELAY_PORT: u16 = 47801;
/// One port of these for every relayed connection.
pub const RELAY_SESSIONS: std::ops::RangeInclusive<u16> = 47810..=48009;
/// Address and key of the relay and the key for updates, attached to the setups by build.ps1.
pub fn built_in() -> Option<update::Built> {
    let b = update::stamped(&std::fs::read(std::env::current_exe().ok()?).ok()?)?;
    (!b.relay.trim().is_empty() && pair::normalize(&b.key).is_some()).then_some(b)
}
/// Windows wakes programs only every 15 ms, unless they ask. Pictures go out in small portions with a pause after each
/// one, so without this a big one would take long, however fast the line is.
#[cfg(windows)]
pub fn precise() {
    #[link(name = "winmm")]
    extern "system" { fn timeBeginPeriod(ms: u32) -> u32; }
    unsafe { timeBeginPeriod(1); }
}
#[cfg(not(windows))]
pub fn precise() {}
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
