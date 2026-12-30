//! Cursor, clipboard, and what the client shows about this machine.
use anyhow::Result;
use std::{net::{Ipv4Addr, UdpSocket}, time::Duration};
use sysinfo::{Networks, System};
use vc_proto::{HostInfo, ServerMsg, MAX_CLIPBOARD};
use windows::{
    core::{w, PWSTR},
    Win32::{
        Graphics::Gdi::*,
        System::{DataExchange::*, Power::*, RemoteDesktop::*, Shutdown::LockWorkStation, Threading::*},
        UI::WindowsAndMessaging::*,
    },
};

pub fn info(service: bool) -> HostInfo {
    let mut macs: Vec<String> = Networks::new_with_refreshed_list().iter()
        .filter(|(n, d)| !d.mac_address().is_unspecified() && d.ip_networks().iter().any(|i| i.addr.is_ipv4() && !i.addr.is_loopback()) && !n.contains("vEthernet"))
        .map(|(_, d)| d.mac_address().to_string()).collect();
    macs.sort();
    macs.dedup();
    macs.truncate(4);
    HostInfo { host: System::host_name().unwrap_or("Server".into()), os: System::long_os_version().unwrap_or("Windows".into()), version: vc_proto::update::version(), macs, service }
}
/// On a busy server the picture and the mouse shouldn't have to wait for everything else.
pub fn go_first() { unsafe { let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS); } vc_proto::precise(); }
pub fn session() -> u32 { let mut s = 0; unsafe { let _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut s); } s }
pub fn user() -> Option<String> {
    let (mut p, mut n) = (PWSTR::null(), 0);
    unsafe {
        WTSQuerySessionInformationW(None, session(), WTSUserName, &mut p, &mut n).ok()?;
        let s = p.to_string().ok();
        WTSFreeMemory(p.0 as _);
        s.filter(|s| !s.is_empty())
    }
}
pub fn stats(s: &mut System) -> ServerMsg {
    s.refresh_cpu_usage();
    s.refresh_memory();
    ServerMsg::Stats { cpu: s.global_cpu_usage(), mem_used: s.used_memory(), mem_total: s.total_memory(), uptime: System::uptime(), user: user() }
}
/// Keeps the screen on while someone looks at it from afar.
pub fn stay_awake(on: bool) { unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }); } }
pub fn lock() -> Result<()> { unsafe { Ok(LockWorkStation()?) } }
pub fn restart() -> Result<()> {
    let sys = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into());
    let s = std::process::Command::new(format!("{sys}\\System32\\shutdown.exe")).args(["/r", "/t", "2"]).status()?;
    anyhow::ensure!(s.success(), "Windows refused the restart.");
    Ok(())
}
pub fn wake(mac: &str) -> Result<()> {
    let m: Vec<u8> = mac.split([':', '-']).map(|x| u8::from_str_radix(x, 16)).collect::<Result<_, _>>()?;
    anyhow::ensure!(m.len() == 6, "not a network address");
    let mut b = vec![0xff; 6];
    for _ in 0..16 { b.extend_from_slice(&m) }
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    s.set_broadcast(true)?;
    for _ in 0..3 { s.send_to(&b, (Ipv4Addr::BROADCAST, 9))?; }
    Ok(())
}

/// Reports the cursor whenever it changes. The client draws it itself, so it never lags behind the hand.
#[derive(Default)]
pub struct CursorWatch { last: Option<isize> }
impl CursorWatch {
    pub fn look(&mut self) -> Option<ServerMsg> {
        unsafe {
            let mut c = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
            GetCursorInfo(&mut c).ok()?;
            let now = if c.flags.0 & CURSOR_SHOWING.0 != 0 { c.hCursor.0 as isize } else { 0 };
            if self.last == Some(now) { return None }
            self.last = Some(now);
            if now == 0 { return Some(ServerMsg::CursorHidden) }
            picture(HICON(c.hCursor.0))
        }
    }
    pub fn again(&mut self) { self.last = None }
}
unsafe fn bits(dc: HDC, b: HBITMAP) -> Option<(usize, usize, Vec<u8>)> {
    let mut i = BITMAP::default();
    if GetObjectW(b.into(), size_of::<BITMAP>() as i32, Some(&mut i as *mut _ as _)) == 0 { return None }
    let (w, h) = (i.bmWidth as usize, i.bmHeight as usize);
    if w == 0 || h == 0 || w > 512 || h > 1024 { return None }
    let mut v = vec![0u8; w * h * 4];
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() };
    (GetDIBits(dc, b, 0, h as u32, Some(v.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS) != 0).then_some((w, h, v))
}
unsafe fn picture(c: HICON) -> Option<ServerMsg> {
    let mut i = ICONINFO::default();
    GetIconInfo(c, &mut i).ok()?;
    let dc = GetDC(None);
    let (mask, color) = (bits(dc, i.hbmMask), if i.hbmColor.is_invalid() { None } else { bits(dc, i.hbmColor) });
    ReleaseDC(None, dc);
    let _ = DeleteObject(i.hbmMask.into());
    if !i.hbmColor.is_invalid() { let _ = DeleteObject(i.hbmColor.into()); }
    let (mw, mh, m) = mask?;
    let (w, h, rgba) = match color {
        Some((w, h, mut v)) => {
            let alpha = v.chunks_exact(4).any(|p| p[3] != 0);
            for (n, p) in v.chunks_exact_mut(4).enumerate() {
                p.swap(0, 2);
                if !alpha { p[3] = if m.get(n * 4).is_some_and(|x| *x == 0) { 255 } else { 0 } }
            }
            (w, h, v)
        }
        // Black and white: the AND picture above the XOR picture.
        None => {
            let h = mh / 2;
            let mut v = vec![0u8; mw * h * 4];
            for n in 0..mw * h {
                let (and, xor) = (m[n * 4] != 0, m[(n + mw * h) * 4] != 0);
                let p = &mut v[n * 4..n * 4 + 4];
                match (and, xor) { (true, false) => {} (false, x) => p.copy_from_slice(&[x as u8 * 255, x as u8 * 255, x as u8 * 255, 255]), (true, true) => p.copy_from_slice(&[0, 0, 0, 255]) }
            }
            // Inverted parts turn black here, with a light edge so they show on dark too.
            let solid: Vec<bool> = v.chunks_exact(4).map(|p| p[3] != 0).collect();
            for y in 0..h { for x in 0..mw {
                if solid[y * mw + x] { continue }
                let near = (x > 0 && solid[y * mw + x - 1]) || (x + 1 < mw && solid[y * mw + x + 1]) || (y > 0 && solid[(y - 1) * mw + x]) || (y + 1 < h && solid[(y + 1) * mw + x]);
                if near { v[(y * mw + x) * 4..][..4].copy_from_slice(&[255, 255, 255, 200]) }
            } }
            (mw, h, v)
        }
    };
    Some(ServerMsg::Cursor { w: w as u16, h: h as u16, hot_x: i.xHotspot as u16, hot_y: i.yHotspot as u16, rgba })
}

/// Text in the clipboard, without what password managers mark as secret.
pub struct Clip { seq: u32, own: Option<String>, secret: u32 }
impl Clip {
    pub fn new() -> Self { unsafe { Self { seq: GetClipboardSequenceNumber(), own: None, secret: RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) } } }
    pub fn changed(&mut self) -> Option<String> {
        let n = unsafe { GetClipboardSequenceNumber() };
        if n == self.seq { return None }
        self.seq = n;
        if unsafe { IsClipboardFormatAvailable(self.secret).is_ok() } { return None }
        let t = arboard::Clipboard::new().ok()?.get_text().ok()?;
        if t.is_empty() || t.len() > MAX_CLIPBOARD || self.own.as_ref() == Some(&t) { return None }
        self.own = Some(t.clone());
        Some(t)
    }
    pub fn set(&mut self, t: String) {
        for _ in 0..5 {
            if arboard::Clipboard::new().and_then(|mut c| c.set_text(t.clone())).is_ok() { self.own = Some(t); break }
            std::thread::sleep(Duration::from_millis(30));
        }
        self.seq = unsafe { GetClipboardSequenceNumber() };
    }
}
