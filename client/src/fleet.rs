//! One connection for every server someone chose to connect to, renewed until they close it. Nothing connects by itself.
use crate::{clip::Job, keep::{Keep, Server}};
use anyhow::{anyhow, bail, Result};
use serde_json::json;
use std::{collections::{HashMap, HashSet}, sync::{Arc, Mutex}, time::{Duration, Instant}};
use tauri::{ipc::{Channel, InvokeResponseBody}, AppHandle, Emitter};
use tokio::{sync::{mpsc, Notify, Semaphore}, task::JoinHandle};
use vc_proto::{net::*, pair, route::*, *};

pub type Eye = Channel<InvokeResponseBody>;
#[derive(Default)]
struct Live {
    conn: Option<quinn::Connection>,
    tell: Option<mpsc::UnboundedSender<ClientMsg>>,
    /// What the window wants to see, so it's asked for again after a break.
    wish: Option<VideoWish>,
    eye: Option<Eye>,
    said: HashMap<&'static str, serde_json::Value>,
    /// Whether its version can share more than text. None until it's clear.
    clips: Option<bool>,
}
struct Link { live: Arc<Mutex<Live>>, hurry: Arc<Notify>, task: JoinHandle<()> }
pub struct Fleet {
    pub app: AppHandle,
    pub keep: Arc<Keep>,
    node: Node,
    relay: RelayLink,
    links: Mutex<HashMap<String, Link>>,
    chosen: Mutex<HashSet<String>>,
    doors: Semaphore,
    /// The server in front, the only one that gets this computer's clipboard.
    pub front: Mutex<Option<String>>,
    clips: std::sync::mpsc::Sender<Job>,
}
impl Fleet {
    pub fn new(app: AppHandle, keep: Arc<Keep>, clips: std::sync::mpsc::Sender<Job>) -> Result<Arc<Self>> {
        let node = Node::new(&keep.identity, "0.0.0.0:0".parse()?, false)?;
        Ok(Arc::new(Self { app, keep, node, relay: Default::default(), links: Default::default(), chosen: Default::default(), doors: Semaphore::new(12), front: Default::default(), clips }))
    }
    pub fn connect(self: &Arc<Self>, id: &str) -> Result<()> {
        if self.keep.server(id).is_none() { bail!("That server isn’t in the list.") }
        self.chosen.lock().unwrap().insert(id.into());
        self.sync();
        Ok(())
    }
    pub fn disconnect(self: &Arc<Self>, id: &str) { self.chosen.lock().unwrap().remove(id); self.sync(); }
    /// Starts what was chosen and ends the rest.
    fn sync(self: &Arc<Self>) {
        let want = self.chosen.lock().unwrap().clone();
        let mut l = self.links.lock().unwrap();
        l.retain(|id, k| { let stay = want.contains(id); if !stay { k.task.abort(); if let Some(c) = &k.live.lock().unwrap().conn { c.close(0u32.into(), b"") } } stay });
        for id in want {
            if l.contains_key(&id) { continue }
            let (live, hurry) = (Arc::new(Mutex::new(Live::default())), Arc::new(Notify::new()));
            let task = tokio::spawn(self.clone().hold(id.clone(), live.clone(), hurry.clone()));
            l.insert(id, Link { live, hurry, task });
        }
    }
    /// Tries everything that's offline again at once, after a change of settings or when the laptop wakes up.
    pub fn hurry(&self, id: Option<&str>) { for (k, l) in self.links.lock().unwrap().iter() { if id.is_none_or(|i| i == k) { l.hurry.notify_one() } } }
    fn live(&self, id: &str) -> Result<Arc<Mutex<Live>>> { self.links.lock().unwrap().get(id).map(|l| l.live.clone()).ok_or_else(|| anyhow!("You aren’t connected to that server.")) }
    pub fn clip(&self, j: Job) { let _ = self.clips.send(j); }
    pub fn clip_says(&self, id: &str, what: serde_json::Value) { let _ = self.app.emit("vc", json!({ "id": id, "kind": "clip", "is": what })); }
    pub fn can_clip(&self, id: &str) -> Option<bool> { self.live(id).ok()?.lock().unwrap().clips }
    pub fn conn(&self, id: &str) -> Result<quinn::Connection> { self.live(id)?.lock().unwrap().conn.clone().ok_or_else(|| anyhow!("The server is offline.")) }
    fn say(&self, live: &Mutex<Live>, id: &str, kind: &'static str, what: serde_json::Value) {
        if matches!(kind, "state" | "stats" | "displays" | "info") { live.lock().unwrap().said.insert(kind, what.clone()); }
        let _ = self.app.emit("vc", json!({ "id": id, "kind": kind, "is": what }));
    }
    /// Everything last heard, for a window that has just loaded.
    pub fn said(&self) -> HashMap<String, HashMap<&'static str, serde_json::Value>> {
        self.links.lock().unwrap().iter().map(|(k, l)| (k.clone(), l.live.lock().unwrap().said.clone())).collect()
    }

    async fn hold(self: Arc<Self>, id: String, live: Arc<Mutex<Live>>, hurry: Arc<Notify>) {
        let mut wait = 1.0f32;
        loop {
            let Some(s) = self.keep.server(&id) else { return };
            self.say(&live, &id, "state", json!({ "is": "connecting" }));
            let r = { let _d = self.doors.acquire().await; self.reach(&s.addr, &s.ident).await };
            let e = match r {
                Ok((conn, way)) if peer_fingerprint(&conn).as_deref() == Some(&s.fingerprint) => {
                    let t = Instant::now();
                    let e = self.talk(&s, &conn, way, &live).await.err().unwrap_or_else(|| anyhow!("The connection ended."));
                    let unpaired = matches!(conn.close_reason(), Some(quinn::ConnectionError::ApplicationClosed(c)) if c.error_code == 2u32.into());
                    conn.close(0u32.into(), b"");
                    { let mut l = live.lock().unwrap(); l.conn = None; l.tell = None; l.clips = None; }
                    if t.elapsed() > Duration::from_secs(10) { wait = 1.0 }
                    if unpaired { wait = 60.0; anyhow!("The password has changed. Enter the new one.") } else { e }
                }
                Ok((conn, _)) => { conn.close(0u32.into(), b""); wait = 60.0; anyhow!("Another computer answers there, its key doesn’t match. Pair it again if it was set up anew.") }
                Err(e) => e,
            };
            self.say(&live, &id, "state", json!({ "is": "offline", "why": e.to_string() }));
            // Slightly different for everyone, so fifty servers don't knock at the relay together.
            let mix = 0.8 + (id.bytes().map(|b| b as u32).sum::<u32>() % 40) as f32 / 100.0;
            tokio::select! { _ = tokio::time::sleep(Duration::from_secs_f32(wait * mix)) => wait = (wait * 1.7).min(45.0), _ = hurry.notified() => wait = 1.0 }
        }
    }
    /// By address first if there is one, otherwise with the relay's help.
    /// Also says which way it is, as that explains most of the delay.
    async fn reach(&self, addr: &str, ident: &str) -> Result<(quinn::Connection, String)> {
        let mut last = anyhow!("There is neither an address nor a relay for it.");
        if !addr.is_empty() {
            match async { self.node.dial(resolve(addr, DEFAULT_PORT).await?, Duration::from_secs(4)).await }.await { Ok(c) => return Ok((c, "direct".into())), Err(e) => last = e }
        }
        let s = self.keep.settings();
        if ident.is_empty() || s.relay.is_empty() { return Err(last) }
        let r = self.relay.get(&self.node, &s.relay, &s.relay_key).await?;
        let (c, direct) = reach(&self.node, &r, ident).await?;
        Ok((c, if direct { "direct".into() } else if r.by.ends_with("47801") && r.by.starts_with("UDP") { "via relay".into() } else { format!("via relay, {}", r.by) }))
    }
    async fn talk(self: &Arc<Self>, s: &Server, conn: &quinn::Connection, way: String, live: &Arc<Mutex<Live>>) -> Result<()> {
        let id = &s.id;
        let (mut w, mut r) = conn.open_bi().await?;
        w.set_priority(10)?;
        send(&mut w, &Open::Control { name: self.keep.settings().device, version: update::version() }).await?;
        let ServerMsg::Welcome(info) = tokio::time::timeout(Duration::from_secs(8), recv(&mut r)).await?? else { bail!("It gave an odd answer.") };
        let (tell, mut told) = mpsc::unbounded_channel();
        {
            let mut l = live.lock().unwrap();
            l.conn = Some(conn.clone());
            if l.wish.is_some() { let _ = tell.send(ClientMsg::Video(l.wish)); }
            l.tell = Some(tell);
        }
        if info.macs != s.macs || info.os != s.os { let _ = self.keep.change(|d| if let Some(x) = d.servers.iter_mut().find(|x| x.id == *id) { x.macs = info.macs.clone(); x.os = info.os.clone(); }); }
        self.say(live, id, "info", serde_json::to_value(&info)?);
        self.say(live, id, "state", json!({ "is": "online", "way": way, "ms": conn.rtt().as_millis() as u64 }));
        let write = async { while let Some(m) = told.recv().await { send(&mut w, &m).await? } anyhow::Ok(()) };
        let read = async {
            loop {
                match recv(&mut r).await? {
                    ServerMsg::Welcome(_) => {}
                    ServerMsg::Displays(d) => self.say(live, id, "displays", serde_json::to_value(d)?),
                    ServerMsg::Stats { cpu, mem_used, mem_total, uptime, user } => self.say(live, id, "stats", json!({ "cpu": cpu, "memUsed": mem_used, "memTotal": mem_total, "uptime": uptime, "user": user })),
                    ServerMsg::Cursor { w, h, hot_x, hot_y, rgba } => if rgba.len() == w as usize * h as usize * 4 { self.say(live, id, "cursor", json!({ "w": w, "h": h, "x": hot_x, "y": hot_y, "rgba": rgba })) },
                    ServerMsg::CursorHidden => self.say(live, id, "cursor", json!(null)),
                    ServerMsg::Encoder(n) => self.say(live, id, "encoder", json!(n)),
                    ServerMsg::Notice(n) => self.say(live, id, "notice", json!(n)),
                    ServerMsg::Clipboard(t) => self.clip(Job::Text(id.clone(), t)),
                }
            }
            #[allow(unreachable_code)]
            anyhow::Ok(())
        };
        let watch = async {
            let mut v = conn.accept_uni().await?;
            loop {
                let mut h = [0u8; FrameHead::SIZE];
                v.read_exact(&mut h).await?;
                let head = FrameHead::from_bytes(&h);
                if head.len > 32 << 20 { bail!("a picture is too big") }
                let mut b = vec![0u8; FrameHead::SIZE + head.len as usize];
                b[..FrameHead::SIZE].copy_from_slice(&h);
                v.read_exact(&mut b[FrameHead::SIZE..]).await?;
                let eye = live.lock().unwrap().eye.clone();
                if let Some(e) = eye { let _ = e.send(InvokeResponseBody::Raw(b)); }
            }
            #[allow(unreachable_code)]
            anyhow::Ok(())
        };
        // Older versions end this stream right away, and then it's only text.
        let clips = async {
            let e: Result<()> = async {
                let (mut w, mut r) = conn.open_bi().await?;
                send(&mut w, &Open::Clips).await?;
                loop {
                    match recv(&mut r).await? {
                        ClipSay::Hello => live.lock().unwrap().clips = Some(true),
                        ClipSay::Offer { n, clip } => self.clip(Job::Offer(id.clone(), n, clip)),
                    }
                }
            }.await;
            if e.is_err() { live.lock().unwrap().clips = Some(false); }
            std::future::pending::<Result<()>>().await
        };
        let pulse = async {
            let mut before = conn.stats().udp_rx.bytes;
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let now = conn.stats().udp_rx.bytes;
                self.say(live, id, "state", json!({ "is": "online", "way": way, "ms": conn.rtt().as_millis() as u64, "rate": (now - before) / 2 }));
                before = now;
            }
            #[allow(unreachable_code)]
            anyhow::Ok(())
        };
        tokio::select! { x = write => x, x = read => x, x = watch => x, x = pulse => x, x = clips => x }
    }

    pub fn tell(&self, id: &str, m: ClientMsg) -> Result<()> {
        self.live(id)?.lock().unwrap().tell.as_ref().and_then(|t| t.send(m).ok()).ok_or_else(|| anyhow!("The server is offline."))
    }
    pub fn look(&self, id: &str, eye: Eye) -> Result<()> { self.live(id)?.lock().unwrap().eye = Some(eye); Ok(()) }
    pub fn wish(&self, id: &str, w: Option<VideoWish>) -> Result<()> {
        let l = self.live(id)?;
        let mut l = l.lock().unwrap();
        l.wish = w;
        if let Some(t) = &l.tell { let _ = t.send(ClientMsg::Video(w)); }
        Ok(())
    }
    /// Asks the ones that are awake in the same group, as only they are in the sleeping server's network.
    pub fn wake(&self, id: &str) -> Result<usize> {
        let s = self.keep.server(id).ok_or_else(|| anyhow!("That server isn’t in the list."))?;
        if s.macs.is_empty() { bail!("It has to have been online once before it can be woken.") }
        let near: Vec<String> = self.keep.data.lock().unwrap().servers.iter().filter(|o| o.group == s.group && o.id != s.id).map(|o| o.id.clone()).collect();
        let n = near.iter().filter(|o| s.macs.iter().all(|m| self.tell(o, ClientMsg::Wake(m.clone())).is_ok())).count();
        if n == 0 { bail!("Waking needs a connection to another server of the same group in the same network.") }
        Ok(n)
    }

    /// IDs that are signed in at the relay, to show who could be connected to. None without a relay.
    pub async fn present(&self) -> Result<Option<Vec<String>>> {
        let s = self.keep.settings();
        if s.relay.is_empty() { return Ok(None) }
        let RelaySay::List(l) = self.relay.get(&self.node, &s.relay, &s.relay_key).await?.ask(&RelayAsk::List).await? else { bail!("The relay gave an odd answer.") };
        Ok(Some(l.into_iter().map(|x| x.id).collect()))
    }
    /// `at` is an ID or an address.
    pub async fn pair(self: &Arc<Self>, at: &str, code: &str, name: &str, group: &str) -> Result<Server> {
        if code.trim().is_empty() { bail!("The password is missing.") }
        let ident = as_id(at);
        let (conn, _) = match &ident {
            Some(i) => { if self.keep.settings().relay.is_empty() { bail!("An ID needs a relay. Set one up in the settings, or enter an address.") } self.reach("", i).await? }
            None => self.reach(at, "").await?,
        };
        let r = async {
            let fp = peer_fingerprint(&conn).ok_or_else(|| anyhow!("It shows no certificate."))?;
            // The ID comes from the certificate, so nobody else can answer for it.
            if ident.as_ref().is_some_and(|i| *i != short_id(&fp)) { bail!("Another computer answers for this ID.") }
            let (mut w, mut r) = conn.open_bi().await?;
            let (typed, me) = (code.to_string(), fp.clone());
            let keys = tokio::task::spawn_blocking(move || pair::keys_of(&typed, &me)).await?;
            let proofs = keys.iter().map(|k| pair::prove_key(&conn, k, b"client")).collect::<Result<_>>()?;
            send(&mut w, &Open::Pair { name: self.keep.settings().device, proofs }).await?;
            match tokio::time::timeout(Duration::from_secs(10), recv(&mut r)).await?? {
                // Without this proof it could be anyone who took the code and said yes.
                Reply::Paired { proof, info } if keys.iter().any(|k| pair::check_key(&conn, k, b"receiver", &proof)) => Ok((fp, info)),
                Reply::Error(e) => bail!(e),
                _ => bail!("This isn’t the server the password belongs to."),
            }
        }.await;
        conn.close(0u32.into(), b"");
        let (fp, info): (String, HostInfo) = r?;
        let s = Server {
            id: fp[..16].into(), name: if name.trim().is_empty() { info.host } else { name.trim().into() }, group: group.trim().into(), ident: short_id(&fp),
            addr: if ident.is_some() { String::new() } else { at.trim().into() }, fingerprint: fp, macs: info.macs, os: info.os, quality: "auto".into(), ..Default::default()
        };
        self.keep.change(|d| { match d.servers.iter_mut().find(|x| x.id == s.id) { Some(x) => { x.fingerprint = s.fingerprint.clone(); if !s.addr.is_empty() { x.addr = s.addr.clone() } } None => d.servers.push(s.clone()) } })?;
        Ok(s)
    }

    /// Asks a server something, over its connection if there is one and otherwise only for this.
    pub async fn ask(&self, id: &str, q: Open, wait: Duration) -> Result<Reply> {
        let open = self.conn(id).ok();
        let conn = match &open {
            Some(c) => c.clone(),
            None => {
                let s = self.keep.server(id).ok_or_else(|| anyhow!("That server isn’t in the list."))?;
                let (c, _) = self.reach(&s.addr, &s.ident).await?;
                if peer_fingerprint(&c).as_deref() != Some(&s.fingerprint) { c.close(0u32.into(), b""); bail!("Another computer answers there, its key doesn’t match.") }
                c
            }
        };
        let r = async {
            let (mut w, mut r) = conn.open_bi().await?;
            send(&mut w, &q).await?;
            match tokio::time::timeout(wait, recv(&mut r)).await {
                Ok(Ok(Reply::Error(e))) => bail!(e),
                Ok(Ok(x)) => Ok(x),
                _ if matches!(conn.close_reason(), Some(quinn::ConnectionError::ApplicationClosed(c)) if c.error_code == 2u32.into()) => bail!("Its password has changed, or its version is too old for this. Then run the new server setup there once."),
                Err(_) => bail!("It doesn’t answer."),
                _ => bail!("Its version is too old for this. Run the new server setup there once."),
            }
        }.await;
        if open.is_none() { conn.close(0u32.into(), b"") }
        r
    }

    pub async fn list(&self, id: &str, path: String) -> Result<Reply> {
        let (mut w, mut r) = self.conn(id)?.open_bi().await?;
        send(&mut w, &Open::List { path }).await?;
        match recv(&mut r).await? { Reply::Error(e) => bail!(e), x => Ok(x) }
    }
    fn progress(&self, id: &str, t: u32, name: &str, done: u64, all: u64) { let _ = self.app.emit("vc", json!({ "id": id, "kind": "transfer", "is": { "t": t, "name": name, "done": done, "all": all } })); }
    pub async fn download(&self, id: &str, path: String, to: std::path::PathBuf, t: u32) -> Result<String> {
        let name = names::clean(&path).ok_or_else(|| anyhow!("Windows doesn’t allow that file name."))?;
        let (mut w, mut r) = self.conn(id)?.open_bi().await?;
        send(&mut w, &Open::Download { path }).await?;
        let size = match recv(&mut r).await? { Reply::File { size } => size, Reply::Error(e) => bail!(e), _ => bail!("It gave an odd answer.") };
        let (f, p) = names::create_free(&to, &name)?;
        let mut f = tokio::fs::File::from_std(f);
        let r = self.pump(&mut r, &mut f, size, |d| self.progress(id, t, &name, d, size)).await;
        drop(f);
        if let Err(e) = r { let _ = std::fs::remove_file(&p); return Err(e) }
        Ok(p.to_string_lossy().into())
    }
    pub async fn upload(&self, id: &str, from: std::path::PathBuf, dir: String, t: u32) -> Result<String> {
        let mut f = tokio::fs::File::open(&from).await?;
        let m = f.metadata().await?;
        let name = from.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !m.is_file() { bail!("{name} is a folder. Pack it into one file first.") }
        let (mut w, mut r) = self.conn(id)?.open_bi().await?;
        w.set_priority(-5)?;
        send(&mut w, &Open::Upload { dir, name: name.clone(), size: m.len() }).await?;
        let sent = self.pump(&mut f, &mut w, m.len(), |d| self.progress(id, t, &name, d, m.len())).await;
        if sent.is_ok() { w.finish()?; }
        match tokio::time::timeout(Duration::from_secs(60), recv(&mut r)).await? { Ok(Reply::Saved { path }) => Ok(path), Ok(Reply::Error(e)) => bail!(e), _ => { sent?; bail!("The upload broke off.") } }
    }
    async fn pump(&self, r: &mut (impl tokio::io::AsyncRead + Unpin), w: &mut (impl tokio::io::AsyncWrite + Unpin), size: u64, tell: impl Fn(u64)) -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut b, mut done, mut said) = (vec![0u8; 256 * 1024], 0u64, Instant::now());
        tell(0);
        while done < size {
            let most = b.len().min((size - done) as usize);
            let n = r.read(&mut b[..most]).await?;
            if n == 0 { bail!("The transfer broke off.") }
            w.write_all(&b[..n]).await?;
            done += n as u64;
            if said.elapsed() > Duration::from_millis(150) { tell(done); said = Instant::now(); }
        }
        w.flush().await?;
        tell(size);
        Ok(())
    }
}
