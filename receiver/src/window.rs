//! What people see on the server: its ID, the changing password, and a place to set their own.
//! Plain Windows controls in VoidSuite's colours, as many servers have no browser engine.
use crate::{service, store::Store};
use anyhow::Result;
use std::{cell::RefCell, rc::Rc};
use vc_proto::route::short_id;
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::*, HiDpi::GetDpiForSystem, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

const fn rgb(v: u32) -> COLORREF { COLORREF((v & 0xff) << 16 | v & 0xff00 | v >> 16) }
const SURFACE: COLORREF = rgb(0x171026);
const RAISED: COLORREF = rgb(0x231938);
const LINE: COLORREF = rgb(0x30244a);
const INK: COLORREF = rgb(0xefe9fb);
const DIM: COLORREF = rgb(0xa99cc9);
const ACCENT: COLORREF = rgb(0xb78bff);
const ACCENT_INK: COLORREF = rgb(0x160830);
const GOOD: COLORREF = rgb(0x45d483);
const BAD: COLORREF = rgb(0xff8b9a);
const W: i32 = 500;
const H: i32 = 474;

// 1 and 2 are Enter and Esc for Windows.
const COPY: i32 = 11;
const RENEW: i32 = 12;
const SAVE: i32 = 13;
const REMOVE: i32 = 14;
const FIELD: i32 = 15;

#[derive(Clone)]
struct View { store: Rc<Store>, id: String, password: String, own: bool, state: (bool, String), said: (bool, String), fresh: bool, big: HFONT, head: HFONT, text: HFONT, small: HFONT, field: HBRUSH, dpi: i32 }
thread_local!(static VIEW: RefCell<Option<View>> = const { RefCell::new(None) });
/// A copy, as Windows calls back into `handle` from almost everything, and nothing may be borrowed then.
fn view() -> Option<View> { VIEW.with_borrow(|v| v.clone()) }

impl View {
    fn px(&self, v: i32) -> i32 { v * self.dpi / 96 }
    fn load(&mut self) {
        let c = self.store.config();
        self.password = c.password;
        self.own = c.own.is_some();
        self.state = if !service::running() { (false, "The service isn’t running.".into()) } else {
            // The newest line about the relay says how things are.
            let log = std::fs::read_to_string(self.store.dir.join("log.txt")).unwrap_or_default();
            match log.lines().rev().find_map(|l| l.split_once("UTC  ").map(|x| x.1).filter(|x| x.starts_with("Signed in") || x.starts_with("Relay") || x.starts_with("Ready"))) {
                _ if c.relay.is_none() => (true, "Ready for direct connections".into()),
                Some(l) if l.starts_with("Signed in") => (true, "Ready to connect".into()),
                Some(l) if l.starts_with("Relay") => (false, l.trim_start_matches("Relay: ").to_string()),
                _ => (false, "Signing in".into()),
            }
        };
    }
}

unsafe fn text(dc: HDC, f: HFONT, c: COLORREF, s: &str, mut r: RECT, how: DRAW_TEXT_FORMAT) {
    // An empty one has no valid address, and Windows reads there anyway.
    if s.is_empty() { return }
    SelectObject(dc, f.into());
    SetTextColor(dc, c);
    SetBkMode(dc, TRANSPARENT);
    let mut t: Vec<u16> = s.encode_utf16().collect();
    DrawTextW(dc, &mut t, &mut r, how | DT_NOPREFIX);
}
unsafe fn round(dc: HDC, r: RECT, radius: i32, fill: COLORREF, edge: COLORREF) {
    let (b, p) = (CreateSolidBrush(fill), CreatePen(PS_SOLID, 1, edge));
    let (ob, op) = (SelectObject(dc, b.into()), SelectObject(dc, p.into()));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    let _ = DeleteObject(b.into());
    let _ = DeleteObject(p.into());
}
unsafe fn paint(dc: HDC, v: &View) {
    let p = |x| v.px(x);
    let at = |l, t, r, b| RECT { left: p(l), top: p(t), right: p(r), bottom: p(b) };
    let line = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
    let bg = CreateSolidBrush(SURFACE);
    FillRect(dc, &at(0, 0, W, H), bg);
    let _ = DeleteObject(bg.into());
    text(dc, v.head, INK, if v.fresh && v.state.0 { "This server is ready" } else { "VoidConnect Server" }, at(28, 20, 472, 54), line);
    text(dc, v.small, if v.state.0 { GOOD } else { BAD }, &format!("{}  {}", if v.state.0 { "●" } else { "○" }, v.state.1), at(28, 54, 472, 76), line);
    round(dc, at(28, 90, 472, 236), p(18), RAISED, LINE);
    text(dc, v.small, DIM, "ID", at(48, 102, 452, 122), line);
    text(dc, v.big, INK, &v.id, at(48, 120, 452, 156), line);
    text(dc, v.small, DIM, "Password, changes with every start", at(48, 164, 452, 184), line);
    text(dc, v.big, ACCENT, &v.password, at(48, 182, 452, 218), line);
    text(dc, v.text, INK, "Your own password", at(28, 302, 472, 324), line);
    text(dc, v.small, DIM, if v.own { "One is set. It always works, whatever the other one is. Enter a new one to change it." } else { "It always works, whatever the changing one is. At least 8 characters." }, at(28, 324, 472, 344), line);
    round(dc, at(28, 352, 472, 392), p(11), RAISED, LINE);
    text(dc, v.small, if v.said.0 { GOOD } else { BAD }, &v.said.1, at(28, 442, 472, 464), line);
}
unsafe fn button(d: &DRAWITEMSTRUCT, v: &View) {
    let main = d.CtlID as i32 == COPY || d.CtlID as i32 == SAVE;
    let on = d.itemState.0 & ODS_SELECTED.0 != 0;
    let off = d.itemState.0 & ODS_DISABLED.0 != 0;
    let b = CreateSolidBrush(SURFACE);
    FillRect(d.hDC, &d.rcItem, b);
    let _ = DeleteObject(b.into());
    let edge = if d.itemState.0 & ODS_FOCUS.0 != 0 { INK } else if main { ACCENT } else { LINE };
    round(d.hDC, d.rcItem, v.px(11), if main { ACCENT } else if on { LINE } else { RAISED }, edge);
    let mut t = [0u16; 64];
    let n = GetWindowTextW(d.hwndItem, &mut t) as usize;
    text(d.hDC, v.text, if main { ACCENT_INK } else if off { DIM } else { INK }, &String::from_utf16_lossy(&t[..n]), d.rcItem, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
}
fn field(win: HWND) -> HWND { unsafe { GetDlgItem(Some(win), FIELD).unwrap_or_default() } }
/// The answer goes below the buttons.
fn act(win: HWND, what: i32) {
    let typed = unsafe { let mut b = [0u16; 256]; let n = GetWindowTextW(field(win), &mut b) as usize; String::from_utf16_lossy(&b[..n]) };
    let Some(mut v) = view() else { return };
    let r: Result<&str> = match what {
        COPY => arboard::Clipboard::new().and_then(|mut c| c.set_text(format!("ID: {}\r\nPassword: {}", v.id, v.password))).map(|_| "ID and password are in the clipboard.").map_err(Into::into),
        RENEW => v.store.new_password().map(|_| "There is a new password. Whoever used the old one has to enter it."),
        SAVE => v.store.set_own(Some(&typed)).map(|_| "Saved. This password works from now on."),
        REMOVE => v.store.set_own(None).map(|_| "Your own password is removed."),
        _ => return,
    };
    v.said = match r { Ok(t) => (true, t.into()), Err(e) => (false, e.to_string()) };
    let empty = v.said.0 && matches!(what, SAVE | REMOVE);
    v.load();
    let own = v.own;
    VIEW.set(Some(v));
    unsafe { if let Ok(b) = GetDlgItem(Some(win), REMOVE) { let _ = EnableWindow(b, own); } }
    if empty { unsafe { let _ = SetWindowTextW(field(win), w!("")); } }
    unsafe { let _ = InvalidateRect(Some(win), None, false); }
}
unsafe extern "system" fn handle(win: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(win, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(win, &mut r);
            // Drawn beside the screen first, so nothing flickers.
            let mem = CreateCompatibleDC(Some(dc));
            let bmp = CreateCompatibleBitmap(dc, r.right, r.bottom);
            let old = SelectObject(mem, bmp.into());
            if let Some(v) = view() { paint(mem, &v) }
            let _ = BitBlt(dc, 0, 0, r.right, r.bottom, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            let _ = EndPaint(win, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DRAWITEM => { if let Some(v) = view() { button(&*(lp.0 as *const DRAWITEMSTRUCT), &v) } LRESULT(1) }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wp.0 as _);
            SetTextColor(dc, INK);
            SetBkColor(dc, RAISED);
            LRESULT(view().map_or(0, |v| v.field.0 as isize))
        }
        WM_COMMAND if (wp.0 >> 16) as u32 == BN_CLICKED => {
            match (wp.0 & 0xffff) as i32 { 2 => { let _ = DestroyWindow(win); } 1 => if GetFocus() == field(win) { act(win, SAVE) }, n => act(win, n) }
            LRESULT(0)
        }
        WM_TIMER => {
            if let Some(mut v) = view() {
                let before = (v.password.clone(), v.state.clone(), v.own);
                v.load();
                let changed = before != (v.password.clone(), v.state.clone(), v.own);
                VIEW.set(Some(v));
                if changed { let _ = InvalidateRect(Some(win), None, false); }
            }
            LRESULT(0)
        }
        WM_DESTROY => { PostQuitMessage(0); LRESULT(0) }
        _ => DefWindowProcW(win, m, wp, lp),
    }
}
/// Stays until it's closed. `fresh` right after the setup.
pub fn show(store: Store, fresh: bool) -> Result<()> {
    unsafe {
        let dpi = GetDpiForSystem() as i32;
        let font = |size: i32, weight: i32, name: PCWSTR| CreateFontW(-size * dpi / 96, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, name);
        let mut v = View {
            id: short_id(&store.identity()?.fingerprint()), store: Rc::new(store), password: String::new(), own: false, state: (true, String::new()), said: (true, String::new()), fresh,
            big: font(27, 600, w!("Segoe UI")), head: font(24, 700, w!("Segoe UI")), text: font(15, 600, w!("Segoe UI")), small: font(13, 400, w!("Segoe UI")), field: CreateSolidBrush(RAISED), dpi,
        };
        v.load();
        let (own, p) = (v.own, |x: i32| x * dpi / 96);
        let (f_text, f_field) = (v.text, font(16, 400, w!("Segoe UI")));
        VIEW.set(Some(v));
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("VoidConnectServer");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(handle), hInstance: me, lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW)?, hIcon: LoadIconW(Some(me), PCWSTR(1 as _)).unwrap_or_default(), ..Default::default() });
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let mut r = RECT { left: 0, top: 0, right: p(W), bottom: p(H) };
        AdjustWindowRect(&mut r, style, false)?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let win = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("VoidConnect Server"), style, (GetSystemMetrics(SM_CXSCREEN) - w) / 2, (GetSystemMetrics(SM_CYSCREEN) - h) / 2, w, h, None, None, Some(me), None)?;
        let dark = 1i32;
        let _ = DwmSetWindowAttribute(win, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let kid = |class: PCWSTR, name: &str, style: u32, id: i32, l: i32, t: i32, r: i32, b: i32, f: HFONT| -> Result<HWND> {
            let k = CreateWindowExW(WINDOW_EX_STYLE(0), class, &HSTRING::from(name), WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style), p(l), p(t), p(r - l), p(b - t), Some(win), Some(HMENU(id as isize as _)), Some(me), None)?;
            SendMessageW(k, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            Ok(k)
        };
        let owner = BS_OWNERDRAW as u32;
        kid(w!("BUTTON"), "Copy both", owner, COPY, 28, 248, 245, 286, f_text)?;
        kid(w!("BUTTON"), "New password", owner, RENEW, 255, 248, 472, 286, f_text)?;
        kid(w!("EDIT"), "", ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, FIELD, 42, 362, 458, 384, f_field)?;
        kid(w!("BUTTON"), "Save my password", owner, SAVE, 28, 400, 245, 438, f_text)?;
        let gone = kid(w!("BUTTON"), "Remove it", owner, REMOVE, 255, 400, 472, 438, f_text)?;
        let _ = EnableWindow(gone, own);
        SetTimer(Some(win), 1, 1000, None);
        let _ = ShowWindow(win, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(win);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if IsDialogMessageW(win, &m).as_bool() { continue }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    Ok(())
}
