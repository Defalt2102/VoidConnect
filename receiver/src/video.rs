//! One client's picture: takes the newest from the capture, makes it fit, and never sends more than the line carries.
use crate::{capture::{Frame, Hub}, encode};
use anyhow::Result;
use fast_image_resize as fir;
use std::{
    collections::VecDeque,
    sync::{atomic::{AtomicBool, AtomicU64, Ordering::Relaxed}, Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use vc_proto::{FrameHead, ServerMsg, VideoWish};

#[derive(Default)]
pub struct Ctl {
    wish: Mutex<(Option<VideoWish>, bool)>,
    woken: Condvar,
    key: AtomicBool,
    sent: Mutex<Line>,
}
/// What's on its way, and how long that takes. Distance alone is fine, it's the growing queue that has to be kept short.
#[derive(Default)]
struct Line { out: VecDeque<(u32, Instant)>, base: Option<Duration>, renewed: Option<Instant>, slow: bool }
impl Line {
    const QUEUE: Duration = Duration::from_millis(110);
    fn full(&mut self) -> bool {
        // Never wait forever for an answer that got lost with a restarted decoder.
        if self.out.front().is_some_and(|f| f.1.elapsed() > Duration::from_secs(4)) { self.out.clear(); }
        let base = self.base.unwrap_or(Duration::from_millis(400));
        self.out.front().is_some_and(|f| f.1.elapsed() > base + Self::QUEUE) || self.out.len() > 90
    }
    fn ack(&mut self, n: u32) {
        while let Some((seq, at)) = self.out.front().copied() {
            if n.wrapping_sub(seq) > u32::MAX / 2 { break }
            self.out.pop_front();
            if seq != n { continue }
            let d = at.elapsed();
            // Forget the best time every now and then, the route may have changed.
            if self.renewed.is_none_or(|r| r.elapsed() > Duration::from_secs(20)) { self.renewed = Some(Instant::now()); self.base = Some(self.base.map_or(d, |b| (b + d) / 2)); }
            self.base = Some(self.base.map_or(d, |b| b.min(d)));
            if d > self.base.unwrap() + Self::QUEUE / 2 { self.slow = true }
        }
    }
}
impl Ctl {
    pub fn wish(&self, w: Option<VideoWish>) { self.wish.lock().unwrap().0 = w; self.woken.notify_all(); }
    pub fn stop(&self) { self.wish.lock().unwrap().1 = true; self.woken.notify_all(); }
    pub fn key(&self) { self.key.store(true, Relaxed); }
    pub fn ack(&self, n: u32) { self.sent.lock().unwrap().ack(n); }
    pub fn watching(&self) -> Option<u32> { self.wish.lock().unwrap().0.map(|w| w.display) }
}

/// Biggest even size within the limits. Never bigger than the screen.
pub fn fit(w: usize, h: usize, max_w: usize, max_h: usize) -> (usize, usize) {
    let s = (max_w as f64 / w as f64).min(max_h as f64 / h as f64).min(1.0);
    let even = |v: f64| ((v.round() as usize) & !1).max(16);
    (even(w as f64 * s), even(h as f64 * s))
}
struct Fitter { r: fir::Resizer, out: Vec<u8> }
impl Fitter {
    fn fit<'a>(&'a mut self, f: &'a Frame, w: usize, h: usize) -> Result<&'a [u8]> {
        if (w, h) == (f.w, f.h) { return Ok(&f.data) }
        self.out.resize(w * h * 4, 0);
        // An odd last row or column is cut off instead of blurring everything.
        if f.w - w <= 1 && f.h - h <= 1 {
            for y in 0..h { self.out[y * w * 4..][..w * 4].copy_from_slice(&f.data[y * f.w * 4..][..w * 4]) }
            return Ok(&self.out);
        }
        let src = fir::images::ImageRef::new(f.w as u32, f.h as u32, &f.data, fir::PixelType::U8x4)?;
        let mut dst = fir::images::Image::from_slice_u8(w as u32, h as u32, &mut self.out, fir::PixelType::U8x4)?;
        self.r.resize(&src, &mut dst, &fir::ResizeOptions::new().use_alpha(false).resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Bilinear)))?;
        Ok(&self.out)
    }
}

pub fn run(ctl: Arc<Ctl>, hub: Arc<Hub>, out: mpsc::Sender<(FrameHead, Vec<u8>)>, say: mpsc::UnboundedSender<ServerMsg>) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let me = NEXT.fetch_add(1, Relaxed);
    let mut seq = 0u32;
    let mut fails = 0;
    loop {
        let wish = {
            let mut g = ctl.wish.lock().unwrap();
            while g.0.is_none() && !g.1 { g = ctl.woken.wait(g).unwrap() }
            if g.1 { return }
            g.0.unwrap()
        };
        let src = hub.source(wish.display);
        src.want(me, wish.fps);
        let r = stream(&ctl, &src, wish, &out, &say, &mut seq);
        src.leave(me);
        match r {
            Ok(true) => fails = 0,
            Ok(false) => return,
            Err(e) => {
                fails += 1;
                if fails == 5 { let _ = say.send(ServerMsg::Notice(format!("The picture can’t be sent: {e}"))); }
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
}
/// Until something about the picture changes. False when the client is gone.
fn stream(ctl: &Ctl, src: &crate::capture::Source, wish: VideoWish, out: &mpsc::Sender<(FrameHead, Vec<u8>)>, say: &mpsc::UnboundedSender<ServerMsg>, seq: &mut u32) -> Result<bool> {
    let fps = wish.fps.clamp(1, 60);
    let step = Duration::from_micros(1_000_000 / fps as u64);
    let top = wish.kbps.clamp(100, 60_000);
    let mut rate = top;
    let mut fitter = Fitter { r: fir::Resizer::new(), out: vec![] };
    let mut enc: Option<(Box<dyn encode::Encoder>, usize, usize, usize, usize)> = None;
    let (mut seen, mut pic): (u64, Option<Arc<Frame>>) = (0, None);
    // A picture that stands still is sent a few more times, each time sharper.
    let mut polish = 0;
    let (mut due, mut judged, mut fresh) = (Instant::now(), Instant::now(), false);
    ctl.key.store(true, Relaxed);
    ctl.sent.lock().unwrap().out.clear();
    loop {
        { let g = ctl.wish.lock().unwrap(); if g.1 { return Ok(false) } if g.0 != Some(wish) { return Ok(true) } }
        let wait = if polish > 0 { Duration::from_millis(120) } else { Duration::from_millis(200) };
        std::thread::sleep(due.saturating_duration_since(Instant::now()).min(Duration::from_millis(100)));
        if Instant::now() < due { continue }
        if let Some((n, f)) = src.newer(seen, if fresh || ctl.key.load(Relaxed) && pic.is_some() { Duration::ZERO } else { wait }) {
            seen = n; pic = Some(f); fresh = true; polish = 4;
        }
        let Some(f) = pic.clone() else { continue };
        let key = ctl.key.load(Relaxed);
        if !fresh && !key { if polish == 0 { continue } polish -= 1; }
        if ctl.sent.lock().unwrap().full() { fresh = true; std::thread::sleep(Duration::from_millis(4)); if judged.elapsed() > Duration::from_millis(400) { judge(ctl, &mut rate, top, &mut enc, true); judged = Instant::now(); } continue }
        if judged.elapsed() > Duration::from_millis(1000) { judge(ctl, &mut rate, top, &mut enc, false); judged = Instant::now(); }

        if enc.as_ref().is_none_or(|e| (e.1, e.2) != (f.w, f.h)) {
            let (w, h) = fit(f.w, f.h, wish.max_w.max(64) as usize, wish.max_h.max(64) as usize);
            let e = encode::new(w as u32, h as u32, fps, rate)?;
            let _ = say.send(ServerMsg::Encoder(e.name().into()));
            enc = Some((e, f.w, f.h, w, h));
            ctl.key.store(true, Relaxed);
        }
        let (e, _, _, w, h) = enc.as_mut().unwrap();
        due = Instant::now() + step;
        let key = ctl.key.swap(false, Relaxed);
        let bgra = fitter.fit(&f, *w, *h)?;
        fresh = false;
        let Some(p) = e.encode(bgra, key)? else { polish = polish.max(1); if key { ctl.key.store(true, Relaxed) } continue };
        *seq = seq.wrapping_add(1);
        ctl.sent.lock().unwrap().out.push_back((*seq, Instant::now()));
        let head = FrameHead { seq: *seq, key: p.key, w: *w as u16, h: *h as u16, len: p.data.len() as u32 };
        if out.blocking_send((head, p.data)).is_err() { return Ok(false) }
    }
}
type Enc = Option<(Box<dyn encode::Encoder>, usize, usize, usize, usize)>;
/// Goes down fast and up slowly.
fn judge(ctl: &Ctl, rate: &mut u32, top: u32, enc: &mut Enc, full: bool) {
    let slow = std::mem::take(&mut ctl.sent.lock().unwrap().slow) || full;
    let to = if slow { (*rate * 7 / 10).max(top.min(250)) } else { (*rate * 11 / 10 + 50).min(top) };
    if to != *rate { *rate = to; if let Some(e) = enc { e.0.bitrate(to) } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes() {
        assert_eq!(fit(1920, 1080, 9999, 9999), (1920, 1080));
        assert_eq!(fit(1366, 768, 480, 270), (480, 270));
        assert_eq!(fit(1367, 769, 9999, 9999), (1366, 768));
        assert_eq!(fit(1080, 1920, 640, 360), (202, 360));
    }
    #[test]
    fn distance_is_no_congestion() {
        let mut l = Line::default();
        let ago = |ms| Instant::now() - Duration::from_millis(ms);
        for n in 1..=10 { l.out.push_back((n, ago(300))) }
        l.ack(10);
        assert!(l.out.is_empty() && !l.slow);
        l.out.push_back((11, ago(350)));
        assert!(!l.full(), "a far server counts as congested");
        l.out.push_front((11, ago(600)));
        assert!(l.full());
    }
}
