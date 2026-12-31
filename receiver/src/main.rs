//! VoidConnect Receiver: goes on every computer that should be reachable.
mod agent;
mod capture;
mod clip;
mod desk;
mod encode;
mod files;
mod input;
mod service;
mod sps;
mod store;
mod system;
mod update;
mod video;
mod window;

use anyhow::{bail, Result};
use std::{io::Write, path::PathBuf};
use store::{home, Config, Store};
use vc_proto::{pair, route::short_id, RELAY_PORT, RELAY_SESSIONS};
use windows::{
    core::{s, w, HSTRING, PCWSTR},
    Win32::{Foundation::CloseHandle, System::{Com::{CoInitializeEx, COINIT_APARTMENTTHREADED}, Console::{FreeConsole, SetConsoleOutputCP, SetConsoleTitleW}, LibraryLoader::{GetModuleHandleW, GetProcAddress}, Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE}}, UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*}},
};

const HELP: &str = "VoidConnect Receiver

  (nothing)                      install, or show the ID and password
  menu                           all of this as a menu
  install [options]              install or update the service
      --relay ADDRESS --relay-key KEY   sign in at this relay
      --relay-here [ADDRESS]            be the relay, reachable at this public address
      --password PASSWORD               your own password that always works
      --port PORT                       UDP port, normally 47800
  password [--new]               show the ID and password, or make a new one
  password --own PASSWORD        set your own that always works
  password --no-own              remove it
  clients                        list paired devices
  unpair NUMBER                  remove one
  status                         show the ID, relay and last events
  update                         get the newest version now
  uninstall [--forget]           remove the service, with --forget also keys and pairings
  run --data FOLDER              run without installing, for trying it out";

fn main() {
    unsafe {
        // Looked up, as Windows Server 2016 doesn't have it and wouldn't even start the program.
        if let Some(f) = GetModuleHandleW(w!("user32.dll")).ok().and_then(|m| GetProcAddress(m, s!("SetProcessDpiAwarenessContext"))) {
            let f: extern "system" fn(DPI_AWARENESS_CONTEXT) -> i32 = std::mem::transmute(f);
            f(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let _ = SetConsoleOutputCP(65001);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Double-clicked, a crash would only be a window that's gone.
    if args.is_empty() { std::panic::set_hook(Box::new(|p| tell(&format!("VoidConnect crashed. Please pass this on:\n\n{p}")))); }
    if let Err(e) = go(&args) {
        eprintln!("\n{e:#}");
        note(&format!("{e:#}"));
        if args.is_empty() || args.iter().any(|a| a == "--window") { ask("\nPress Enter to close. "); }
        std::process::exit(1);
    }
}
fn opt(args: &[String], name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).filter(|v| !v.starts_with("--")).cloned()
}
fn has(args: &[String], name: &str) -> bool { args.iter().any(|a| a == name) }
fn ask(q: &str) -> String {
    print!("{q}");
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
    s.trim().to_string()
}
fn data() -> Result<Store> { service::private_dir(&home().join("data"))?; Store::open(home().join("data")) }
fn runtime() -> Result<tokio::runtime::Runtime> { Ok(tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?) }

fn go(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("service") => return service::dispatch(),
        Some("version") => { println!("{}", vc_proto::update::version()); return Ok(()) }
        Some("agent") => {
            let s = Store::open(home().join("data"))?;
            let r = runtime()?.block_on(agent::run(Store::open(&s.dir)?, true));
            if let Err(e) = &r { s.log(&format!("Agent: {e:#}")) }
            return r;
        }
        Some("run") => {
            let Some(d) = opt(args, "--data") else { bail!("Say where to keep the data: run --data FOLDER") };
            let s = Store::open(PathBuf::from(d))?;
            let mut c = s.config();
            if let Some(p) = opt(args, "--port") { c.port = p.parse()?; }
            if let (Some(r), Some(k)) = (opt(args, "--relay"), opt(args, "--relay-key")) { c.relay = Some((r, k)); }
            s.set_config(&c)?;
            println!("ID        {}\nPassword  {}", short_id(&s.identity()?.fingerprint()), s.password()?);
            return runtime()?.block_on(agent::run(s, false));
        }
        Some("window") => { let Some(d) = opt(args, "--data") else { bail!("Say where the data is: window --data FOLDER") }; let s = Store::open(PathBuf::from(d))?; s.password()?; return window::show(s, has(args, "--fresh")) }
        Some("help" | "--help" | "-h" | "/?") => { println!("{HELP}"); return Ok(()) }
        _ => {}
    }
    if !unsafe { IsUserAnAdmin() }.as_bool() { return elevate(args) }
    unsafe { let _ = SetConsoleTitleW(w!("VoidConnect Receiver")); }
    match args.iter().map(String::as_str).find(|a| *a != "--window") {
        None if service::is_home() => return look(false),
        None if vc_proto::built_in().is_some() => return setup(),
        None | Some("menu") => menu()?,
        Some("install") => {
            let c = config(args)?;
            install(&c)?;
            println!("{}", card(&data()?)?);
        }
        Some("password") => { let s = data()?; if has(args, "--new") { s.new_password()?; } if let Some(p) = opt(args, "--own") { s.set_own(Some(&p))? } if has(args, "--no-own") { s.set_own(None)? } println!("{}", card(&s)?) }
        Some("clients") => clients(&data()?),
        Some("unpair") => {
            let n: usize = args.iter().find_map(|a| a.parse().ok()).unwrap_or(0);
            match data()?.unpair(n.wrapping_sub(1))? { Some(p) => println!("{} is removed.", p.name), None => bail!("There is no device with that number.") }
        }
        Some("update") => {
            let s = data()?;
            match update::look(&s, true)? {
                Some(m) => { update::install(&s, &m)?; service::ask_for_restart(); println!("Build {} is installed and starts now.", m.build) }
                None => println!("This is the newest version: {}", vc_proto::update::version()),
            }
        }
        Some("status") => status(&data()?)?,
        Some("uninstall") => uninstall(has(args, "--forget"))?,
        Some(x) => bail!("There is no “{x}”.\n\n{HELP}"),
    }
    if has(args, "--window") { ask("\nPress Enter to close. "); }
    Ok(())
}
/// Starts itself again with the Windows question for administrator rights, and stays until that one ends:
/// Windows may drop the question if whoever asked is gone, and a crash would go unnoticed.
fn elevate(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a.contains('"')) { bail!("Quotes don’t work here.") }
    let mut line: Vec<String> = args.iter().map(|a| format!("\"{a}\"")).collect();
    if !args.is_empty() { line.push("--window".into()) }
    let (exe, line) = (HSTRING::from(std::env::current_exe()?.as_os_str()), HSTRING::from(line.join(" ")));
    let mut x = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"), lpFile: PCWSTR(exe.as_ptr()), lpParameters: PCWSTR(line.as_ptr()), nShow: SW_SHOWNORMAL.0, ..Default::default()
    };
    println!("VoidConnect needs administrator rights. Please allow the Windows question. It may wait in the taskbar.");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteExW(&mut x).map_err(|e| anyhow::anyhow!("Windows didn’t start it with administrator rights: {}", e.message()))?;
        if x.hProcess.is_invalid() { return Ok(()) }
        let _ = FreeConsole();
        WaitForSingleObject(x.hProcess, INFINITE);
        let mut code = 0;
        GetExitCodeProcess(x.hProcess, &mut code)?;
        let _ = CloseHandle(x.hProcess);
        // 1 means it said why itself.
        if code > 1 { tell(&format!("VoidConnect closed unexpectedly (code 0x{code:08X}). An antivirus program can do that too.\n\nMore is in {}", log_file().display())) }
    }
    Ok(())
}
/// What the setup did, for when something goes wrong.
fn log_file() -> PathBuf { std::env::temp_dir().join("VoidConnect-setup.log") }
fn note(t: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_file()) { let _ = writeln!(f, "{t}"); }
}
/// A message that needs no console.
fn tell(t: &str) {
    note(t);
    unsafe { MessageBoxW(None, &HSTRING::from(t), w!("VoidConnect Server"), MB_ICONERROR | MB_SETFOREGROUND); }
}
fn check_key(k: &str) -> Result<String> { if pair::normalize(k).is_none() { bail!("“{k}” is not a relay key.") } Ok(k.to_string()) }
/// Starts from what's there, so an update keeps its settings.
fn config(args: &[String]) -> Result<Config> {
    let mut c = data()?.config();
    if let Some(b) = vc_proto::built_in() { c.update = Some(b.update); }
    c.skip = None;
    if let Some(p) = opt(args, "--port") { c.port = p.parse()?; }
    if has(args, "--relay-here") {
        let key = match opt(args, "--relay-key") { Some(k) => check_key(&k)?, None => c.relay_here.clone().unwrap_or_else(pair::new_code) };
        c.relay = Some((format!("127.0.0.1:{RELAY_PORT}"), key.clone()));
        c.relay_here = Some(key);
    } else if let Some(r) = opt(args, "--relay") {
        let Some(k) = opt(args, "--relay-key") else { bail!("The relay needs its key too: --relay-key KEY") };
        c.relay = Some((r, check_key(&k)?));
        c.relay_here = None;
    }
    if let Some(p) = opt(args, "--password") { let s = data()?; s.set_own(Some(&p))?; c.own = s.config().own; }
    Ok(c)
}
/// What people get who double-click the setup: everything by itself, and in the end the ID and password.
fn setup() -> Result<()> {
    let r = (|| {
        let Some(vc_proto::update::Built { relay, key, .. }) = vc_proto::built_in() else { bail!("This setup knows no relay.") };
        let name = std::env::current_exe()?.file_stem().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        note(&format!("Setup {} as {name}, on {:?}", vc_proto::update::version(), sysinfo::System::long_os_version()));
        println!("VoidConnect Server {}\n\nPlease wait a moment.\n", vc_proto::update::version());
        // An update of the relay with the normal setup leaves it the relay.
        let args = if name.contains("relay") || data()?.config().relay_here.is_some() { vec!["--relay-here".to_string(), "--relay-key".into(), key] }
            else { vec!["--relay".into(), relay, "--relay-key".into(), key] };
        install(&config(&args)?)
    })();
    if let Err(e) = r { tell(&format!("The setup stopped.\n\n{e:#}")); std::process::exit(1) }
    note("Installed.");
    look(true)
}
/// The window with the ID and password, without the black one behind it.
fn look(fresh: bool) -> Result<()> {
    unsafe { let _ = FreeConsole(); }
    if let Err(e) = data().and_then(|d| window::show(d, fresh)) { tell(&format!("The window doesn’t open.\n\n{e:#}")); std::process::exit(1) }
    Ok(())
}
fn install(c: &Config) -> Result<()> {
    if c.port < 1024 || c.port == RELAY_PORT || RELAY_SESSIONS.contains(&c.port) { bail!("Port {} can’t be used, take another one.", c.port) }
    let s = data()?;
    s.set_config(c)?;
    s.password()?;
    println!("Installing …");
    service::install(c.port, c.relay_here.is_some())?;
    println!("Done. It starts with Windows from now on.\n");
    if let Some(k) = &c.relay_here {
        println!("This server is the relay. If a router or cloud firewall is in front of it, open there:\n  UDP {RELAY_PORT}, UDP {} to {}\nand for networks that block those: TCP 443, UDP 443, TCP 80\nRelay key for the client and other servers:\n  {k}\n", RELAY_SESSIONS.start(), RELAY_SESSIONS.end());
    }
    Ok(())
}
/// ID and password, the two things a client needs.
fn card(s: &Store) -> Result<String> { Ok(format!("ID:  {}\nPassword:  {}", short_id(&s.identity()?.fingerprint()), s.password()?)) }
fn clients(s: &Store) {
    let all = s.paired();
    if all.is_empty() { println!("No device is paired yet.") }
    for (i, p) in all.iter().enumerate() { println!("  {}  {}  ({})", i + 1, p.name, &p.fingerprint[..16]) }
}
fn status(s: &Store) -> Result<()> {
    let c = s.config();
    println!("ID      {}\nPort    UDP {}", short_id(&s.identity()?.fingerprint()), c.port);
    match (&c.relay_here, &c.relay) { (Some(k), _) => println!("Relay   this server, key {k}"), (_, Some((r, _))) => println!("Relay   {r}"), _ => println!("Relay   none, direct only") }
    println!("Paired  {}\n", s.paired().len());
    let log = std::fs::read_to_string(s.dir.join("log.txt")).unwrap_or_default();
    let l: Vec<_> = log.lines().collect();
    for x in &l[l.len().saturating_sub(12)..] { println!("  {x}") }
    Ok(())
}
fn uninstall(forget: bool) -> Result<()> {
    service::uninstall()?;
    if forget { std::fs::remove_dir_all(home().join("data"))?; println!("VoidConnect is removed, with all keys and pairings.") }
    else { println!("The service is removed. Keys and pairings are still in {}.", home().join("data").display()) }
    println!("You can delete {} yourself.", home().display());
    Ok(())
}
fn menu() -> Result<()> {
    println!("VoidConnect Receiver {}\n", vc_proto::update::version());
    if !service::installed() {
        println!("How will this server be reached?\n");
        println!("  1  It has a public address or an open port. It becomes the relay for all others too.");
        println!("  2  Through a relay that already runs on another server.");
        println!("  3  Only directly by its address, without a relay.\n");
        let mut a: Vec<String> = vec![];
        match ask("1, 2 or 3: ").as_str() {
            "1" => a.push("--relay-here".into()),
            "2" => { a.extend(["--relay".into(), ask("Address of the relay: "), "--relay-key".into(), ask("Relay key: ")]); }
            "3" => {}
            _ => bail!("Nothing was installed."),
        }
        println!();
        install(&config(&a)?)?;
        println!("{}", card(&data()?)?);
        ask("\nPress Enter to close. ");
        return Ok(());
    }
    println!("{}\n", card(&data()?)?);
    loop {
        println!("  1  Make a new password\n  2  Paired devices\n  3  Status\n  4  Update to this version\n  5  Uninstall\n  Enter to close\n");
        let s = data()?;
        let pick = ask("Choose: ");
        println!();
        match pick.as_str() {
            "1" => if ask("Whoever used the old one has to enter it, and their connections end. Type yes: ") == "yes" { s.new_password()?; println!("\n{}", card(&s)?) },
            "2" => {
                clients(&s);
                if !s.paired().is_empty() {
                    let n = ask("\nNumber to remove, or Enter to keep all: ");
                    if let Ok(n) = n.parse::<usize>() { if let Some(p) = s.unpair(n.wrapping_sub(1))? { println!("{} is removed.", p.name) } }
                }
            }
            "3" => status(&s)?,
            "4" => { service::install(s.config().port, s.config().relay_here.is_some())?; println!("Updated.") }
            "5" => if ask("Remove VoidConnect from this server? Type yes: ") == "yes" { uninstall(false)?; ask("\nPress Enter to close. "); return Ok(()) },
            _ => return Ok(()),
        }
        println!();
    }
}
