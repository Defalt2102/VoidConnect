//! The part that talks to clients. Runs in the session that has the screen.
use crate::{capture::{self, Hub}, files, input::{self, Do}, service, store::Store, system, video};
use anyhow::{bail, Result};
use std::{net::{Ipv4Addr, SocketAddr}, sync::{mpsc as std_mpsc, Arc, Mutex}, time::{Duration, Instant}};
use tokio::sync::{mpsc, Semaphore};
use vc_proto::{net::*, pair, route::*, *};

pub struct Host { pub store: Store, pub hub: Arc<Hub>, pub service: bool, pub info: HostInfo, guard: Mutex<Guard> }

/// Own passwords can be weak, so wrong ones make everybody wait, longer each time. Clients that are remembered don't notice.
#[derive(Default)]
struct Guard { wrong: u32, until: Option<Instant> }
impl Guard {
    fn closed(&self, now: Instant) -> Option<u64> { self.until.filter(|u| *u > now).map(|u| (u - now).as_secs() + 1) }
    fn failed(&mut self, now: Instant) {
        self.wrong += 1;
        if self.wrong >= 5 { self.until = Some(now + Duration::from_secs((30u64 << (self.wrong - 5).min(5)).min(900))); }
    }
}

pub async fn run(store: Store, service: bool) -> Result<()> {
    let id = store.identity()?;
    let cfg = store.config();
    let addr = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), cfg.port);
    // After a change of session the one before may still hold the port for a moment.
    let mut tries = 0;
    let node = loop {
        match Node::new(&id, addr, true) {
            Ok(n) => break n,
            Err(e) if tries > 20 => return Err(e.context(format!("UDP port {} is taken", cfg.port))),
            Err(_) => { tries += 1; tokio::time::sleep(Duration::from_millis(250)).await }
        }
    };
    let host = Arc::new(Host { store, hub: Default::default(), service, info: system::info(service), guard: Default::default() });
    host.store.log(&format!("Ready as {} on UDP {}", short_id(&id.fingerprint()), cfg.port));
    if let Some((relay, key)) = cfg.relay.clone() { tokio::spawn(sign_in(host.clone(), node.clone(), relay, key)); }
    let doors = Arc::new(Semaphore::new(32));
    let accept = async {
        while let Some(inc) = node.ep.accept().await {
            let Ok(door) = doors.clone().try_acquire_owned() else { inc.refuse(); continue };
            let host = host.clone();
            tokio::spawn(async move {
                let greeted = tokio::time::timeout(Duration::from_secs(10), greet(&host, inc)).await;
                drop(door);
                if let Ok(Ok(Some((conn, fp, name, w, r)))) = greeted {
                    host.store.log(&format!("{name} connected from {}", conn.remote_address()));
                    let end = session(&host, &conn, &fp, w, r).await;
                    conn.close(0u32.into(), b"");
                    host.store.log(&format!("{name} left{}", end.err().map(|e| format!(" ({e})")).unwrap_or_default()));
                }
            });
        }
    };
    tokio::select! { _ = accept => {}, _ = service::told_to_stop() => {} }
    node.ep.close(0u32.into(), b"restart");
    let _ = tokio::time::timeout(Duration::from_millis(500), node.ep.wait_idle()).await;
    Ok(())
}

async fn sign_in(host: Arc<Host>, node: Node, relay: String, key: String) {
    let mut wait = 1;
    let mut told = String::new();
    loop {
        let r: Result<()> = async {
            let port = node.ep.local_addr()?.port();
            let l = enter(&node, &relay, &key).await?;
            let (mut w, mut r) = l.conn.open_bi().await?;
            send(&mut w, &RelayAsk::Register { host: host.info.host.clone(), near: near(port) }).await?;
            loop {
                match recv(&mut r).await? {
                    RelaySay::Registered => { wait = 1; told.clear(); host.store.log("Signed in at the relay") }
                    RelaySay::Way(way) => { tokio::spawn(meet(node.clone(), l.addr, way)); }
                    RelaySay::Error(e) => bail!(e),
                    _ => {}
                }
            }
        }.await;
        let e = r.err().map(|e| e.to_string()).unwrap_or_default();
        // Once per reason, a night without a line shouldn't fill the log.
        if e != told { host.store.log(&format!("Relay: {e}")); told = e; }
        tokio::time::sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(30);
    }
}
type Greeted = (quinn::Connection, String, String, quinn::SendStream, quinn::RecvStream);
/// Lets paired clients in, and new ones who know the password get remembered.
async fn greet(host: &Host, inc: quinn::Incoming) -> Result<Option<Greeted>> {
    let conn = inc.await?;
    let Some(fp) = peer_fingerprint(&conn) else { bail!("no certificate") };
    let (mut w, mut r) = conn.accept_bi().await?;
    match recv_max(&mut r, 1024).await? {
        Open::Pair { name, proofs } => {
            let closed = host.guard.lock().unwrap().closed(Instant::now());
            if let Some(s) = closed {
                send(&mut w, &Reply::Error(format!("Too many wrong passwords. Try again in {s} seconds."))).await?;
                let _ = w.finish();
                let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
                return Ok(None);
            }
            match host.store.pair(&name, &fp, |k| proofs.iter().take(2).any(|p| pair::check_key(&conn, k, b"client", p)))? {
                Some(key) => {
                    *host.guard.lock().unwrap() = Guard::default();
                    host.store.log(&format!("{name} is now paired ({})", &fp[..16]));
                    send(&mut w, &Reply::Paired { proof: pair::prove_key(&conn, &key, b"receiver")?, info: host.info.clone() }).await?;
                }
                None => {
                    host.guard.lock().unwrap().failed(Instant::now());
                    host.store.log(&format!("Pairing refused for {}", conn.remote_address()));
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    send(&mut w, &Reply::Error("The password is wrong.".into())).await?;
                }
            }
            let _ = w.finish();
            let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
            Ok(None)
        }
        Open::Control { name, .. } if host.store.is_paired(&fp) => Ok(Some((conn, fp, name.chars().filter(|c| !c.is_control()).take(64).collect(), w, r))),
        _ => { conn.close(2u32.into(), b"not paired"); Ok(None) }
    }
}

struct StopOnDrop(Arc<video::Ctl>);
impl Drop for StopOnDrop { fn drop(&mut self) { self.0.stop() } }

async fn session(host: &Arc<Host>, conn: &quinn::Connection, fp: &str, mut w: quinn::SendStream, mut r: quinn::RecvStream) -> Result<()> {
    let _ = w.set_priority(10);
    let (say, mut said) = mpsc::unbounded_channel::<ServerMsg>();
    say.send(ServerMsg::Welcome(host.info.clone()))?;
    let ctl = Arc::new(video::Ctl::default());
    let _stop = StopOnDrop(ctl.clone());
    let (pics, mut pictures) = mpsc::channel(2);
    { let (c, h, s) = (ctl.clone(), host.hub.clone(), say.clone()); std::thread::Builder::new().name("video".into()).spawn(move || video::run(c, h, pics, s))?; }
    let (hands, jobs) = std_mpsc::channel();
    std::thread::Builder::new().name("input".into()).spawn(move || input::run(jobs))?;
    let (clip, clips) = std_mpsc::channel::<String>();
    { let (c, s) = (ctl.clone(), say.clone()); std::thread::Builder::new().name("watch".into()).spawn(move || watch(c, s, clips))?; }

    let write = async {
        while let Some(m) = said.recv().await { send(&mut w, &m).await? }
        anyhow::Ok(())
    };
    let show = async {
        let mut v = conn.open_uni().await?;
        v.set_priority(5)?;
        while let Some((head, data)) = pictures.recv().await {
            v.write_all(&head.to_bytes()).await?;
            v.write_all(&data).await?;
        }
        anyhow::Ok(())
    };
    let read = async {
        let mut all = capture::displays();
        loop {
            match recv(&mut r).await? {
                ClientMsg::Video(v) => { if v.is_some() { all = capture::displays(); } ctl.wish(v) }
                ClientMsg::KeyFrame => ctl.key(),
                ClientMsg::Ack(n) => ctl.ack(n),
                ClientMsg::Input(i) => {
                    if i.len() > 1024 { bail!("too much input") }
                    let d = ctl.watching().and_then(|n| all.get(n as usize).or(all.first()).cloned());
                    hands.send(Do::Input(i, d))?;
                }
                ClientMsg::TypeText(t) => if t.len() <= 20_000 { hands.send(Do::Type(t))? } else { say.send(ServerMsg::Notice("That text is too long to type.".into()))? },
                ClientMsg::Clipboard(t) => { let _ = clip.send(t); }
                ClientMsg::CtrlAltDel => if !service::ask_for_sas() { say.send(ServerMsg::Notice("Ctrl+Alt+Del needs the installed service.".into()))? },
                ClientMsg::Lock => if let Err(e) = system::lock() { say.send(ServerMsg::Notice(format!("It can’t be locked: {e}")))? },
                ClientMsg::Restart => { host.store.log("Restart asked for"); if let Err(e) = system::restart() { say.send(ServerMsg::Notice(e.to_string()))? } }
                ClientMsg::Wake(m) => if let Err(e) = system::wake(&m) { say.send(ServerMsg::Notice(e.to_string()))? },
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let transfers = async {
        loop {
            let (w, r) = conn.accept_bi().await?;
            let service = host.service;
            tokio::spawn(async move { let _ = transfer(service, w, r).await; });
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    // Removing a client on the server throws it out right away.
    let allowed = async {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if !host.store.is_paired(fp) { conn.close(2u32.into(), b"not paired"); bail!("pairing removed") }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    tokio::select! { x = write => x, x = show => x, x = read => x, x = transfers => x, x = allowed => x }
}
async fn transfer(service: bool, mut w: quinn::SendStream, mut r: quinn::RecvStream) -> Result<()> {
    let _ = w.set_priority(-5);
    let done = match recv_max(&mut r, 70_000).await? {
        Open::List { path } => files::list(service, path).await.map(Some),
        Open::Download { path } => files::download(service, path, &mut w).await.map(|_| None),
        Open::Upload { dir, name, size } => files::upload(service, dir, name, size, &mut r).await.map(Some),
        _ => bail!("not a transfer"),
    };
    match done {
        Ok(Some(m)) => send(&mut w, &m).await?,
        Ok(None) => {}
        Err(e) => send(&mut w, &Reply::Error(format!("{e:#}"))).await?,
    }
    let _ = w.finish();
    let _ = w.stopped().await;
    Ok(())
}
/// Everything that Windows only tells when asked: cursor, clipboard, displays, load.
fn watch(ctl: Arc<video::Ctl>, say: mpsc::UnboundedSender<ServerMsg>, clips: std_mpsc::Receiver<String>) {
    let mut sys = sysinfo::System::new();
    let (mut cursor, mut clip, mut shown, mut awake) = (system::CursorWatch::default(), system::Clip::new(), vec![], false);
    for n in 0u64.. {
        let on = ctl.watching().is_some();
        if on != awake { system::stay_awake(on); awake = on; cursor.again(); }
        if on { crate::desk::follow(); if let Some(m) = cursor.look() { let _ = say.send(m); } }
        if n % 10 == 0 { if let Some(t) = clip.changed() { let _ = say.send(ServerMsg::Clipboard(t)); } }
        if n % 40 == 0 { let d = capture::displays(); if d != shown { let _ = say.send(ServerMsg::Displays(d.clone())); shown = d; } }
        if n % 100 == 0 && say.send(system::stats(&mut sys)).is_err() { return }
        match clips.recv_timeout(Duration::from_millis(if on { 25 } else { 50 })) {
            Ok(t) => clip.set(t),
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guessing_gets_slow() {
        let (mut g, t) = (Guard::default(), Instant::now());
        for _ in 0..4 { g.failed(t) }
        assert!(g.closed(t).is_none(), "a few typos are fine");
        g.failed(t);
        assert!(g.closed(t).is_some() && g.closed(t + Duration::from_secs(31)).is_none());
        for _ in 0..50 { g.failed(t) }
        assert!(g.closed(t + Duration::from_secs(890)).is_some() && g.closed(t + Duration::from_secs(901)).is_none());
    }
}
