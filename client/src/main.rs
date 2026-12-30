//! VoidConnect: all your servers in one window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod fleet;
mod keep;
mod keys;

use fleet::{Eye, Fleet};
use keep::{Keep, Server, Settings};
use serde::Deserialize;
use serde_json::json;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tauri::{Manager, State, WebviewWindow};
use vc_proto::{update, ClientMsg, Input, Open, Reply, VideoWish, MAX_CLIPBOARD};
use windows::{core::w, Win32::System::DataExchange::*};

type F<'a> = State<'a, Arc<Fleet>>;
type R<T> = Result<T, String>;
fn e(x: anyhow::Error) -> String { x.to_string() }

#[tauri::command]
fn load(f: F) -> serde_json::Value {
    let d = f.keep.data.lock().unwrap().clone();
    json!({ "servers": d.servers, "settings": d.settings, "said": f.said(), "builtIn": f.keep.built.is_some(), "version": update::version(), "build": update::build() })
}
#[tauri::command]
fn save_settings(f: F, settings: Settings) -> R<()> {
    if !settings.relay_key.is_empty() && vc_proto::pair::normalize(&settings.relay_key).is_none() { return Err("The relay key has 16 letters and digits.".into()) }
    f.keep.change(|d| d.settings = settings).map_err(e)?;
    f.hurry(None);
    Ok(())
}
/// Only what people can change, keys and IDs stay as they are.
#[tauri::command]
fn save_server(f: F, server: Server) -> R<()> {
    let moved = f.keep.change(|d| d.servers.iter_mut().find(|s| s.id == server.id).map(|s| {
        let moved = s.addr != server.addr;
        *s = Server { ident: s.ident.clone(), fingerprint: s.fingerprint.clone(), macs: s.macs.clone(), os: s.os.clone(), ..server.clone() };
        moved
    })).map_err(e)?;
    if moved == Some(true) { f.hurry(Some(&server.id)) }
    Ok(())
}
#[tauri::command]
async fn remove_server(f: F<'_>, id: String) -> R<()> { f.disconnect(&id); f.keep.change(|d| d.servers.retain(|s| s.id != id)).map_err(e) }
#[tauri::command]
async fn pair(f: F<'_>, at: String, code: String, name: String, group: String) -> R<Server> { f.pair(&at, &code, &name, &group).await.map_err(e) }
#[tauri::command]
async fn present(f: F<'_>) -> R<Option<Vec<String>>> { f.present().await.map_err(e) }
#[tauri::command]
async fn connect(f: F<'_>, id: String) -> R<()> { f.connect(&id).map_err(e) }
#[tauri::command]
async fn disconnect(f: F<'_>, id: String) -> R<()> { f.disconnect(&id); Ok(()) }
#[tauri::command]
fn retry(f: F, id: Option<String>) { f.hurry(id.as_deref()) }
#[tauri::command]
fn wake(f: F, id: String) -> R<usize> { f.wake(&id).map_err(e) }

#[tauri::command]
fn look(f: F, id: String, eye: Eye) -> R<()> { f.look(&id, eye).map_err(e) }
#[derive(Deserialize)]
struct Wish { display: u32, w: u32, h: u32, fps: u32, kbps: u32 }
#[tauri::command]
fn wish(f: F, id: String, wish: Option<Wish>) -> R<()> { f.wish(&id, wish.map(|w| VideoWish { display: w.display, max_w: w.w, max_h: w.h, fps: w.fps, kbps: w.kbps })).map_err(e) }
#[tauri::command]
fn ack(f: F, id: String, n: u32) { let _ = f.tell(&id, ClientMsg::Ack(n)); }

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
enum Hand { Move { x: u16, y: u16 }, Button { b: u8, down: bool }, Wheel { x: i32, y: i32 }, Key { scan: u16, ext: bool, down: bool }, Release }
#[tauri::command]
fn input(f: F, id: String, all: Vec<Hand>) {
    let all = all.into_iter().map(|h| match h {
        Hand::Move { x, y } => Input::Move { x, y },
        Hand::Button { b, down } => Input::Button { button: b, down },
        Hand::Wheel { x, y } => Input::Wheel { x, y },
        Hand::Key { scan, ext, down } => Input::Key { scan, ext, down },
        Hand::Release => Input::ReleaseAll,
    }).collect();
    let _ = f.tell(&id, ClientMsg::Input(all));
}
#[tauri::command]
fn act(f: F, id: String, what: String) -> R<()> {
    let m = match what.as_str() {
        "key" => ClientMsg::KeyFrame,
        "cad" => ClientMsg::CtrlAltDel,
        "lock" => ClientMsg::Lock,
        "restart" => ClientMsg::Restart,
        "type" => ClientMsg::TypeText(arboard::Clipboard::new().and_then(|mut c| c.get_text()).map_err(|_| "There is no text in the clipboard.")?),
        _ => return Err("unknown".into()),
    };
    f.tell(&id, m).map_err(e)
}
/// Which server has the keyboard. None gives everything back to Windows.
#[tauri::command]
async fn focus(f: F<'_>, win: WebviewWindow, id: Option<String>, keys: bool) -> R<()> {
    let before = std::mem::replace(&mut *f.front.lock().unwrap(), id.clone());
    match id {
        Some(id) => {
            if before.as_ref() != Some(&id) && f.keep.settings().clipboard { if let Some(t) = tauri::async_runtime::spawn_blocking(clipboard).await.ok().flatten() { let _ = f.tell(&id, ClientMsg::Clipboard(t)); } }
            if keys && f.keep.settings().system_keys {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let fl = f.inner().clone();
                tokio::spawn(async move { while let Some(i) = rx.recv().await { let _ = fl.tell(&id, ClientMsg::Input(vec![i])); } });
                keys::grab(tx, win.hwnd().map_err(|x| x.to_string())?.0 as isize);
            } else { keys::free() }
        }
        None => keys::free(),
    }
    Ok(())
}

#[tauri::command]
async fn modes(f: F<'_>, id: String, display: u32) -> R<Vec<(u32, u32)>> {
    match f.ask(&id, Open::Modes { display }, Duration::from_secs(10)).await.map_err(e)? { Reply::Modes(m) => Ok(m), _ => Err("It gave an odd answer.".into()) }
}
#[tauri::command]
async fn resize(f: F<'_>, id: String, display: u32, w: u32, h: u32) -> R<()> { f.ask(&id, Open::Resize { display, w, h }, Duration::from_secs(20)).await.map(|_| ()).map_err(e) }

/// The build it changes to, or none if it has the newest.
#[tauri::command]
async fn update_server(f: F<'_>, id: String) -> R<Option<u64>> {
    match f.ask(&id, Open::Update, Duration::from_secs(900)).await.map_err(e)? { Reply::Updating { build } => Ok(Some(build)), _ => Ok(None) }
}
async fn newer(f: &Fleet) -> R<Option<update::Manifest>> {
    let key = f.keep.built.as_ref().map(|b| b.update.clone()).filter(|_| update::build() > 0).ok_or("This version was built by hand and doesn’t update itself.")?;
    tauri::async_runtime::spawn_blocking(move || update::newer(&key)).await.map_err(|x| x.to_string())?.map_err(e)
}
/// Build number of a newer client.
#[tauri::command]
async fn newest(f: F<'_>) -> R<Option<u64>> { Ok(newer(&f).await?.map(|m| m.build)) }
/// Closes this one. The installer puts the new one in its place and starts it.
#[tauri::command]
async fn update_client(f: F<'_>) -> R<()> {
    let Some(m) = newer(&f).await? else { return Err("This is the newest version.".into()) };
    let app = f.app.clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<()> {
        let data = update::fetch(&m, update::CLIENT)?;
        // A new folder for each, so that nobody can have put something there before.
        let dir = std::env::temp_dir().join(format!("VoidConnect-{}-{}", m.build, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir)?;
        let exe = dir.join(update::CLIENT);
        std::fs::write(&exe, data)?;
        std::process::Command::new(exe).args(["/S", "/R", "/UPDATE"]).spawn()?;
        Ok(())
    }).await.map_err(|x| x.to_string())?.map_err(e)?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn list(f: F<'_>, id: String, path: String) -> R<Reply> { f.list(&id, path).await.map_err(e) }
#[tauri::command]
async fn download(f: F<'_>, id: String, path: String, t: u32) -> R<String> {
    let to = f.app.path().download_dir().map_err(|x| x.to_string())?;
    f.download(&id, path, to, t).await.map_err(e)
}
#[tauri::command]
async fn upload(f: F<'_>, id: String, from: PathBuf, dir: String, t: u32) -> R<String> { f.upload(&id, from, dir, t).await.map_err(e) }
#[tauri::command]
async fn choose_files() -> Vec<PathBuf> {
    rfd::AsyncFileDialog::new().set_title("Upload files").pick_files().await.unwrap_or_default().into_iter().map(|f| f.path().into()).collect()
}
#[tauri::command]
fn copy(text: String) -> R<()> { arboard::Clipboard::new().and_then(|mut c| c.set_text(text)).map_err(|x| x.to_string()) }
#[tauri::command]
fn ready(win: WebviewWindow) { let _ = win.show(); }

/// Text only, and nothing a password manager marked as secret.
fn clipboard() -> Option<String> {
    unsafe { if IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"))).is_ok() { return None } }
    arboard::Clipboard::new().ok()?.get_text().ok().filter(|t| !t.is_empty() && t.len() <= MAX_CLIPBOARD)
}
/// Carries text between this clipboard and the server in front.
fn carry(f: Arc<Fleet>) {
    let mut seq = unsafe { GetClipboardSequenceNumber() };
    let mut last = None;
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let new = f.clip.lock().unwrap().take();
        if let Some(t) = new {
            if arboard::Clipboard::new().and_then(|mut c| c.set_text(t.clone())).is_ok() { last = Some(t); seq = unsafe { GetClipboardSequenceNumber() }; }
            continue;
        }
        let n = unsafe { GetClipboardSequenceNumber() };
        if n == seq { continue }
        seq = n;
        if !f.keep.settings().clipboard { continue }
        let Some(id) = f.front.lock().unwrap().clone() else { continue };
        if let Some(t) = clipboard() { if last.as_ref() != Some(&t) { let _ = f.tell(&id, ClientMsg::Clipboard(t.clone())); last = Some(t); } }
    }
}

fn main() {
    vc_proto::precise();
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    tauri::async_runtime::set(rt.handle().clone());
    let _in = rt.enter();
    tauri::Builder::default()
        .setup(|app| {
            let dir = match std::env::var_os("VOIDCONNECT_DATA") { Some(d) => PathBuf::from(d), None => app.path().app_config_dir()? };
            let keep = match Keep::open(dir) {
                Ok(k) => Arc::new(k),
                Err(x) => { rfd::MessageDialog::new().set_title("VoidConnect").set_description(x.to_string()).show(); std::process::exit(1) }
            };
            let f = Fleet::new(app.handle().clone(), keep)?;
            app.manage(f.clone());
            std::thread::spawn(move || carry(f));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![load, save_settings, save_server, remove_server, pair, present, connect, disconnect, retry, wake, look, wish, ack, input, act, focus, modes, resize, update_server, newest, update_client, list, download, upload, choose_files, copy, ready])
        .run(tauri::generate_context!())
        .expect("window");
}
