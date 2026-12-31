//! The clipboard of this machine, shared with a client. Text goes along with everything else, pictures and files have streams of their own.
use crate::files::as_user;
use anyhow::{bail, Context, Result};
use std::{path::PathBuf, sync::{mpsc as std_mpsc, Arc, Mutex}, time::Duration};
use tokio::{io::AsyncWriteExt, sync::{mpsc, oneshot}};
use vc_clip::{self as board, Found, Source, MAX_PICTURE};
use vc_proto::{send, Clip, ClipItem, ClipSay, Reply, ServerMsg};

pub enum Job {
    Text(String),
    /// Something else is on its way, so what's there now goes. Says what the clipboard was like then.
    Begin(oneshot::Sender<u32>),
    /// Only if nothing was copied since. Says whether it's in.
    Give(Found, u32, oneshot::Sender<Result<bool>>),
}
enum Kept { Picture(Vec<u8>), Files(Vec<Source>) }
/// What was copied here last and who wants to hear of it.
#[derive(Default)]
struct Shelf { tell: Option<mpsc::UnboundedSender<ClipSay>>, n: u64, kept: Option<Arc<Kept>> }
#[derive(Clone)]
pub struct Desk { service: bool, jobs: std_mpsc::Sender<Job>, shelf: Arc<Mutex<Shelf>> }

impl Desk {
    pub fn new(service: bool, say: mpsc::UnboundedSender<ServerMsg>) -> Result<Self> {
        let (jobs, todo) = std_mpsc::channel();
        let shelf = Arc::<Mutex<Shelf>>::default();
        let (s, rt) = (shelf.clone(), tokio::runtime::Handle::current());
        std::thread::Builder::new().name("clipboard".into()).spawn(move || keep_up(service, say, todo, s, rt))?;
        Ok(Self { service, jobs, shelf })
    }
    pub fn text(&self, t: String) { let _ = self.jobs.send(Job::Text(t)); }
    /// Tells the client what's copied here, as long as the stream is open.
    pub async fn offers(&self, w: &mut quinn::SendStream) -> Result<()> {
        let (tell, mut told) = mpsc::unbounded_channel();
        tell.send(ClipSay::Hello)?;
        self.shelf.lock().unwrap().tell = Some(tell);
        while let Some(m) = told.recv().await { send(w, &m).await? }
        Ok(())
    }
    pub async fn get(&self, n: u64, w: &mut quinn::SendStream) -> Result<()> {
        let kept = { let s = self.shelf.lock().unwrap(); s.kept.clone().filter(|_| s.n == n) }.context("Something else was copied on the server meanwhile.")?;
        match &*kept {
            Kept::Picture(b) => { send(w, &Reply::File { size: b.len() as u64 }).await?; w.write_all(b).await?; }
            Kept::Files(l) => {
                let size = l.iter().map(|s| s.item.size).sum();
                // So that a file nobody may read is said before anything is on its way.
                if let Some(s) = l.iter().find(|s| !s.item.dir) { let p = s.from.clone(); as_user(self.service, move |_| open(p)).await?; }
                send(w, &Reply::File { size }).await?;
                // From here on an answer would end up in a file, so a failure has to end the stream.
                if let Err(e) = board::give(l, w, |p| as_user(self.service, move |_| open(p)), |_| {}).await { let _ = w.reset(1u32.into()); return Err(e) }
            }
        }
        w.flush().await?;
        Ok(())
    }
    pub async fn put(&self, clip: Clip, r: &mut quinn::RecvStream) -> Result<Reply> {
        if let Clip::Picture { size } = clip { if size > MAX_PICTURE { bail!("That picture is too big.") } }
        let (tell, began) = oneshot::channel();
        self.jobs.send(Job::Begin(tell))?;
        let began = began.await?;
        let mut dir = None;
        let got = self.receive(clip, r, &mut dir).await;
        let done = match got {
            Ok(f) => { let (tell, told) = oneshot::channel(); self.jobs.send(Job::Give(f, began, tell))?; told.await? }
            Err(e) => Err(e),
        };
        if !matches!(done, Ok(true)) { if let Some(d) = dir { let _ = as_user(self.service, move |_| Ok(std::fs::remove_dir_all(d)?)).await; } }
        if done? { Ok(Reply::Done) } else { bail!("Something else was copied on the server meanwhile.") }
    }
    async fn receive(&self, clip: Clip, r: &mut quinn::RecvStream, made: &mut Option<PathBuf>) -> Result<Found> {
        let items: Vec<ClipItem> = match clip {
            Clip::Picture { size } => { let mut b = vec![0; size as usize]; r.read_exact(&mut b).await?; return Ok(Found::Picture(b)) }
            Clip::Files(l) => l,
        };
        let dir = as_user(self.service, |home| board::folder(&home.join("AppData\\Local\\Temp"))).await?;
        *made = Some(dir.clone());
        let (files, top) = as_user(self.service, move |_| board::lay_out(&dir, &items)).await?;
        board::take(files, r, |p| as_user(self.service, move |_| board::create(&p)), |_| {}).await?;
        Ok(Found::Files(top))
    }
}
fn open(p: PathBuf) -> Result<std::fs::File> { std::fs::File::open(&p).with_context(|| format!("{} can’t be opened", p.display())) }

/// Windows only tells about the clipboard when asked, so this looks again and again.
fn keep_up(service: bool, say: mpsc::UnboundedSender<ServerMsg>, todo: std_mpsc::Receiver<Job>, shelf: Arc<Mutex<Shelf>>, rt: tokio::runtime::Handle) {
    let (mut seq, mut last) = (board::seq(), None);
    while !say.is_closed() {
        match todo.recv_timeout(Duration::from_millis(200)) {
            Ok(Job::Text(t)) => { let f = Found::Text(t); if board::set(&f).is_ok() { last = Some(f.mark()) } seq = board::seq(); }
            Ok(Job::Begin(tell)) => { let _ = board::clear(); last = None; seq = board::seq(); let _ = tell.send(seq); }
            Ok(Job::Give(f, began, tell)) => {
                let r = if board::seq() != began { Ok(false) } else { board::set(&f).map(|_| true) };
                if matches!(r, Ok(true)) { last = Some(f.mark()); seq = board::seq(); }
                let _ = tell.send(r);
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
        let now = board::seq();
        if now == seq { continue }
        seq = now;
        let wanted = shelf.lock().unwrap().tell.as_ref().is_some_and(|t| !t.is_closed());
        // Older clients only know text.
        if !wanted && board::kind() != Some(board::Kind::Text) { continue }
        let Ok(Some(f)) = board::read() else { continue };
        if f.same_as(last) { continue }
        last = Some(f.mark());
        let kept = match f {
            Found::Text(t) => { let _ = say.send(ServerMsg::Clipboard(t)); shelf.lock().unwrap().kept = None; continue }
            Found::Picture(b) => Kept::Picture(b),
            Found::Files(p) => match rt.block_on(as_user(service, move |_| board::collect(&p))) {
                Ok(l) => Kept::Files(l),
                Err(e) => { let _ = say.send(ServerMsg::Notice(format!("Those files can’t be shared through the clipboard. {e:#}"))); continue }
            },
        };
        let clip = match &kept { Kept::Picture(b) => Clip::Picture { size: b.len() as u64 }, Kept::Files(l) => Clip::Files(l.iter().map(|s| s.item.clone()).collect()) };
        let mut s = shelf.lock().unwrap();
        s.n += 1;
        s.kept = Some(Arc::new(kept));
        let n = s.n;
        if let Some(t) = &s.tell { let _ = t.send(ClipSay::Offer { n, clip }); }
    }
}
