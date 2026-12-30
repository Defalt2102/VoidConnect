//! Windows shows the sign-in screen and UAC questions on desktops of their own. A thread has to move there first.
use std::cell::RefCell;
use windows::Win32::{Foundation::HANDLE, System::StationsAndDesktops::*};

thread_local!(static AT: RefCell<Option<(HDESK, String)>> = const { RefCell::new(None) });

fn name(d: HDESK) -> String {
    let mut b = [0u16; 64];
    let mut n = 0;
    unsafe { let _ = GetUserObjectInformationW(HANDLE(d.0), UOI_NAME, Some(b.as_mut_ptr() as _), 128, Some(&mut n)); }
    String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1).min(64)])
}
fn input() -> Option<HDESK> { unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(0x1000_0000)).ok() } }

/// Moves this thread to the desktop that gets the input. True if it's another one than before.
pub fn follow() -> bool {
    let Some(d) = input() else { return false };
    let n = name(d);
    AT.with_borrow_mut(|at| unsafe {
        if at.as_ref().is_some_and(|a| a.1 == n) || SetThreadDesktop(d).is_err() { let _ = CloseDesktop(d); return false }
        if let Some((old, _)) = at.replace((d, n)) { let _ = CloseDesktop(old); }
        true
    })
}
/// True if the input has gone to another desktop than the one this thread is on.
pub fn moved() -> bool {
    let Some(d) = input() else { return true };
    let n = name(d);
    unsafe { let _ = CloseDesktop(d); }
    AT.with_borrow(|at| at.as_ref().is_some_and(|a| a.1 != n))
}
