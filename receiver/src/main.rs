//! VoidConnect Receiver: goes on every computer that should be reachable.
mod agent;
mod capture;
mod desk;
mod encode;
mod files;
mod input;
mod service;
mod store;
mod system;
mod video;

use anyhow::{bail, Result};
use std::{io::Write, path::PathBuf};
use store::{home, Config, Store};
use vc_proto::{pair, route::short_id, RELAY_PORT, RELAY_SESSIONS};
use windows::{
    core::{w, PCWSTR},
    Win32::{System::Console::{SetConsoleOutputCP, SetConsoleTitleW}, UI::{HiDpi::*, Shell::*, WindowsAndMessaging::SW_SHOWNORMAL}},
};

const HELP: &str = "VoidConnect Receiver

  (nothing)                      open the menu
  install [options]              install or update the service
      --relay ADDRESS --relay-key KEY   sign in at this relay
      --relay-here [ADDRESS]            be the relay, reachable at this public address
      --code CODE                       pairing code to accept for the next 24 hours
      --port PORT                       UDP port, normally 47800
  pair                           make a new pairing code
  clients                        list paired devices
  unpair NUMBER                  remove one
  status                         show the ID, relay and last events
  uninstall [--forget]           remove the service, with --forget also keys and pairings
  run --data FOLDER              run without installing, for trying it out";

fn main() {
    unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); let _ = SetConsoleOutputCP(65001); }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = go(&args) {
        eprintln!("\n{e:#}");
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
            println!("ID    {}\nCode  {}", short_id(&s.identity()?.fingerprint()), s.open_code(opt(args, "--code"), 600)?);
            return runtime()?.block_on(agent::run(s, false));
        }
        Some("help" | "--help" | "-h" | "/?") => { println!("{HELP}"); return Ok(()) }
        _ => {}
    }
    if !unsafe { IsUserAnAdmin() }.as_bool() { return elevate(args) }
    unsafe { let _ = SetConsoleTitleW(w!("VoidConnect Receiver")); }
    match args.iter().map(String::as_str).find(|a| *a != "--window") {
        None => menu()?,
        Some("install") => {
            let c = config(args)?;
            install(&c, opt(args, "--code"))?;
        }
        Some("pair") => show_code(&data()?)?,
        Some("clients") => clients(&data()?),
        Some("unpair") => {
            let n: usize = args.iter().find_map(|a| a.parse().ok()).unwrap_or(0);
            match data()?.unpair(n.wrapping_sub(1))? { Some(p) => println!("{} is removed.", p.name), None => bail!("There is no device with that number.") }
        }
        Some("status") => status(&data()?)?,
        Some("uninstall") => uninstall(has(args, "--forget"))?,
        Some(x) => bail!("There is no “{x}”.\n\n{HELP}"),
    }
    if has(args, "--window") { ask("\nPress Enter to close. "); }
    Ok(())
}
/// Starts itself again with the Windows question for administrator rights.
fn elevate(args: &[String]) -> Result<()> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    if args.iter().any(|a| a.contains('"')) { bail!("Quotes don’t work here.") }
    let mut line: Vec<String> = args.iter().map(|a| format!("\"{a}\"")).collect();
    if !args.is_empty() { line.push("--window".into()) }
    let (exe, line) = (wide(&std::env::current_exe()?.to_string_lossy()), wide(&line.join(" ")));
    let r = unsafe { ShellExecuteW(None, w!("runas"), PCWSTR(exe.as_ptr()), PCWSTR(line.as_ptr()), None, SW_SHOWNORMAL) };
    if r.0 as usize <= 32 { bail!("This needs administrator rights.") }
    Ok(())
}
fn check_key(k: &str) -> Result<String> { if pair::normalize(k).is_none() { bail!("“{k}” is not a relay key.") } Ok(k.to_string()) }
/// Starts from what's there, so an update keeps its settings.
fn config(args: &[String]) -> Result<Config> {
    let mut c = data()?.config();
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
    Ok(c)
}
fn install(c: &Config, code: Option<String>) -> Result<()> {
    if c.port < 1024 || c.port == RELAY_PORT || RELAY_SESSIONS.contains(&c.port) { bail!("Port {} can’t be used, take another one.", c.port) }
    let s = data()?;
    s.set_config(c)?;
    let fixed = code.is_some();
    if let Some(k) = code { s.open_code(Some(k), 24 * 3600)?; }
    println!("Installing …");
    service::install(c.port, c.relay_here.is_some())?;
    println!("Done. It starts with Windows from now on.\n");
    if let Some(k) = &c.relay_here {
        println!("This server is the relay. If a router or cloud firewall is in front of it, open there:\n  UDP {RELAY_PORT}, UDP {} to {}\nRelay key for the client and other servers:\n  {k}\n", RELAY_SESSIONS.start(), RELAY_SESSIONS.end());
    }
    if fixed { println!("ID  {}\nThe pairing code you gave works once, within 24 hours.", short_id(&s.identity()?.fingerprint())) } else { show_code(&s)? }
    Ok(())
}
fn show_code(s: &Store) -> Result<()> {
    println!("Enter this in the client under “Add server”:\n\n  ID    {}\n  Code  {}\n\nThe code works once, within 15 minutes.", short_id(&s.identity()?.fingerprint()), s.open_code(None, 900)?);
    Ok(())
}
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
    println!("VoidConnect Receiver {}\n", vc_proto::VERSION);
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
        install(&config(&a)?, None)?;
        ask("\nPress Enter to close. ");
        return Ok(());
    }
    loop {
        println!("  1  Pair a new device\n  2  Paired devices\n  3  Status\n  4  Update to this version\n  5  Uninstall\n  Enter to close\n");
        let s = data()?;
        let pick = ask("Choose: ");
        println!();
        match pick.as_str() {
            "1" => show_code(&s)?,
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
