//! The Windows service. It runs as the system and keeps one agent alive in the session that has the screen,
//! so the sign-in screen works too. The relay, if this machine is one, lives here and survives a change of session.
use crate::{store::{home, Store}, update};
use anyhow::{bail, Result};
use std::{ffi::OsString, os::windows::ffi::OsStrExt, path::Path, sync::mpsc, time::{Duration, Instant}};
use windows::{
    core::{s, w, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        Security::*,
        System::{JobObjects::*, LibraryLoader::*, RemoteDesktop::WTSGetActiveConsoleSessionId, Threading::*},
    },
};
use windows_service::{
    define_windows_service, service::*, service_control_handler::{self, ServiceControlHandlerResult}, service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
};

pub const NAME: &str = "VoidConnect";
const STOP: PCWSTR = w!("Global\\VoidConnectStop");
const SAS: PCWSTR = w!("Global\\VoidConnectSas");
const AGAIN: PCWSTR = w!("Global\\VoidConnectAgain");

struct Owned(HANDLE);
impl Drop for Owned { fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } } }
unsafe impl Send for Owned {}

/// In the agent: waits for the service to say stop. Without the service, for Ctrl+C.
pub async fn told_to_stop() {
    let ev = unsafe { OpenEventW(SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000), false, STOP) }.ok().map(Owned);
    match ev {
        Some(e) => loop {
            if unsafe { WaitForSingleObject(e.0, 0) } == WAIT_OBJECT_0 { return }
            tokio::time::sleep(Duration::from_millis(100)).await;
        },
        None => std::future::pending().await,
    }
}
/// Only the service may press Ctrl+Alt+Del, so the agent asks it to.
pub fn ask_for_sas() -> bool { ring(SAS) }
/// After an update, so that the new version takes over.
pub fn ask_for_restart() -> bool { ring(AGAIN) }
fn ring(name: PCWSTR) -> bool { unsafe { OpenEventW(EVENT_MODIFY_STATE, false, name).map(Owned).is_ok_and(|e| SetEvent(e.0).is_ok()) } }
fn press_sas() {
    unsafe {
        if let Ok(l) = LoadLibraryExW(w!("sas.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) {
            if let Some(f) = GetProcAddress(l, s!("SendSAS")) { std::mem::transmute::<_, unsafe extern "system" fn(BOOL32)>(f)(0) }
        }
    }
}
type BOOL32 = i32;

struct Agent { process: Owned, session: u32 }
fn start_agent(job: &Owned, session: u32) -> Result<Agent> {
    unsafe {
        let mut own = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own)?;
        let own = Owned(own);
        let mut t = HANDLE::default();
        DuplicateTokenEx(own.0, TOKEN_ALL_ACCESS, None, SecurityIdentification, TokenPrimary, &mut t)?;
        let t = Owned(t);
        SetTokenInformation(t.0, TokenSessionId, &session as *const _ as _, 4)?;
        let exe = std::env::current_exe()?;
        let app: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
        let mut line: Vec<u16> = format!("\"{}\" agent", exe.display()).encode_utf16().chain([0]).collect();
        let mut desk: Vec<u16> = "winsta0\\default".encode_utf16().chain([0]).collect();
        let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(desk.as_mut_ptr()), ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessAsUserW(Some(t.0), PCWSTR(app.as_ptr()), Some(PWSTR(line.as_mut_ptr())), None, None, false, CREATE_NO_WINDOW | CREATE_SUSPENDED, None, None, &si, &mut pi)?;
        let (process, thread) = (Owned(pi.hProcess), Owned(pi.hThread));
        // If the service dies, the agent goes with it.
        let _ = AssignProcessToJobObject(job.0, process.0);
        ResumeThread(thread.0);
        Ok(Agent { process, session })
    }
}
define_windows_service!(ffi_main, service_main);
pub fn dispatch() -> Result<()> { Ok(service_dispatcher::start(NAME, ffi_main)?) }

fn service_main(_: Vec<OsString>) {
    if let Err(e) = work() { if let Ok(s) = Store::open(home().join("data")) { s.log(&format!("Service: {e:#}")) } }
}
fn work() -> Result<()> {
    let store = Store::open(home().join("data"))?;
    // The changing password stays the same over an update, or it would lock people out who were asked to do it.
    let (updated, mut pending) = update::started(&store);
    if !updated { store.new_password()?; }
    let began = Instant::now();
    let (tx, rx) = mpsc::channel();
    let status = service_control_handler::register(NAME, move |c| match c {
        ServiceControl::Stop | ServiceControl::Shutdown => { let _ = tx.send(()); ServiceControlHandlerResult::NoError }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    let say = |s, a| status.set_service_status(ServiceStatus { service_type: ServiceType::OWN_PROCESS, current_state: s, controls_accepted: a, exit_code: ServiceExitCode::Win32(0), checkpoint: 0, wait_hint: Duration::from_secs(5), process_id: None });
    say(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN)?;
    unsafe {
        // The default protection of these lets only the system and administrators touch them.
        let stop = Owned(CreateEventW(None, true, false, STOP)?);
        let sas = Owned(CreateEventW(None, false, false, SAS)?);
        let again = Owned(CreateEventW(None, false, false, AGAIN)?);
        let job = Owned(CreateJobObjectW(None, None)?);
        let mut l = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        l.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, &l as *const _ as _, size_of_val(&l) as u32)?;
        let relay = store.config().relay_here.map(|key| -> Result<_> {
            let rt = tokio::runtime::Runtime::new()?;
            let id = Store::open(store.dir.join("relay"))?.identity()?;
            let log = Store::open(&store.dir)?;
            rt.spawn(async move { if let Err(e) = vc_relay::run(id, key, vc_proto::RELAY_PORT).await { log.log(&format!("Relay stopped: {e:#}")) } });
            Ok(rt)
        }).transpose()?;
        let mut agent: Option<Agent> = None;
        let (mut fails, mut rest) = (0u32, 0u32);
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) { Err(mpsc::RecvTimeoutError::Timeout) => {} _ => break }
            if WaitForSingleObject(sas.0, 0) == WAIT_OBJECT_0 { press_sas() }
            if WaitForSingleObject(again.0, 0) == WAIT_OBJECT_0 {
                if let Some(a) = &agent { end(a, &stop) }
                // Ending without a word counts as a crash, and after one Windows starts the service again.
                std::process::exit(1);
            }
            if let Some(p) = &pending {
                if fails >= 5 { if let Some(a) = &agent { end(a, &stop) } update::back(&store, p) }
                if began.elapsed() > Duration::from_secs(60) && agent.is_some() && fails == 0 { update::proven(&store); pending = None; }
            }
            let now = WTSGetActiveConsoleSessionId();
            if let Some(a) = &agent {
                let dead = WaitForSingleObject(a.process.0, 0) == WAIT_OBJECT_0;
                if !dead && (a.session == now || now == u32::MAX) { continue }
                if !dead { end(a, &stop) } else { fails += 1; rest = (fails * 5).min(100); }
                agent = None;
            }
            if rest > 0 { rest -= 1; continue }
            // No session for a moment while users change.
            if now == u32::MAX { continue }
            let _ = ResetEvent(stop.0);
            match start_agent(&job, now) {
                Ok(a) => agent = Some(a),
                Err(e) => { fails += 1; rest = 50; if fails < 5 { store.log(&format!("The agent doesn’t start: {e:#}")) } }
            }
        }
        if let Some(a) = &agent { end(a, &stop) }
        if let Some(r) = relay { r.shutdown_background() }
    }
    say(ServiceState::Stopped, ServiceControlAccept::empty())?;
    Ok(())
}
unsafe fn end(a: &Agent, stop: &Owned) {
    let _ = SetEvent(stop.0);
    if WaitForSingleObject(a.process.0, 2500) != WAIT_OBJECT_0 { let _ = TerminateProcess(a.process.0, 0); let _ = WaitForSingleObject(a.process.0, 1000); }
}

fn system32(exe: &str, args: &[&str]) -> Result<()> {
    let sys = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into());
    let o = std::process::Command::new(format!("{sys}\\System32\\{exe}")).args(args).output()?;
    if !o.status.success() { bail!("{exe} failed: {}", String::from_utf8_lossy(&o.stdout).trim()) }
    Ok(())
}
pub fn installed() -> bool {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).and_then(|m| m.open_service(NAME, ServiceAccess::QUERY_STATUS)).is_ok()
}
pub fn running() -> bool {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).and_then(|m| m.open_service(NAME, ServiceAccess::QUERY_STATUS)?.query_status()).is_ok_and(|s| s.current_state == ServiceState::Running)
}
pub fn stop() -> Result<()> {
    let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let s = m.open_service(NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP)?;
    if s.query_status()?.current_state != ServiceState::Stopped { let _ = s.stop(); }
    for _ in 0..80 {
        if s.query_status()?.current_state == ServiceState::Stopped { std::thread::sleep(Duration::from_millis(300)); return Ok(()) }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("The service doesn’t stop.")
}
pub fn start() -> Result<()> {
    let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    Ok(m.open_service(NAME, ServiceAccess::START)?.start::<&str>(&[])?)
}
/// Folder that only the system and administrators can read, as the keys are in there.
pub fn private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    system32("icacls.exe", &[&dir.to_string_lossy(), "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"])
}
fn exe() -> std::path::PathBuf { home().join("VoidConnect-Receiver.exe") }
/// Whether this is the installed one and not the setup.
pub fn is_home() -> bool { std::env::current_exe().is_ok_and(|e| e.to_string_lossy().eq_ignore_ascii_case(&exe().to_string_lossy())) }
fn shortcut() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("ProgramData").unwrap_or("C:\\ProgramData".into())).join("Microsoft\\Windows\\Start Menu\\Programs\\VoidConnect Server.lnk")
}
fn make_shortcut() -> Result<()> {
    use windows::{core::{Interface, HSTRING}, Win32::{System::Com::*, UI::Shell::{IShellLinkW, ShellLink}}};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&HSTRING::from(exe().as_os_str()))?;
        l.SetDescription(w!("Shows the ID and password of this server"))?;
        l.cast::<IPersistFile>()?.Save(&HSTRING::from(shortcut().as_os_str()), true)?;
    }
    Ok(())
}
pub fn install(port: u16, relay: bool) -> Result<()> {
    let exe = exe();
    let me = std::env::current_exe()?;
    if installed() { stop()? }
    if !is_home() {
        // Its window may still be open. Windows lets a running program be renamed, but not replaced.
        let old = exe.with_extension("old");
        let _ = std::fs::remove_file(&old);
        if exe.exists() { let _ = std::fs::rename(&exe, &old); }
        if let Err(e) = std::fs::copy(&me, &exe) {
            let _ = std::fs::rename(&old, &exe);
            let _ = start();
            return Err(e.into());
        }
        let _ = std::fs::remove_file(&old);
    }
    let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    if !installed() {
        let s = m.create_service(&ServiceInfo {
            name: NAME.into(), display_name: "VoidConnect Receiver".into(), service_type: ServiceType::OWN_PROCESS, start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal, executable_path: exe.clone(), launch_arguments: vec!["service".into()], dependencies: vec![], account_name: None, account_password: None,
        }, ServiceAccess::CHANGE_CONFIG)?;
        s.set_description("Lets your paired devices see and control this computer.")?;
        system32("sc.exe", &["failure", NAME, "reset=", "86400", "actions=", "restart/2000/restart/5000/restart/30000"])?;
    }
    let _ = system32("netsh.exe", &["advfirewall", "firewall", "delete", "rule", "name=VoidConnect"]);
    let r = vc_proto::RELAY_SESSIONS;
    let ports = if relay { format!("{port},{},{}-{}", vc_proto::RELAY_PORT, r.start(), r.end()) } else { port.to_string() };
    system32("netsh.exe", &["advfirewall", "firewall", "add", "rule", "name=VoidConnect", "dir=in", "action=allow", "protocol=UDP", &format!("localport={ports}"), &format!("program={}", exe.display())])?;
    let _ = system32("netsh.exe", &["advfirewall", "firewall", "delete", "rule", "name=VoidConnect strict networks"]);
    if relay {
        for (proto, ports) in [("UDP", "443".to_string()), ("TCP", format!("443,80,{}", vc_proto::RELAY_PORT))] {
            system32("netsh.exe", &["advfirewall", "firewall", "add", "rule", "name=VoidConnect strict networks", "dir=in", "action=allow", &format!("protocol={proto}"), &format!("localport={ports}"), &format!("program={}", exe.display())])?;
        }
    }
    // Handy, but nothing depends on it.
    let _ = make_shortcut();
    start()
}
pub fn uninstall() -> Result<()> {
    if installed() {
        stop()?;
        ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?.open_service(NAME, ServiceAccess::DELETE)?.delete()?;
    }
    let _ = system32("netsh.exe", &["advfirewall", "firewall", "delete", "rule", "name=VoidConnect"]);
    let _ = system32("netsh.exe", &["advfirewall", "firewall", "delete", "rule", "name=VoidConnect strict networks"]);
    let _ = std::fs::remove_file(shortcut());
    Ok(())
}
