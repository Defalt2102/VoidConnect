//! Mouse and keys, on a thread of its own that follows the desktop the user sees.
use crate::desk;
use std::{collections::HashSet, sync::mpsc, time::{Duration, Instant}};
use vc_proto::{Display, Input};
use windows::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

pub enum Do { Input(Vec<Input>, Option<Display>), Type(String) }

fn mouse(dx: i32, dy: i32, data: i32, f: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: f, time: 0, dwExtraInfo: 0 } } }
}
fn key(scan: u16, f: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: f, time: 0, dwExtraInfo: 0 } } }
}
fn button(b: u8, down: bool) -> INPUT {
    let (d, u, x) = match b {
        0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        1 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        2 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        b => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, if b == 3 { 1 } else { 2 }),
    };
    mouse(0, 0, x, if down { d } else { u })
}
fn push(scan: u16, ext: bool, down: bool) -> INPUT {
    let mut f = KEYEVENTF_SCANCODE;
    if ext { f |= KEYEVENTF_EXTENDEDKEY }
    if !down { f |= KEYEVENTF_KEYUP }
    key(scan, f)
}
/// From 0..=65535 on one display to the same across all of them, which is what SendInput takes.
pub fn place(x: u16, y: u16, d: &Display, all: (i32, i32, i32, i32)) -> (i32, i32) {
    let one = |v: u16, at: i32, size: u32, from: i32, whole: i32| {
        let px = at as f64 + v as f64 / 65535.0 * (size as f64 - 1.0);
        (((px - from as f64) + 0.5) * 65536.0 / whole.max(1) as f64) as i32
    };
    (one(x, d.x, d.w, all.0, all.2), one(y, d.y, d.h, all.1, all.3))
}

pub fn run(rx: mpsc::Receiver<Do>) {
    let (mut keys, mut buttons) = (HashSet::<(u16, bool)>::new(), HashSet::<u8>::new());
    let mut looked = Instant::now() - Duration::from_secs(1);
    let up = |keys: &mut HashSet<(u16, bool)>, buttons: &mut HashSet<u8>| -> Vec<INPUT> {
        keys.drain().map(|(s, e)| push(s, e, false)).chain(buttons.drain().map(|b| button(b, false))).collect()
    };
    while let Ok(job) = rx.recv() {
        if looked.elapsed() > Duration::from_millis(200) { desk::follow(); looked = Instant::now(); }
        let mut out = vec![];
        match job {
            Do::Type(t) => for u in t.replace("\r\n", "\r").replace('\n', "\r").encode_utf16() {
                out.push(key(u, KEYEVENTF_UNICODE));
                out.push(key(u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            },
            Do::Input(all, d) => {
                let v = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
                for i in all {
                    match i {
                        Input::Move { x, y } => if let Some(d) = &d {
                            let (x, y) = place(x, y, d, v);
                            out.push(mouse(x, y, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK));
                        },
                        Input::Button { button: b, down } if b < 5 => { if down { buttons.insert(b); } else { buttons.remove(&b); } out.push(button(b, down)) }
                        Input::Wheel { x, y } => {
                            let c = |v: i32| v.clamp(-1200, 1200);
                            if y != 0 { out.push(mouse(0, 0, c(y), MOUSEEVENTF_WHEEL)) }
                            if x != 0 { out.push(mouse(0, 0, c(x), MOUSEEVENTF_HWHEEL)) }
                        }
                        Input::Key { scan, ext, down } => { if down { keys.insert((scan, ext)); } else { keys.remove(&(scan, ext)); } out.push(push(scan, ext, down)) }
                        Input::ReleaseAll => out.extend(up(&mut keys, &mut buttons)),
                        _ => {}
                    }
                }
            }
        }
        // In small groups, so long texts don't get lost in slow programs.
        for part in out.chunks(32) {
            unsafe {
                if SendInput(part, size_of::<INPUT>() as i32) == 0 && desk::follow() { SendInput(part, size_of::<INPUT>() as i32); }
            }
            if out.len() > 64 { std::thread::sleep(Duration::from_millis(4)) }
        }
    }
    // The client is gone, so nothing may stay pressed.
    desk::follow();
    let out = up(&mut keys, &mut buttons);
    if !out.is_empty() { unsafe { SendInput(&out, size_of::<INPUT>() as i32); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lands_on_the_right_pixel() {
        let d = Display { name: String::new(), x: -1920, y: 0, w: 1920, h: 1080, primary: false };
        let all = (-1920, 0, 4480, 1440);
        let px = |v: i32, whole: i32| (v as i64 * whole as i64 / 65536) as i32;
        for (x, want) in [(0u16, 0), (65535, 1919), (32768, 960)] {
            let (a, _) = place(x, 0, &d, all);
            assert!((px(a, all.2) - want).abs() <= 1, "{x}");
        }
        assert_eq!(px(place(0, 65535, &d, all).1, all.3), 1079);
    }
}
