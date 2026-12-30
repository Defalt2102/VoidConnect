//! What the VoidConnect client and receiver share: identities, encryption, pairing and messages.
pub mod msg;
pub mod names;
pub mod net;
pub mod pair;
pub mod route;
pub use msg::*;

pub const DEFAULT_PORT: u16 = 47800;
pub const RELAY_PORT: u16 = 47801;
/// One port of these for every relayed connection.
pub const RELAY_SESSIONS: std::ops::RangeInclusive<u16> = 47810..=48009;
/// Address and key of the relay that build.ps1 puts into both setups, so nobody has to enter them.
pub fn built_in() -> Option<(String, String)> {
    match (option_env!("VOIDCONNECT_RELAY"), option_env!("VOIDCONNECT_RELAY_KEY")) {
        (Some(a), Some(k)) if !a.trim().is_empty() && pair::normalize(k).is_some() => Some((a.trim().into(), k.trim().into())),
        _ => None,
    }
}
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
