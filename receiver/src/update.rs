//! Puts the newest release in the place of this program. ID, passwords and settings are in another folder and stay.
//! A version that doesn't keep running is taken back by itself.
use crate::{service, store::{home, Config, Store}};
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, process::{Command, Stdio}, sync::Mutex, time::{Duration, Instant}};
use vc_proto::update::{self as release, Manifest};

/// Remembered from the change until the new version has proven itself.
#[derive(Serialize, Deserialize, Debug)]
pub struct Pending { build: u64, old: PathBuf, tries: u32 }
const NOTE: &str = "updated.json";
static ONE: Mutex<()> = Mutex::new(());

/// A newer release, if there is one. By itself it doesn't take one again that didn't run here.
pub fn look(store: &Store, asked: bool) -> Result<Option<Manifest>> {
    let c = store.config();
    let Some(key) = c.update else { bail!("This server was set up without updates. Run the newest setup there once.") };
    Ok(release::newer(&key)?.filter(|m| asked || c.skip != Some(m.build)))
}
/// Afterwards `service::ask_for_restart` starts it.
pub fn install(store: &Store, m: &Manifest) -> Result<()> {
    let _one = ONE.try_lock().map_err(|_| anyhow::anyhow!("An update is already on its way."))?;
    if !service::is_home() { bail!("Only the installed server can update itself.") }
    let data = release::fetch(m, release::SERVER)?;
    let exe = std::env::current_exe()?;
    let (new, old) = (exe.with_file_name("VoidConnect-new.exe"), exe.with_extension(format!("old-{}", release::build())));
    std::fs::write(&new, data)?;
    let tried = starts(&new, m.build);
    if let Err(e) = tried { let _ = std::fs::remove_file(&new); return Err(e) }
    let _ = std::fs::remove_file(&old);
    store.save(NOTE, &Pending { build: m.build, old: old.clone(), tries: 0 })?;
    // Windows lets a running program be renamed, but not replaced.
    let r = std::fs::rename(&exe, &old).and_then(|_| std::fs::rename(&new, &exe).inspect_err(|_| { let _ = std::fs::rename(&old, &exe); }));
    if let Err(e) = r { store.forget(NOTE); return Err(e.into()) }
    store.log(&format!("Updated from build {} to {}", release::build(), m.build));
    Ok(())
}
/// Whether Windows runs it at all, before anything depends on it.
fn starts(exe: &std::path::Path, build: u64) -> Result<()> {
    let mut p = Command::new(exe).arg("version").stdout(Stdio::piped()).stdin(Stdio::null()).stderr(Stdio::null()).spawn()?;
    let t = Instant::now();
    while p.try_wait()?.is_none() {
        if t.elapsed() > Duration::from_secs(20) { let _ = p.kill(); bail!("The new version doesn’t start.") }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = String::from_utf8_lossy(&p.wait_with_output()?.stdout).trim().to_string();
    ensure!(release::build_in(&out) == build, "The new version doesn’t start.");
    Ok(())
}
/// At the start of the service. Says whether this start is because of an update, and what to watch if it's a new version.
pub fn started(store: &Store) -> (bool, Option<Pending>) {
    let Some(mut p) = store.load::<Pending>(NOTE) else { return (false, None) };
    // The one from before is back.
    if p.build != release::build() { store.forget(NOTE); return (true, None) }
    p.tries += 1;
    if p.tries > 3 { back(store, &p) }
    let _ = store.save(NOTE, &p);
    (true, Some(p))
}
pub fn proven(store: &Store) {
    store.forget(NOTE);
    // One whose window is still open stays until the next time.
    for f in std::fs::read_dir(home()).into_iter().flatten().flatten() {
        let n = f.file_name().to_string_lossy().to_lowercase();
        if n.contains(".old") || n == "voidconnect-new.exe" || n.ends_with(".bad") { let _ = std::fs::remove_file(f.path()); }
    }
}
/// Back to the version before. Ends this program, and Windows starts the service again.
pub fn back(store: &Store, p: &Pending) -> ! {
    store.log(&format!("Build {} doesn’t keep running, so the one before is back", p.build));
    if let Ok(exe) = std::env::current_exe() {
        let bad = exe.with_extension("bad");
        let _ = std::fs::remove_file(&bad);
        if p.old.exists() && std::fs::rename(&exe, &bad).is_ok() && std::fs::rename(&p.old, &exe).is_err() { let _ = std::fs::rename(&bad, &exe); }
    }
    let _ = store.set_config(&Config { skip: Some(p.build), ..store.config() });
    std::process::exit(1)
}
