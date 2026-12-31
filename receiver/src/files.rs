//! Files, always with the rights of whoever is signed in, never with those of the service.
use crate::system;
use anyhow::{bail, Context, Result};
use std::{fs::File, path::{Path, PathBuf}, time::UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vc_proto::{names::{clean, create_free}, send, Entry, Reply};
use windows::{
    core::PWSTR,
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{ImpersonateLoggedOnUser, RevertToSelf},
        Storage::FileSystem::GetLogicalDrives,
        System::RemoteDesktop::WTSQueryUserToken,
        UI::Shell::GetUserProfileDirectoryW,
    },
};

/// Runs `f` as the signed-in user. Without the service we are that user already.
pub async fn as_user<T: Send + 'static>(service: bool, f: impl FnOnce(PathBuf) -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(move || {
        if !service { return f(PathBuf::from(std::env::var_os("USERPROFILE").context("no home folder")?)) }
        struct Back(HANDLE);
        impl Drop for Back { fn drop(&mut self) { unsafe { if RevertToSelf().is_err() { std::process::abort() } let _ = CloseHandle(self.0); } } }
        unsafe {
            let mut t = HANDLE::default();
            if WTSQueryUserToken(system::session(), &mut t).is_err() { bail!("Files need someone to be signed in on the server.") }
            let mut b = [0u16; 520];
            let mut n = b.len() as u32;
            let home = GetUserProfileDirectoryW(t, Some(PWSTR(b.as_mut_ptr())), &mut n).map(|_| PathBuf::from(String::from_utf16_lossy(&b[..n as usize - 1])));
            if let Err(e) = ImpersonateLoggedOnUser(t) { let _ = CloseHandle(t); return Err(e.into()) }
            let _back = Back(t);
            f(home?)
        }
    }).await?
}
fn real(p: &str, home: &Path) -> Result<PathBuf> {
    if let Some(rest) = p.strip_prefix('~') { return Ok(home.join(rest.trim_start_matches(['\\', '/']))) }
    let p = PathBuf::from(p);
    if !p.is_absolute() { bail!("That’s not a full path.") }
    Ok(p)
}
pub async fn list(service: bool, path: String) -> Result<Reply> {
    as_user(service, move |home| {
        if path.is_empty() {
            let d = unsafe { GetLogicalDrives() };
            let entries = (0..26).filter(|i| d >> i & 1 == 1).map(|i| { let p = format!("{}:\\", (b'A' + i as u8) as char); Entry { name: p.clone(), path: p, dir: true, size: 0, modified: 0 } }).collect();
            return Ok(Reply::Listing { path, parent: None, entries });
        }
        let p = real(&path, &home)?;
        let mut entries: Vec<Entry> = std::fs::read_dir(&p).with_context(|| format!("{} can’t be opened", p.display()))?.flatten().take(20_000).filter_map(|e| {
            let m = e.metadata().ok()?;
            Some(Entry { name: e.file_name().to_string_lossy().into(), path: e.path().to_string_lossy().into(), dir: m.is_dir(), size: m.len(), modified: m.modified().ok()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) })
        }).collect();
        entries.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
        Ok(Reply::Listing { parent: Some(p.parent().map(|x| x.to_string_lossy().into()).unwrap_or_default()), path: p.to_string_lossy().into(), entries })
    }).await
}
pub async fn download(service: bool, path: String, w: &mut quinn::SendStream) -> Result<()> {
    let (f, size) = as_user(service, move |home| {
        let p = real(&path, &home)?;
        let f = File::open(&p).with_context(|| format!("{} can’t be opened", p.display()))?;
        let m = f.metadata()?;
        if !m.is_file() { bail!("Only files can be downloaded, not folders.") }
        Ok((f, m.len()))
    }).await?;
    send(w, &Reply::File { size }).await?;
    let mut f = tokio::fs::File::from_std(f).take(size);
    // From here on an answer would end up in the file, so a failure has to end the stream.
    if let Err(e) = copy(&mut f, w).await { let _ = w.reset(1u32.into()); return Err(e) }
    Ok(())
}
pub async fn upload(service: bool, dir: String, name: String, size: u64, r: &mut quinn::RecvStream) -> Result<Reply> {
    let name = clean(&name).context("Windows doesn’t allow that file name.")?;
    let (f, p) = as_user(service, move |home| {
        let d = real(&dir, &home)?;
        if !d.is_dir() { bail!("{} is not a folder", d.display()) }
        create_free(&d, &name)
    }).await?;
    let mut f = tokio::fs::File::from_std(f);
    let got = async { let n = copy(&mut r.take(size), &mut f).await?; f.flush().await?; anyhow::Ok(n) }.await;
    drop(f);
    if !matches!(got, Ok(n) if n == size) {
        let half = p.clone();
        let _ = as_user(service, move |_| Ok(std::fs::remove_file(half)?)).await;
        bail!("The upload broke off.");
    }
    Ok(Reply::Saved { path: p.to_string_lossy().into() })
}
async fn copy(r: &mut (impl tokio::io::AsyncRead + Unpin), w: &mut (impl tokio::io::AsyncWrite + Unpin)) -> Result<u64> {
    let mut b = vec![0u8; 256 * 1024];
    let mut all = 0;
    loop {
        let n = r.read(&mut b).await?;
        if n == 0 { return Ok(all) }
        w.write_all(&b[..n]).await?;
        all += n as u64;
    }
}
