//! Pictures of the screen. One thread per display, however many clients watch it. Desktop duplication where the
//! system offers it, as it only reports changes, otherwise plain GDI copies.
use crate::desk;
use anyhow::{anyhow, bail, Result};
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, Weak},
    time::{Duration, Instant},
};
use vc_proto::Display;
use windows::{
    core::{Interface, BOOL, PCWSTR},
    Win32::{
        Foundation::{HMODULE, LPARAM, RECT},
        Graphics::{Direct3D::*, Direct3D11::*, Dxgi::{Common::*, *}, Gdi::*},
    },
};

pub struct Frame { pub w: usize, pub h: usize, pub data: Vec<u8> }

pub fn displays() -> Vec<Display> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let all = &mut *(out.0 as *mut Vec<Display>);
        let mut i = MONITORINFOEXW::default();
        i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut i as *mut _ as *mut MONITORINFO).as_bool() {
            let r = i.monitorInfo.rcMonitor;
            let n = i.szDevice.iter().position(|c| *c == 0).unwrap_or(32);
            all.push(Display { name: String::from_utf16_lossy(&i.szDevice[..n]), x: r.left, y: r.top, w: (r.right - r.left) as u32, h: (r.bottom - r.top) as u32, primary: i.monitorInfo.dwFlags & 1 != 0 });
        }
        true.into()
    }
    let mut all: Vec<Display> = vec![];
    unsafe { let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut all as *mut _ as isize)); }
    all.sort_by_key(|d| (!d.primary, d.x, d.y));
    all
}

/// Sizes this display can have, biggest first.
pub fn modes(d: &Display) -> Vec<(u32, u32)> {
    let name = wide(&d.name);
    let mut all = vec![(d.w, d.h)];
    for i in 0.. {
        let mut m = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_DISPLAY_SETTINGS_MODE(i), &mut m) }.as_bool() { break }
        if m.dmBitsPerPel == 32 && m.dmPelsWidth >= 640 && m.dmPelsHeight >= 480 { all.push((m.dmPelsWidth, m.dmPelsHeight)) }
    }
    all.sort_by_key(|m| std::cmp::Reverse((m.0 as u64 * m.1 as u64, m.0)));
    all.dedup();
    all
}
/// Until the next restart, as nothing is written to the settings of Windows. 0 x 0 goes back to those.
pub fn resize(d: &Display, w: u32, h: u32) -> Result<()> {
    let name = wide(&d.name);
    let m = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, dmPelsWidth: w, dmPelsHeight: h, dmFields: DM_PELSWIDTH | DM_PELSHEIGHT, ..Default::default() };
    if w > 0 && !modes(d).contains(&(w, h)) { bail!("This display has no {w} × {h}.") }
    let r = unsafe { ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), (w > 0).then_some(&m as *const _), None, CDS_TYPE(0), None) };
    if r != DISP_CHANGE_SUCCESSFUL { bail!("Windows refused that resolution (code {}).", r.0) }
    Ok(())
}
fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

#[derive(Default)]
pub struct Source {
    latest: Mutex<(u64, Option<Arc<Frame>>)>,
    fresh: Condvar,
    rates: Mutex<HashMap<u64, u32>>,
}
impl Source {
    /// The newest picture that isn't number `seen`.
    pub fn newer(&self, seen: u64, wait: Duration) -> Option<(u64, Arc<Frame>)> {
        let l = self.latest.lock().unwrap();
        let (l, _) = self.fresh.wait_timeout_while(l, wait, |l| l.0 == seen || l.1.is_none()).unwrap();
        if l.0 == seen { None } else { l.1.clone().map(|f| (l.0, f)) }
    }
    pub fn want(&self, who: u64, fps: u32) { self.rates.lock().unwrap().insert(who, fps); }
    pub fn leave(&self, who: u64) { self.rates.lock().unwrap().remove(&who); }
    fn rate(&self) -> u32 { self.rates.lock().unwrap().values().copied().max().unwrap_or(1).clamp(1, 60) }
    fn put(&self, f: Arc<Frame>) {
        let mut l = self.latest.lock().unwrap();
        *l = (l.0 + 1, Some(f));
        self.fresh.notify_all();
    }
}

#[derive(Default)]
pub struct Hub(Mutex<HashMap<u32, Weak<Source>>>);
impl Hub {
    pub fn source(&self, display: u32) -> Arc<Source> {
        let mut m = self.0.lock().unwrap();
        if let Some(s) = m.get(&display).and_then(Weak::upgrade) { return s }
        let s = Arc::new(Source::default());
        m.insert(display, Arc::downgrade(&s));
        let w = Arc::downgrade(&s);
        std::thread::Builder::new().name(format!("capture {display}")).spawn(move || watch(display, w)).expect("thread");
        s
    }
}

/// Buffers go round instead of being allocated for every picture.
#[derive(Default)]
struct Pool(Vec<Arc<Frame>>);
impl Pool {
    fn fill(&mut self, w: usize, h: usize, f: impl FnOnce(&mut [u8])) -> Arc<Frame> {
        self.0.retain(|x| x.w == w && x.h == h);
        let i = self.0.iter().position(|x| Arc::strong_count(x) == 1).unwrap_or_else(|| {
            self.0.push(Arc::new(Frame { w, h, data: vec![0; w * h * 4] }));
            self.0.len() - 1
        });
        f(&mut Arc::get_mut(&mut self.0[i]).expect("nobody else has it").data);
        let out = self.0[i].clone();
        if self.0.len() > 6 { self.0.remove(0); }
        out
    }
}

fn watch(display: u32, to: Weak<Source>) {
    let mut pool = Pool::default();
    let mut fails = 0u32;
    while to.strong_count() > 0 {
        // The sign-in screen and the UAC question are desktops of their own.
        desk::follow();
        let all = displays();
        let Some(d) = all.get(display as usize).or(all.first()).cloned() else { std::thread::sleep(Duration::from_millis(500)); continue };
        let r = if fails < 3 { dxgi(&d, &to, &mut pool) } else { gdi(&d, &to, &mut pool) };
        match r {
            Ok(()) => fails = 0,
            Err(_) => { fails = if fails >= 3 { 0 } else { fails + 1 }; std::thread::sleep(Duration::from_millis(60)); }
        }
    }
}

/// Runs until the picture has to be set up anew, like after a change of resolution or desktop.
fn dxgi(d: &Display, to: &Weak<Source>, pool: &mut Pool) -> Result<()> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut found = None;
        'all: for a in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
            for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                let n = o.GetDesc()?.DeviceName;
                let len = n.iter().position(|c| *c == 0).unwrap_or(32);
                if String::from_utf16_lossy(&n[..len]) == d.name { found = Some((a, o)); break 'all }
            }
        }
        let (a, o) = found.ok_or_else(|| anyhow!("no such output"))?;
        let (mut dev, mut ctx) = (None, None);
        D3D11CreateDevice(&a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
        let (dev, ctx) = (dev.ok_or_else(|| anyhow!("no device"))?, ctx.ok_or_else(|| anyhow!("no context"))?);
        let dup = o.cast::<IDXGIOutput1>()?.DuplicateOutput(&dev)?;
        let desc = dup.GetDesc();
        if !matches!(desc.Rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED) { bail!("turned screens go through GDI") }
        let (w, h) = (desc.ModeDesc.Width as usize, desc.ModeDesc.Height as usize);
        let mut stage = None;
        dev.CreateTexture2D(&D3D11_TEXTURE2D_DESC {
            Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0,
        }, None, Some(&mut stage))?;
        let stage = stage.ok_or_else(|| anyhow!("no texture"))?;
        if let (Some(src), Ok(f)) = (to.upgrade(), snap(d, pool)) { src.put(f) }
        let mut due = Instant::now();
        loop {
            let Some(src) = to.upgrade() else { return Ok(()) };
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            match dup.AcquireNextFrame(100, &mut info, &mut res) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => return Ok(()),
                r => r?,
            }
            // Zero when only the mouse moved.
            if info.LastPresentTime == 0 { dup.ReleaseFrame()?; continue }
            due = Instant::now() + Duration::from_micros(1_000_000 / src.rate() as u64);
            let tex: ID3D11Texture2D = res.ok_or_else(|| anyhow!("no picture"))?.cast()?;
            ctx.CopyResource(&stage, &tex);
            dup.ReleaseFrame()?;
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let pic = pool.fill(w, h, |out| for y in 0..h {
                std::ptr::copy_nonoverlapping((m.pData as *const u8).add(y * m.RowPitch as usize), out.as_mut_ptr().add(y * w * 4), w * 4);
            });
            ctx.Unmap(&stage, 0);
            src.put(pic);
        }
    }
}

/// One plain copy, as duplication stays silent until something moves.
fn snap(d: &Display, pool: &mut Pool) -> Result<Arc<Frame>> {
    let g = Gdi::new(d.w as usize, d.h as usize)?;
    g.copy(d)?;
    Ok(pool.fill(d.w as usize, d.h as usize, |out| out.copy_from_slice(g.pixels())))
}
struct Gdi { screen: HDC, mem: HDC, bmp: HBITMAP, old: HGDIOBJ, bits: *const u8, len: usize }
impl Gdi {
    fn new(w: usize, h: usize) -> Result<Self> {
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() { bail!("no screen") }
            let mem = CreateCompatibleDC(Some(screen));
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() };
            let mut bits = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => { let _ = DeleteDC(mem); ReleaseDC(None, screen); return Err(e.into()) }
            };
            Ok(Self { screen, mem, bmp, old: SelectObject(mem, bmp.into()), bits: bits as _, len: w * h * 4 })
        }
    }
    fn copy(&self, d: &Display) -> Result<()> {
        unsafe { BitBlt(self.mem, 0, 0, d.w as i32, d.h as i32, Some(self.screen), d.x, d.y, SRCCOPY | CAPTUREBLT)?; let _ = GdiFlush(); }
        Ok(())
    }
    fn pixels(&self) -> &[u8] { unsafe { std::slice::from_raw_parts(self.bits, self.len) } }
}
impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe { SelectObject(self.mem, self.old); let _ = DeleteObject(self.bmp.into()); let _ = DeleteDC(self.mem); ReleaseDC(None, self.screen); }
    }
}
fn gdi(d: &Display, to: &Weak<Source>, pool: &mut Pool) -> Result<()> {
    let g = Gdi::new(d.w as usize, d.h as usize)?;
    let mut last: Option<Arc<Frame>> = None;
    let started = Instant::now();
    loop {
        let Some(src) = to.upgrade() else { return Ok(()) };
        let t = Instant::now();
        g.copy(d)?;
        if last.as_ref().is_none_or(|l| l.data != g.pixels()) {
            let f = pool.fill(d.w as usize, d.h as usize, |out| out.copy_from_slice(g.pixels()));
            src.put(f.clone());
            last = Some(f);
        }
        // Look for a better way or another desktop now and then.
        if desk::moved() || started.elapsed() > Duration::from_secs(20) || !displays().contains(d) { return Ok(()) }
        std::thread::sleep(Duration::from_micros(1_000_000 / src.rate().min(30) as u64).saturating_sub(t.elapsed()));
    }
}
