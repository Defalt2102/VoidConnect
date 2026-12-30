//! Alt+Tab, the Windows key and the like, which Windows would otherwise keep for itself. The hook is only there
//! while a server's screen has the keyboard, and only touches those few keys.
use std::{collections::HashSet, sync::Mutex};
use tokio::sync::mpsc::UnboundedSender;
use vc_proto::Input;
use windows::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

struct Grab { to: UnboundedSender<Input>, window: isize, down: HashSet<u32> }
static GRAB: Mutex<Option<Grab>> = Mutex::new(None);
static THREAD: Mutex<Option<u32>> = Mutex::new(None);

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        let up = k.flags.0 & LLKHF_UP.0 != 0;
        let alt = k.flags.0 & LLKHF_ALTDOWN.0 != 0;
        if let Ok(mut g) = GRAB.lock() {
            if let Some(g) = g.as_mut() {
                let ours = GetForegroundWindow().0 as isize == g.window;
                let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
                let vk = VIRTUAL_KEY(k.vkCode as u16);
                let special = matches!(vk, VK_LWIN | VK_RWIN | VK_SNAPSHOT) || alt && matches!(vk, VK_TAB | VK_ESCAPE | VK_F4 | VK_SPACE) || ctrl && vk == VK_ESCAPE;
                // What went down over there has to come up over there.
                let mine = if up { g.down.remove(&k.vkCode) } else { ours && special };
                if mine {
                    if !up { g.down.insert(k.vkCode); }
                    let _ = g.to.send(Input::Key { scan: k.scanCode as u16, ext: k.flags.0 & LLKHF_EXTENDED.0 != 0, down: !up });
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}
pub fn grab(to: UnboundedSender<Input>, window: isize) {
    let mut t = THREAD.lock().unwrap();
    *GRAB.lock().unwrap() = Some(Grab { to, window, down: HashSet::new() });
    if t.is_some() { return }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let mut m = MSG::default();
        // Makes the message queue exist before anyone writes to it.
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        let h = GetModuleHandleW(None).ok().and_then(|i| SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), Some(i.into()), 0).ok());
        let _ = tx.send(GetCurrentThreadId());
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
        if let Some(h) = h { let _ = UnhookWindowsHookEx(h); }
    });
    *t = rx.recv().ok();
}
pub fn free() {
    if let Some(t) = THREAD.lock().unwrap().take() { unsafe { let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0)); } }
    *GRAB.lock().unwrap() = None;
}
