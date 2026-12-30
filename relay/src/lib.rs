//! Introduces clients to receivers and passes their encrypted packets on when they can't reach each other directly.
//! It has no keys to what it passes on.
use anyhow::{bail, Result};
use rand::RngCore;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, sync::{mpsc, Semaphore}};
use vc_proto::{net::*, pair, route::*, *};

struct Guest { host: String, near: Vec<SocketAddr>, conn: quinn::Connection, tell: mpsc::Sender<Way> }
type Guests = Arc<Mutex<HashMap<String, Guest>>>;

pub async fn run(id: Identity, key: String, port: u16) -> Result<()> {
    if pair::normalize(&key).is_none() { bail!("the relay key is not valid") }
    let ep = quinn::Endpoint::server(server_config(&id)?, SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), port))?;
    gates(&id, port);
    let guests = Guests::default();
    // So that strangers can't use up the memory before they've shown the key.
    let doors = Arc::new(Semaphore::new(64));
    while let Some(inc) = ep.accept().await {
        let Ok(door) = doors.clone().try_acquire_owned() else { inc.refuse(); continue };
        let (key, guests) = (key.clone(), guests.clone());
        tokio::spawn(async move {
            let entered = tokio::time::timeout(Duration::from_secs(8), async {
                let conn = inc.await?;
                let (mut w, mut r) = conn.accept_bi().await?;
                match recv_max(&mut r, 256).await? {
                    RelayAsk::Enter { proof } if pair::check(&conn, &key, b"relay-guest", &proof) => {}
                    _ => { conn.close(1u32.into(), b"key"); bail!("wrong key") }
                }
                send(&mut w, &RelaySay::Entered { proof: pair::prove(&conn, &key, b"relay")? }).await?;
                let _ = w.finish();
                Ok(conn)
            }).await;
            drop(door);
            if let Ok(Ok(conn)) = entered { serve(conn, guests).await }
        });
    }
    Ok(())
}
/// The ways in for guests from strict networks. What a web server already has is left to it.
fn gates(id: &Identity, port: u16) {
    vc_proto::precise();
    let any = |p| SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), p);
    match roomy(any(443)) { Ok(s) => { tokio::spawn(tunnel::serve_udp(s)); } Err(_) => println!("UDP 443 is taken.") }
    for p in [port, 443, 80] {
        match std::net::TcpListener::bind(any(p)) {
            Ok(l) => { let id = id.clone(); tokio::spawn(async move { tunnel::serve_tcp(l, &id).await }); }
            Err(_) => println!("TCP {p} is taken. A web server there can pass {} on to TCP {port}.", tunnel::PATH),
        }
    }
}
async fn serve(conn: quinn::Connection, guests: Guests) {
    let Some(id) = peer_fingerprint(&conn).map(|f| short_id(&f)) else { return };
    while let Ok((w, r)) = conn.accept_bi().await {
        let (conn, guests, id) = (conn.clone(), guests.clone(), id.clone());
        tokio::spawn(async move { let _ = answer(conn, guests, id, w, r).await; });
    }
    let mut g = guests.lock().unwrap();
    if g.get(&id).is_some_and(|x| x.conn.stable_id() == conn.stable_id()) { g.remove(&id); }
}
async fn answer(conn: quinn::Connection, guests: Guests, id: String, mut w: quinn::SendStream, mut r: quinn::RecvStream) -> Result<()> {
    match recv_max(&mut r, 4096).await? {
        RelayAsk::Enter { .. } => {}
        RelayAsk::Register { host, near } => {
            let (tell, mut told) = mpsc::channel(8);
            guests.lock().unwrap().insert(id, Guest { host: host.chars().take(64).collect(), near, conn, tell });
            send(&mut w, &RelaySay::Registered).await?;
            while let Some(way) = told.recv().await { send(&mut w, &RelaySay::Way(way)).await? }
        }
        RelayAsk::List => {
            let all = guests.lock().unwrap().iter().map(|(id, g)| Listed { id: id.clone(), host: g.host.clone() }).collect();
            send(&mut w, &RelaySay::List(all)).await?;
        }
        RelayAsk::Dial { id, near } => {
            let found = guests.lock().unwrap().get(&id).map(|g| (g.conn.remote_address(), g.near.clone(), g.tell.clone()));
            let Some((at, its_near, tell)) = found else {
                return send(&mut w, &RelaySay::Error("It isn’t signed in at the relay.".into())).await;
            };
            let Some((sock, port)) = session().await else {
                return send(&mut w, &RelaySay::Error("The relay has no free port left.".into())).await;
            };
            let mut token = [0u8; 16];
            rand::rngs::OsRng.fill_bytes(&mut token);
            tokio::spawn(pass(sock, token));
            tell.send(Way { direct: ways(conn.remote_address(), near), port, token }).await?;
            send(&mut w, &RelaySay::Way(Way { direct: ways(at, its_near), port, token })).await?;
        }
    }
    let _ = w.finish();
    Ok(())
}
fn ways(seen: SocketAddr, near: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut all = vec![seen];
    all.extend(near.into_iter().take(3));
    // Only the network a machine says it's in, never this one's own services.
    all.retain(|a| match a.ip() { IpAddr::V4(i) => !i.is_loopback() && !i.is_multicast() && !i.is_unspecified() && !i.is_broadcast(), _ => false } && a.port() >= 1024);
    all.dedup();
    all
}
async fn session() -> Option<(UdpSocket, u16)> {
    let n = RELAY_SESSIONS.end() - RELAY_SESSIONS.start() + 1;
    let from = (rand::random::<u16>()) % n;
    for i in 0..n {
        let port = RELAY_SESSIONS.start() + (from + i) % n;
        if let Some(s) = roomy(SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), port)).ok().and_then(|s| UdpSocket::from_std(s).ok()) { return Some((s, port)) }
    }
    None
}
/// Passes packets between the two who know the token, until it's quiet for a while.
async fn pass(sock: UdpSocket, token: [u8; 16]) {
    let mut who: [Option<SocketAddr>; 2] = [None, None];
    let mut buf = vec![0u8; 65536];
    let mut last = Instant::now();
    loop {
        let (n, from) = match tokio::time::timeout(Duration::from_secs(10), sock.recv_from(&mut buf)).await {
            Ok(Ok(x)) => x,
            // Windows reports an unreachable peer on the next read. That's no reason to stop.
            Ok(Err(_)) => { if last.elapsed() > Duration::from_secs(30) { return } tokio::time::sleep(Duration::from_millis(5)).await; continue }
            Err(_) => { if last.elapsed() > Duration::from_secs(30) { return } continue }
        };
        if n == 18 && buf[0] == 0 && buf[1] < 2 && buf[2..18] == token {
            who[buf[1] as usize] = Some(from);
            last = Instant::now();
            continue;
        }
        let to = if who[0] == Some(from) { who[1] } else if who[1] == Some(from) { who[0] } else { continue };
        last = Instant::now();
        if let Some(to) = to { let _ = sock.send_to(&buf[..n], to).await; }
    }
}
