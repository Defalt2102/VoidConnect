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
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
