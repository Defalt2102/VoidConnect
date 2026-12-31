//! Shares this computer's clipboard with the server in front, and only with that one.
use crate::fleet::Fleet;
use anyhow::{anyhow, bail, Result};
use serde_json::json;
use std::{collections::{HashMap, HashSet}, path::PathBuf, sync::{mpsc, Arc, Mutex}, time::{Duration, Instant}};
use tokio::task::JoinHandle;
use vc_clip::{self as board, Found, Kind, Source, MAX_PICTURE};
use vc_proto::{recv, send, Clip, ClientMsg, ClipItem, Open, Reply};
use windows::Win32::{System::Threading::GetCurrentProcessId, UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId}};

/// More than this asks first, as it could take long or use up a mobile plan.
const BY_ITSELF: u64 = 100 << 20;

/// Always with the ID of the server it's about.
pub enum Job {
    Text(String, String),
    Offer(String, u64, Clip),
    /// Picture or files that have arrived, if the clipboard is still like it was when they were asked for.
    Arrived(String, Found, u32, Option<Folder>),
    /// Someone wants the big ones too, or doesn't.
    Go(String),
    Stop(String),
}
/// Gone again if what's in it doesn't get into the clipboard.
pub struct Folder(Option<PathBuf>);
impl Drop for Folder { fn drop(&mut self) { if let Some(p) = &self.0 { let _ = std::fs::remove_dir_all(p); } } }
enum Big { Get(u64, Clip), Put(u32) }
type Marks = Arc<Mutex<HashMap<String, u64>>>;

fn in_front() -> bool { let mut p = 0; unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut p)); p == GetCurrentProcessId() } }
fn brief(items: &[ClipItem]) -> (usize, String) { (board::count(items), items.first().map(|i| i.path.clone()).unwrap_or_default()) }

/// Runs as long as the program. Windows only tells about the clipboard when asked.
pub fn carry(f: Arc<Fleet>, jobs: mpsc::Receiver<Job>) {
    let mut seq = board::seq();
    // Which state of this clipboard each server has got, and what went to or came from it last.
    let mut given: HashMap<String, u32> = HashMap::new();
    let last = Marks::default();
    let mut tasks: HashMap<String, JoinHandle<()>> = HashMap::new();
    let mut big: HashMap<String, Big> = HashMap::new();
    let mut told = HashSet::new();
    loop {
        let job = match jobs.recv_timeout(Duration::from_millis(100)) { Ok(j) => Some(j), Err(mpsc::RecvTimeoutError::Timeout) => None, Err(_) => return };
        let shared = f.keep.settings().clipboard;
        let front = f.front.lock().unwrap().clone();
        let is_front = |id: &String| shared && front.as_ref() == Some(id);
        match job {
            Some(Job::Text(id, t)) if is_front(&id) => {
                let t = Found::Text(t);
                if board::set(&t).is_ok() { last.lock().unwrap().insert(id.clone(), t.mark()); }
                seq = board::seq();
                given.insert(id, seq);
            }
            Some(Job::Offer(id, n, clip)) if is_front(&id) => {
                stop(&f, &mut tasks, &id);
                big.remove(&id);
                let size = match &clip { Clip::Picture { size } => *size, Clip::Files(l) => board::total(l).unwrap_or(u64::MAX) };
                if size > BY_ITSELF { ask(&f, &id, &clip, size, false); big.insert(id, Big::Get(n, clip)); }
                else { get(&f, &last, &mut tasks, id, n, clip, &mut seq, &mut given) }
            }
            Some(Job::Go(id)) => match big.remove(&id) {
                Some(Big::Get(n, clip)) => { stop(&f, &mut tasks, &id); get(&f, &last, &mut tasks, id, n, clip, &mut seq, &mut given) }
                Some(Big::Put(s)) if s == board::seq() => { stop(&f, &mut tasks, &id); put(&f, &last, &mut tasks, id, s, true) }
                _ => f.clip_says(&id, json!({ "is": "failed", "why": "Something else was copied meanwhile." })),
            },
            Some(Job::Stop(id)) => { big.remove(&id); stop(&f, &mut tasks, &id); }
            Some(Job::Arrived(id, found, began, dir)) => {
                if board::seq() == began {
                    match board::set(&found) {
                        Ok(()) => {
                            if let Some(mut d) = dir { d.0 = None }
                            last.lock().unwrap().insert(id.clone(), found.mark());
                            f.clip_says(&id, json!({ "is": "done", "up": false, "files": if let Found::Files(l) = &found { l.len() } else { 0 } }));
                        }
                        Err(e) => f.clip_says(&id, json!({ "is": "failed", "why": e.to_string() })),
                    }
                    seq = board::seq();
                    given.insert(id, seq);
                } else { f.clip_says(&id, json!({ "is": "gone" })) }
            }
            _ => {}
        }

        let now = board::seq();
        if now != seq {
            // Someone copied something here, so what was on its way is of no use any more.
            seq = now;
            for id in tasks.keys().cloned().collect::<Vec<_>>() { stop(&f, &mut tasks, &id) }
            for (id, _) in big.drain() { f.clip_says(&id, json!({ "is": "gone" })) }
        }
        tasks.retain(|_, t| !t.is_finished());
        let Some(id) = front.filter(|id| shared && given.get(id) != Some(&now)) else { continue };
        let can = f.can_clip(&id);
        match board::kind() {
            None => { given.insert(id, now); }
            Some(Kind::Text) => match board::read() {
                Ok(Some(t @ Found::Text(_))) => {
                    let new = !t.same_as(last.lock().unwrap().get(&id).copied());
                    let mark = t.mark();
                    let Found::Text(t) = t else { continue };
                    // Stays open for later while there is no connection.
                    if !new || f.tell(&id, ClientMsg::Clipboard(t)).is_ok() { last.lock().unwrap().insert(id.clone(), mark); given.insert(id, now); }
                }
                _ => { given.insert(id, now); }
            },
            // These wait until someone comes back to the server, so that copying things here doesn't send them anywhere.
            Some(_) if !in_front() => {}
            Some(k) => match can {
                Some(true) => { given.insert(id.clone(), now); stop(&f, &mut tasks, &id); big.remove(&id); put(&f, &last, &mut tasks, id.clone(), now, false); if k == Kind::Files { big.insert(id, Big::Put(now)); } }
                Some(false) => if told.insert(id.clone()) { f.clip_says(&id, json!({ "is": "failed", "why": "This server needs its update before pictures and files can be copied there." })) },
                None => {}
            },
        }
    }
}
fn stop(f: &Fleet, tasks: &mut HashMap<String, JoinHandle<()>>, id: &str) {
    if let Some(t) = tasks.remove(id) { if !t.is_finished() { t.abort(); f.clip_says(id, json!({ "is": "gone" })) } }
}
fn ask(f: &Fleet, id: &str, clip: &Clip, size: u64, up: bool) {
    let (files, name) = match clip { Clip::Files(l) => brief(l), _ => (0, String::new()) };
    f.clip_says(id, json!({ "is": "asks", "up": up, "files": files, "name": name, "all": size }));
}
/// Says every now and then how far it is.
fn meter(f: &Arc<Fleet>, id: &str, clip: &Clip, all: u64, up: bool) -> impl FnMut(u64) {
    let (f, id, (files, name)) = (f.clone(), id.to_string(), match clip { Clip::Files(l) => brief(l), _ => (0, String::new()) });
    let mut said = None::<Instant>;
    move |done| if said.is_none_or(|t| t.elapsed() > Duration::from_millis(150)) {
        said = Some(Instant::now());
        f.clip_says(&id, json!({ "is": "moving", "up": up, "files": files, "name": name, "done": done, "all": all }));
    }
}

#[allow(clippy::too_many_arguments)]
fn get(f: &Arc<Fleet>, last: &Marks, tasks: &mut HashMap<String, JoinHandle<()>>, id: String, n: u64, clip: Clip, seq: &mut u32, given: &mut HashMap<String, u32>) {
    let _ = board::clear();
    let began = board::seq();
    *seq = began;
    given.insert(id.clone(), began);
    last.lock().unwrap().remove(&id);
    let (f, key) = (f.clone(), id.clone());
    tasks.insert(key, tokio::spawn(async move {
        match fetch(&f, &id, n, clip).await {
            Ok((found, dir)) => f.clip(Job::Arrived(id, found, began, dir)),
            Err(e) => f.clip_says(&id, json!({ "is": "failed", "why": format!("{e:#}") })),
        }
    }));
}
async fn fetch(f: &Arc<Fleet>, id: &str, n: u64, clip: Clip) -> Result<(Found, Option<Folder>)> {
    let (mut w, mut r) = f.conn(id)?.open_bi().await?;
    send(&mut w, &Open::ClipGet { n }).await?;
    let size = match recv(&mut r).await? { Reply::File { size } => size, Reply::Error(e) => bail!(e), _ => bail!("It gave an odd answer.") };
    let mut tell = meter(f, id, &clip, size, false);
    tell(0);
    match clip {
        Clip::Picture { size: said } => {
            if size != said || size > MAX_PICTURE { bail!("That picture is too big.") }
            let mut b = vec![0; size as usize];
            r.read_exact(&mut b).await?;
            Ok((Found::Picture(b), None))
        }
        Clip::Files(items) => {
            if size != board::total(&items)? { bail!("The files changed meanwhile.") }
            let (dir, files, top) = tokio::task::spawn_blocking(move || -> Result<_> {
                let d = board::folder(&std::env::temp_dir())?;
                let dir = Folder(Some(d.clone()));
                let (files, top) = board::lay_out(&d, &items)?;
                Ok((dir, files, top))
            }).await??;
            board::take(files, &mut r, |p| async move { board::create(&p) }, tell).await?;
            Ok((Found::Files(top), Some(dir)))
        }
    }
}

fn put(f: &Arc<Fleet>, last: &Marks, tasks: &mut HashMap<String, JoinHandle<()>>, id: String, seq: u32, sure: bool) {
    let (f, last, key) = (f.clone(), last.clone(), id.clone());
    tasks.insert(key, tokio::spawn(async move {
        match deliver(&f, &last, &id, seq, sure).await {
            Ok(Some(files)) => f.clip_says(&id, json!({ "is": "done", "up": true, "files": files })),
            Ok(None) => {}
            Err(e) => f.clip_says(&id, json!({ "is": "failed", "why": format!("{e:#}") })),
        }
    }));
}
/// Number of files that are over there now, or none if there was nothing to do.
async fn deliver(f: &Arc<Fleet>, last: &Marks, id: &str, seq: u32, sure: bool) -> Result<Option<usize>> {
    let known = last.lock().unwrap().get(id).copied();
    let read = tokio::task::spawn_blocking(move || -> Result<Option<(u64, Vec<Source>, Vec<u8>)>> {
        let Some(found) = board::read()? else { return Ok(None) };
        if board::seq() != seq || found.same_as(known) { return Ok(None) }
        let mark = found.mark();
        Ok(match found { Found::Files(p) => Some((mark, board::collect(&p)?, vec![])), Found::Picture(b) => Some((mark, vec![], b)), Found::Text(_) => None })
    }).await??;
    let Some((mark, list, picture)) = read else { return Ok(None) };
    let clip = if list.is_empty() { Clip::Picture { size: picture.len() as u64 } } else { Clip::Files(list.iter().map(|s| s.item.clone()).collect()) };
    let (all, files) = match &clip { Clip::Files(l) => (board::total(l)?, board::count(l)), Clip::Picture { size } => (*size, 0) };
    if all > BY_ITSELF && !sure { ask(f, id, &clip, all, true); return Ok(None) }
    let (mut w, mut r) = f.conn(id)?.open_bi().await?;
    w.set_priority(-5)?;
    let mut tell = meter(f, id, &clip, all, true);
    tell(0);
    let sent = async {
        send(&mut w, &Open::ClipPut(clip)).await?;
        if list.is_empty() { for c in picture.chunks(64 * 1024) { w.write_all(c).await?; } }
        else { board::give(&list, &mut w, |p| async move { Ok(tokio::fs::File::open(&p).await.map_err(|e| anyhow!("{} can’t be opened: {e}", p.display()))?.into_std().await) }, tell).await? }
        w.finish()?;
        anyhow::Ok(())
    }.await;
    // Without this, a half one would only end when the connection does.
    if sent.is_err() { let _ = w.reset(1u32.into()); }
    match tokio::time::timeout(Duration::from_secs(120), recv(&mut r)).await {
        Ok(Ok(Reply::Done)) => { last.lock().unwrap().insert(id.into(), mark); Ok(Some(files)) }
        Ok(Ok(Reply::Error(e))) => { sent?; bail!(e) }
        _ => { sent?; bail!("It broke off.") }
    }
}
