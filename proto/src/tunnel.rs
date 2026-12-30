//! The way to the relay from networks that let hardly anything through. Packets go inside of what every network has
//! to allow: UDP on the port of HTTP/3, or a web socket on the ports of web sites, which any web server can pass on
//! to the relay. What's inside stays the same encrypted connection, so nobody in between has to be trusted, and the
//! certificate out here means nothing.
use crate::{net, RELAY_PORT, RELAY_SESSIONS};
use anyhow::{bail, Result};
use std::{collections::HashMap, net::{Ipv4Addr, SocketAddr}, sync::{Arc, Mutex}, time::{Duration, Instant}};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    sync::{mpsc, Semaphore},
    task::AbortHandle,
};

pub const PATH: &str = "/voidconnect";
/// First byte of every packet on the shared UDP port.
const MARK: u8 = 0x56;
/// Rather lose a packet than let it wait in a long queue.
const WAITING: usize = 192;
const BIGGEST: usize = 2048;

fn allowed(port: u16) -> bool { port == RELAY_PORT || RELAY_SESSIONS.contains(&port) }
fn any() -> SocketAddr { SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0) }
fn local(port: u16) -> SocketAddr { SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port) }

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum By { Udp, Tls, Web }

/// The client's end. Every port of the relay gets a port on this machine that stands for it.
pub struct Tunnel { out: mpsc::Sender<(u16, Vec<u8>)>, doors: Arc<Mutex<HashMap<u16, (Arc<UdpSocket>, Option<SocketAddr>)>>>, tasks: Arc<Mutex<Vec<AbortHandle>>> }
impl Drop for Tunnel { fn drop(&mut self) { for t in self.tasks.lock().unwrap().drain(..) { t.abort() } } }
impl Tunnel {
    pub async fn open(by: By, relay: SocketAddr, host: &str) -> Result<Self> {
        let (out, mut waiting) = mpsc::channel::<(u16, Vec<u8>)>(WAITING);
        let doors: Arc<Mutex<HashMap<u16, (Arc<UdpSocket>, Option<SocketAddr>)>>> = Default::default();
        let d = doors.clone();
        let deliver = move |port: u16, data: &[u8]| {
            let to = d.lock().unwrap().get(&port).and_then(|(s, a)| a.map(|a| (s.clone(), a)));
            if let Some((s, a)) = to { let _ = s.try_send_to(data, a); }
        };
        let task = match by {
            By::Udp => {
                let s = net::roomy(any())?;
                let s = UdpSocket::from_std(s)?;
                s.connect(relay).await?;
                tokio::spawn(async move {
                    let mut b = vec![0u8; 65536];
                    loop {
                        tokio::select! {
                            m = waiting.recv() => { let Some((port, data)) = m else { return }; let _ = s.send(&wrap(port, &data)).await; }
                            r = s.recv(&mut b) => match r { Ok(n) => if let Some((p, d)) = unwrap(&b[..n]) { deliver(p, d) }, Err(_) => tokio::time::sleep(Duration::from_millis(5)).await },
                        }
                    }
                })
            }
            By::Tls | By::Web => {
                let t = tokio::time::timeout(Duration::from_secs(6), TcpStream::connect(relay)).await??;
                t.set_nodelay(true)?;
                let host = host.to_string();
                let s: Box<dyn Both> = if by == By::Tls {
                    let name = host.clone().try_into().unwrap_or(rustls::pki_types::ServerName::IpAddress(relay.ip().into()));
                    Box::new(tokio::time::timeout(Duration::from_secs(6), tokio_rustls::TlsConnector::from(net::outer_client()?).connect(name, t)).await??)
                } else { Box::new(t) };
                let mut s = s;
                tokio::time::timeout(Duration::from_secs(6), knock(&mut s, &host)).await??;
                let (mut r, mut w) = tokio::io::split(s);
                let reader = tokio::spawn(async move { let mut b = vec![]; while let Ok(Some((p, d))) = read_frame(&mut r, &mut b).await { deliver(p, d) } });
                let stop = reader.abort_handle();
                tokio::spawn(async move {
                    let mut b = vec![];
                    while let Some((port, data)) = waiting.recv().await {
                        frame(&mut b, port, &data, true);
                        // What waits already goes along in one piece.
                        while b.len() < 16_000 { match waiting.try_recv() { Ok((p, d)) => frame(&mut b, p, &d, true), Err(_) => break } }
                        if w.write_all(&b).await.is_err() || w.flush().await.is_err() { break }
                        b.clear();
                    }
                    stop.abort();
                })
            }
        };
        Ok(Self { out, doors, tasks: Arc::new(Mutex::new(vec![task.abort_handle()])) })
    }
    /// Where to send on this machine to get to that port of the relay.
    pub async fn door(&self, port: u16) -> Result<SocketAddr> {
        if let Some((s, _)) = self.doors.lock().unwrap().get(&port) { return Ok(s.local_addr()?) }
        let s = Arc::new(UdpSocket::from_std(net::roomy(local(0))?)?);
        let at = s.local_addr()?;
        self.doors.lock().unwrap().insert(port, (s.clone(), None));
        let (out, doors) = (self.out.clone(), Arc::downgrade(&self.doors));
        let t = tokio::spawn(async move {
            let (mut b, mut last) = (vec![0u8; 65536], Instant::now());
            loop {
                match tokio::time::timeout(Duration::from_secs(20), s.recv_from(&mut b)).await {
                    Ok(Ok((n, from))) => {
                        last = Instant::now();
                        let Some(d) = doors.upgrade() else { return };
                        if let Some(x) = d.lock().unwrap().get_mut(&port) { x.1 = Some(from) }
                        let _ = out.try_send((port, b[..n].to_vec()));
                    }
                    Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(5)).await,
                    Err(_) => if port != RELAY_PORT && last.elapsed() > Duration::from_secs(60) { if let Some(d) = doors.upgrade() { d.lock().unwrap().remove(&port); } return }
                }
            }
        });
        let mut all = self.tasks.lock().unwrap();
        all.retain(|t| !t.is_finished());
        all.push(t.abort_handle());
        Ok(at)
    }
}
trait Both: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Both for T {}

fn wrap(port: u16, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(data.len() + 3);
    b.push(MARK);
    b.extend_from_slice(&port.to_be_bytes());
    b.extend_from_slice(data);
    b
}
fn unwrap(b: &[u8]) -> Option<(u16, &[u8])> { (b.len() > 3 && b[0] == MARK).then(|| (u16::from_be_bytes([b[1], b[2]]), &b[3..])) }

// ---------- Web socket, as little of it as is needed

fn frame(b: &mut Vec<u8>, port: u16, data: &[u8], masked: bool) {
    let n = data.len() + 2;
    b.push(0x82);
    let m = if masked { 0x80 } else { 0 };
    if n < 126 { b.push(m | n as u8) } else { b.push(m | 126); b.extend_from_slice(&(n as u16).to_be_bytes()) }
    // Clients have to mask. With zeros it changes nothing, and there's nothing to hide in encrypted packets.
    if masked { b.extend_from_slice(&[0; 4]) }
    b.extend_from_slice(&port.to_be_bytes());
    b.extend_from_slice(data);
}
async fn read_frame<'a>(r: &mut (impl AsyncRead + Unpin), b: &'a mut Vec<u8>) -> Result<Option<(u16, &'a [u8])>> {
    loop {
        let (a, l) = (r.read_u8().await?, r.read_u8().await?);
        let n = match l & 0x7f { 126 => r.read_u16().await? as usize, 127 => bail!("too big"), n => n as usize };
        let mask = if l & 0x80 != 0 { let mut m = [0u8; 4]; r.read_exact(&mut m).await?; m } else { [0; 4] };
        if n > BIGGEST { bail!("too big") }
        b.resize(n, 0);
        r.read_exact(b).await?;
        if mask != [0; 4] { for (i, x) in b.iter_mut().enumerate() { *x ^= mask[i % 4] } }
        match a & 15 { 8 => return Ok(None), 2 if n >= 2 => break, _ => {} }
    }
    Ok(Some((u16::from_be_bytes([b[0], b[1]]), &b[2..])))
}
fn base64(d: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    d.chunks(3).flat_map(|c| {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        (0..4).map(move |i| if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' })
    }).collect()
}
fn accept_of(key: &str) -> String {
    base64(ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()).as_ref())
}
/// Up to the empty line, byte by byte so that nothing after it is lost.
async fn head(s: &mut (impl AsyncRead + Unpin)) -> Result<String> {
    let mut b = vec![];
    while !b.ends_with(b"\r\n\r\n") { if b.len() > 8192 { bail!("odd answer") } b.push(s.read_u8().await?); }
    Ok(String::from_utf8_lossy(&b).into())
}
fn field<'a>(h: &'a str, name: &str) -> Option<&'a str> { h.lines().skip(1).find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())) }
async fn knock(s: &mut (impl AsyncRead + AsyncWrite + Unpin), host: &str) -> Result<()> {
    let key = base64(&rand::random::<[u8; 16]>());
    s.write_all(format!("GET {PATH} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await?;
    s.flush().await?;
    let h = head(s).await?;
    // Sign-in pages of public networks answer everything. Only the relay knows this.
    if !h.starts_with("HTTP/1.1 101") || field(&h, "sec-websocket-accept") != Some(accept_of(&key).as_str()) { bail!("no relay there") }
    Ok(())
}

// ---------- The relay's end

/// Passes on to this machine's own relay ports, and only to those.
struct Flow { sock: Arc<UdpSocket>, task: AbortHandle, last: Arc<Mutex<Instant>> }
impl Drop for Flow { fn drop(&mut self) { self.task.abort() } }
async fn flow<F: std::future::Future<Output = bool> + Send>(port: u16, back: impl Fn(Vec<u8>) -> F + Send + 'static) -> Result<Flow> {
    let sock = UdpSocket::from_std(net::roomy(local(0))?)?;
    sock.connect(local(port)).await?;
    let (sock, last) = (Arc::new(sock), Arc::new(Mutex::new(Instant::now())));
    let (s, l) = (sock.clone(), last.clone());
    let task = tokio::spawn(async move {
        let mut b = vec![0u8; 65536];
        loop {
            match s.recv(&mut b).await {
                Ok(n) => { *l.lock().unwrap() = Instant::now(); if !back(b[..n].to_vec()).await { return } }
                Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    }).abort_handle();
    Ok(Flow { sock, task, last })
}
pub async fn serve_udp(sock: std::net::UdpSocket) -> Result<()> {
    let sock = Arc::new(UdpSocket::from_std(sock)?);
    let mut flows: HashMap<(SocketAddr, u16), Flow> = HashMap::new();
    let (mut b, mut swept) = (vec![0u8; 65536], Instant::now());
    loop {
        if swept.elapsed() > Duration::from_secs(10) { swept = Instant::now(); flows.retain(|_, f| f.last.lock().unwrap().elapsed() < Duration::from_secs(45)); }
        let Ok((n, from)) = sock.recv_from(&mut b).await else { tokio::time::sleep(Duration::from_millis(5)).await; continue };
        let Some((port, data)) = unwrap(&b[..n]).filter(|(p, _)| allowed(*p)) else { continue };
        if !flows.contains_key(&(from, port)) {
            if flows.len() >= 2000 { continue }
            let s = sock.clone();
            let Ok(f) = flow(port, move |d| { let s = s.clone(); async move { let _ = s.send_to(&wrap(port, &d), from).await; true } }).await else { continue };
            flows.insert((from, port), f);
        }
        let f = &flows[&(from, port)];
        *f.last.lock().unwrap() = Instant::now();
        let _ = f.sock.send(data).await;
    }
}
/// Takes both, plain and TLS, so it can stand behind a web server or on its own.
pub async fn serve_tcp(l: std::net::TcpListener, id: &net::Identity) -> Result<()> {
    l.set_nonblocking(true)?;
    let l = tokio::net::TcpListener::from_std(l)?;
    let tls = tokio_rustls::TlsAcceptor::from(net::outer_server(id)?);
    let doors = Arc::new(Semaphore::new(400));
    loop {
        let Ok((s, _)) = l.accept().await else { tokio::time::sleep(Duration::from_millis(50)).await; continue };
        let Ok(door) = doors.clone().try_acquire_owned() else { continue };
        let tls = tls.clone();
        tokio::spawn(async move {
            let _door = door;
            let _ = s.set_nodelay(true);
            let mut first = [0u8; 1];
            let s: Option<Box<dyn Both>> = tokio::time::timeout(Duration::from_secs(8), async {
                s.peek(&mut first).await.ok()?;
                let mut s: Box<dyn Both> = if first[0] == 22 { Box::new(tls.accept(s).await.ok()?) } else { Box::new(s) };
                welcome(&mut s).await.ok()?;
                Some(s)
            }).await.ok().flatten();
            if let Some(s) = s { let _ = carry(s).await; }
        });
    }
}
async fn welcome(s: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<()> {
    let h = head(s).await?;
    match field(&h, "sec-websocket-key") {
        Some(k) if h.starts_with(&format!("GET {PATH} ")) => s.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_of(k)).as_bytes()).await?,
        // For looking with a browser whether the way here works.
        _ => { s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 28\r\nConnection: close\r\n\r\nThe VoidConnect relay is on.").await?; s.flush().await?; let _ = s.shutdown().await; bail!("only looking") }
    }
    s.flush().await?;
    Ok(())
}
async fn carry(s: Box<dyn Both>) -> Result<()> {
    let (mut r, mut w) = tokio::io::split(s);
    let (back, mut waiting) = mpsc::channel::<(u16, Vec<u8>)>(WAITING);
    let write = async move {
        let mut b = vec![];
        while let Some((p, d)) = waiting.recv().await {
            frame(&mut b, p, &d, false);
            while b.len() < 16_000 { match waiting.try_recv() { Ok((p, d)) => frame(&mut b, p, &d, false), Err(_) => break } }
            w.write_all(&b).await?;
            w.flush().await?;
            b.clear();
        }
        anyhow::Ok(())
    };
    let read = async move {
        let (mut flows, mut b): (HashMap<u16, Flow>, _) = (HashMap::new(), vec![]);
        // Everyone in here says something every few seconds.
        while let Some((port, data)) = tokio::time::timeout(Duration::from_secs(45), read_frame(&mut r, &mut b)).await?? {
            if !allowed(port) { continue }
            if !flows.contains_key(&port) {
                flows.retain(|_, f| f.last.lock().unwrap().elapsed() < Duration::from_secs(45));
                if flows.len() >= 64 { continue }
                let t = back.clone();
                flows.insert(port, flow(port, move |d| { let gone = t.is_closed(); let _ = t.try_send((port, d)); async move { !gone } }).await?);
            }
            let f = &flows[&port];
            *f.last.lock().unwrap() = Instant::now();
            let _ = f.sock.send(data).await;
        }
        anyhow::Ok(())
    };
    tokio::select! { x = write => x, x = read => x }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn web_socket() {
        // The example from the standard.
        assert_eq!(accept_of("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!([base64(b"a"), base64(b"ab"), base64(b"abc")], ["YQ==", "YWI=", "YWJj"]);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            for n in [0usize, 1, 100, 123, 124, 125, 1452] { for masked in [true, false] {
                let (data, mut b, mut o) = (vec![7u8; n], vec![0x89, 0], vec![]);
                frame(&mut b, 47801, &data, masked);
                let mut r = &b[..];
                assert_eq!(read_frame(&mut r, &mut o).await.unwrap(), Some((47801, &data[..])));
            } }
        });
        assert!(allowed(47801) && allowed(48009) && !allowed(22) && !allowed(48010));
    }
}
