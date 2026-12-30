//! Finding each other across the internet. Receivers stay signed in at a relay. It tells both sides where the other
//! one is, so they can try the direct way, and offers a port that passes packets on for when no direct way exists.
//! The connection itself always runs between client and receiver, the relay only ever sees encrypted packets.
use crate::{msg::*, net::*, pair, tunnel::{By, Tunnel}};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::sync::Mutex;

#[derive(Serialize, Deserialize, Debug)]
pub enum RelayAsk {
    /// First on every connection. `proof` shows that the relay key is known.
    Enter { proof: [u8; 32] },
    /// From receivers. The relay takes the ID from the certificate.
    Register { host: String, near: Vec<SocketAddr> },
    /// From clients.
    Dial { id: String, near: Vec<SocketAddr> },
    List,
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum RelaySay {
    Entered { proof: [u8; 32] },
    Registered,
    Way(Way),
    List(Vec<Listed>),
    Error(String),
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Listed { pub id: String, pub host: String }
/// How to reach the other side.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Way {
    pub direct: Vec<SocketAddr>,
    /// Port on the relay, and what to say there first.
    pub port: u16,
    pub token: [u8; 16],
}

/// Short name of a receiver, made from its certificate so nobody else can claim it.
pub fn short_id(fingerprint: &str) -> String {
    const A: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let n = u64::from_str_radix(&fingerprint[..16], 16).unwrap_or(0);
    let s: String = (0..10).map(|i| A[(n >> (i * 5) & 31) as usize] as char).collect();
    format!("{}-{}", &s[..5], &s[5..])
}
/// Tells an ID from an address. An ID has no dots and exactly ten letters or digits.
pub fn as_id(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_uppercase();
    let c: String = s.chars().filter(|c| *c != '-' && *c != ' ').collect();
    let fits = c.len() == 10 && c.bytes().all(|b| b.is_ascii_uppercase() && b != b'I' && b != b'O' || (b'2'..=b'9').contains(&b));
    (fits && (s.len() == 10 || s.as_bytes()[5] == b'-' || s.as_bytes()[5] == b' ')).then(|| format!("{}-{}", &c[..5], &c[5..]))
}
/// Addresses of this machine in its own network, for when both sit behind the same router.
pub fn near(port: u16) -> Vec<SocketAddr> {
    let own = || -> Option<SocketAddr> {
        let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        // Sends nothing, only asks the system which address it would use.
        s.connect("192.0.2.1:9").ok()?;
        Some(SocketAddr::new(s.local_addr().ok()?.ip(), port))
    };
    own().into_iter().collect()
}

/// A connection to the relay, and how its ports are reached.
pub struct Relay {
    pub conn: quinn::Connection,
    addr: SocketAddr,
    tunnel: Option<Tunnel>,
    /// What the network lets through.
    pub by: &'static str,
}
/// Plain UDP first, as it's the quickest. Whatever answers first wins, so a network that blocks it only costs a moment.
const WAYS: [(Option<By>, u16, u64, &str); 5] = [
    (None, crate::RELAY_PORT, 0, "UDP 47801"),
    (Some(By::Udp), 443, 600, "UDP 443"),
    (Some(By::Tls), 443, 1100, "TCP 443"),
    (Some(By::Web), 80, 1700, "TCP 80"),
    (Some(By::Tls), crate::RELAY_PORT, 2300, "TCP 47801"),
];
pub async fn enter(node: &Node, relay: &str, key: &str) -> Result<Relay> { enter_by(node, relay, key, std::env::var("VOIDCONNECT_WAY").ok().as_deref()).await }
/// `only` one of the ways, for tests.
pub async fn enter_by(node: &Node, relay: &str, key: &str, only: Option<&str>) -> Result<Relay> {
    let addr = resolve(relay, crate::RELAY_PORT).await?;
    let host = relay.trim().split(':').next().unwrap_or_default().to_string();
    let mut tries = tokio::task::JoinSet::new();
    for (by, port, wait, name) in WAYS {
        if only.is_some_and(|o| o != name) { continue }
        let (node, host, key) = (node.clone(), host.clone(), key.to_string());
        tries.spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let (tunnel, to) = match by {
                None => (None, addr),
                Some(by) => { let t = Tunnel::open(by, SocketAddr::new(addr.ip(), port), &host).await?; let d = t.door(crate::RELAY_PORT).await?; (Some(t), d) }
            };
            let conn = node.dial(to, Duration::from_secs(8)).await?;
            greet(&conn, &key).await?;
            anyhow::Ok(Relay { conn, addr, tunnel, by: name })
        });
    }
    let mut refused = false;
    while let Some(r) = tries.join_next().await {
        match r { Ok(Ok(r)) => return Ok(r), Ok(Err(e)) => refused |= e.to_string() == WRONG, _ => {} }
        if refused { break }
    }
    if refused { bail!(WRONG) }
    bail!("The relay doesn’t answer.")
}
const WRONG: &str = "The relay key is wrong.";
async fn greet(conn: &quinn::Connection, key: &str) -> Result<()> {
    let (mut w, mut r) = conn.open_bi().await?;
    send(&mut w, &RelayAsk::Enter { proof: pair::prove(conn, key, b"relay-guest")? }).await?;
    match tokio::time::timeout(Duration::from_secs(8), recv_max(&mut r, 4096)).await? {
        Ok(RelaySay::Entered { proof }) if pair::check(conn, key, b"relay", &proof) => Ok(()),
        _ => bail!(WRONG),
    }
}
impl Relay {
    async fn at(&self, port: u16) -> Result<SocketAddr> { match &self.tunnel { Some(t) => t.door(port).await, None => Ok(SocketAddr::new(self.addr.ip(), port)) } }
    pub async fn ask(&self, q: &RelayAsk) -> Result<RelaySay> {
        let (mut w, mut r) = self.conn.open_bi().await?;
        send(&mut w, q).await?;
        match tokio::time::timeout(Duration::from_secs(8), recv(&mut r)).await?? {
            RelaySay::Error(e) => bail!(e),
            s => Ok(s),
        }
    }
}
fn hello(role: u8, token: &[u8; 16]) -> Vec<u8> {
    let mut b = vec![role];
    b.extend_from_slice(token);
    b
}
/// The receiver's half: opens its router for the client and shows up at the relay port.
pub async fn meet(node: Node, relay: Arc<Relay>, way: Way) {
    let Ok(at) = relay.at(way.port).await else { return };
    for i in 0..12u32 {
        node.poke(at, &hello(1, &way.token));
        for d in way.direct.iter().take(6) { node.poke(*d, b"hi") }
        tokio::time::sleep(Duration::from_millis(60 + 40 * i as u64)).await;
    }
}
/// The client's half. The direct way gets a head start, as it's faster.
pub async fn reach(node: &Node, relay: &Relay, id: &str) -> Result<(quinn::Connection, bool)> {
    let port = node.ep.local_addr()?.port();
    let RelaySay::Way(way) = relay.ask(&RelayAsk::Dial { id: id.into(), near: near(port) }).await? else { bail!("The relay gave an odd answer.") };
    let at = relay.at(way.port).await?;
    let mut tries = tokio::task::JoinSet::new();
    for d in way.direct.iter().copied().take(6) {
        let n = node.clone();
        tries.spawn(async move { n.dial(d, Duration::from_secs(4)).await.map(|c| (c, true)) });
    }
    let n = node.clone();
    tries.spawn(async move {
        for _ in 0..4 {
            n.poke(at, &hello(0, &way.token));
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        n.dial(at, Duration::from_secs(8)).await.map(|c| (c, false))
    });
    let mut last = anyhow!("It doesn’t answer.");
    while let Some(r) = tries.join_next().await {
        match r { Ok(Ok(won)) => return Ok(won), Ok(Err(e)) => last = e, _ => {} }
    }
    Err(last)
}
/// Keeps one connection to the relay for all servers and renews it when it breaks.
#[derive(Default)]
pub struct RelayLink(Mutex<Option<(String, String, Arc<Relay>)>>);
impl RelayLink {
    pub async fn get(&self, node: &Node, relay: &str, key: &str) -> Result<Arc<Relay>> {
        let mut l = self.0.lock().await;
        if let Some((a, k, r)) = &*l {
            if a == relay && k == key && r.conn.close_reason().is_none() { return Ok(r.clone()) }
        }
        *l = None;
        let r = Arc::new(enter(node, relay, key).await?);
        *l = Some((relay.into(), key.into(), r.clone()));
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids() {
        let id = short_id("00ff13a94c5de2b1aaaa");
        assert_eq!(as_id(&id), Some(id.clone()));
        assert_eq!(as_id(&id.to_lowercase()), Some(id.clone()));
        assert_eq!(as_id(&id.replace('-', "")), Some(id));
        for no in ["10.0.0.12", "server.example.com", "my-server", "203.0.113.7:47800"] { assert_eq!(as_id(no), None, "{no}") }
    }
}
