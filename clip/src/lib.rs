//! What both sides do with their clipboard: read it, fill it, and carry files between them.
#[cfg(windows)]
mod board;
#[cfg(windows)]
pub use board::*;

use anyhow::{bail, Context, Result};
use std::{collections::HashSet, future::Future, path::{Path, PathBuf}, time::{Duration, SystemTime}};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use vc_proto::{names::{clean, create_free}, ClipItem};

pub const MAX_PICTURE: u64 = 64 << 20;
const MAX_ITEMS: usize = 10_000;
/// Files wait here until they are pasted.
const FOLDER: &str = "VoidConnect-Clipboard";

/// A file or folder here, and what the other side is told about it.
#[derive(Debug)]
pub struct Source { pub item: ClipItem, pub from: PathBuf }

/// Everything below the copied files and folders. Links aren't followed, they could lead in circles.
pub fn collect(paths: &[PathBuf]) -> Result<Vec<Source>> {
    let (mut all, mut names) = (vec![], HashSet::new());
    for p in paths {
        let name = p.file_name().context("A whole drive can’t be copied.")?.to_string_lossy().to_string();
        let m = std::fs::metadata(p).with_context(|| format!("{} can’t be read", p.display()))?;
        // Search results can have the same name twice.
        let (stem, ext) = match name.rfind('.') { Some(i) if i > 0 => name.split_at(i), _ => (&name[..], "") };
        let free = (0..).map(|i| if i == 0 { name.clone() } else { format!("{stem} ({i}){ext}") }).find(|n| names.insert(n.to_lowercase())).unwrap();
        let mut left = vec![(p.clone(), free, m.is_dir(), m.len())];
        while let Some((from, path, dir, len)) = left.pop() {
            if all.len() >= MAX_ITEMS { bail!("That’s more than {MAX_ITEMS} files. Pack them into one first.") }
            if dir {
                for e in std::fs::read_dir(&from).with_context(|| format!("{} can’t be opened", from.display()))? {
                    let e = e?;
                    let t = e.file_type()?;
                    if t.is_symlink() { continue }
                    left.push((e.path(), format!("{path}/{}", e.file_name().to_string_lossy()), t.is_dir(), if t.is_dir() { 0 } else { e.metadata()?.len() }));
                }
            }
            all.push(Source { item: ClipItem { path, dir, size: if dir { 0 } else { len } }, from });
        }
    }
    Ok(all)
}
pub fn total(items: &[ClipItem]) -> Result<u64> { items.iter().try_fold(0u64, |a, i| a.checked_add(i.size)).context("odd sizes") }
/// Copied files and folders themselves, without what's in them.
pub fn count(items: &[ClipItem]) -> usize { items.iter().filter(|i| !i.path.contains('/')).count() }
/// Names from the other side, so nothing may lead out of the folder.
fn inside(path: &str) -> Result<PathBuf> { path.split('/').map(|c| clean(c).with_context(|| format!("Windows doesn’t allow the name {c}"))).collect() }

/// A new folder for what arrives. Older ones are gone after a while, as nobody says when something was pasted.
pub fn folder(temp: &Path) -> Result<PathBuf> {
    let all = temp.join(FOLDER);
    std::fs::create_dir_all(&all).with_context(|| format!("{} can’t be written", all.display()))?;
    for e in std::fs::read_dir(&all)?.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(3 * 3600));
        if old && e.file_type().is_ok_and(|t| t.is_dir()) { let _ = std::fs::remove_dir_all(e.path()); }
    }
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_micros();
    let d = all.join(format!("{now:x}-{:x}", std::process::id()));
    std::fs::create_dir(&d)?;
    Ok(d)
}
/// Whether these came from the other side.
pub fn arrived(paths: &[PathBuf]) -> bool { paths.iter().any(|p| p.components().any(|c| c.as_os_str() == FOLDER)) }

/// Makes the folders, says where the files go, and what belongs into the clipboard afterwards.
pub fn lay_out(dir: &Path, items: &[ClipItem]) -> Result<(Vec<(PathBuf, u64)>, Vec<PathBuf>)> {
    if items.is_empty() || items.len() > MAX_ITEMS { bail!("odd number of files") }
    let (mut files, mut top) = (vec![], vec![]);
    for i in items {
        let to = dir.join(inside(&i.path)?);
        if !i.path.contains('/') { top.push(to.clone()) }
        std::fs::create_dir_all(if i.dir { &to } else { to.parent().context("odd name")? }).with_context(|| format!("{} can’t be written", to.display()))?;
        if !i.dir { files.push((to, i.size)) }
    }
    if top.is_empty() { bail!("odd names") }
    Ok((files, top))
}
pub fn create(to: &Path) -> Result<std::fs::File> {
    let name = to.file_name().context("odd name")?.to_string_lossy();
    let (f, at) = create_free(to.parent().context("odd name")?, &name)?;
    if at != to { bail!("{name} is there twice") }
    Ok(f)
}

/// All files one after the other, as both sides know the sizes.
pub async fn give<Fut: Future<Output = Result<std::fs::File>>>(list: &[Source], w: &mut (impl AsyncWrite + Unpin), open: impl Fn(PathBuf) -> Fut, mut tell: impl FnMut(u64)) -> Result<()> {
    let mut done = 0;
    for s in list.iter().filter(|s| !s.item.dir) {
        let mut f = tokio::fs::File::from_std(open(s.from.clone()).await?);
        copy(&mut f, w, s.item.size, &mut done, &mut tell).await.with_context(|| s.item.path.clone())?;
    }
    Ok(())
}
pub async fn take<Fut: Future<Output = Result<std::fs::File>>>(files: Vec<(PathBuf, u64)>, r: &mut (impl AsyncRead + Unpin), create: impl Fn(PathBuf) -> Fut, mut tell: impl FnMut(u64)) -> Result<()> {
    let mut done = 0;
    for (to, size) in files {
        let mut f = tokio::fs::File::from_std(create(to).await?);
        copy(r, &mut f, size, &mut done, &mut tell).await?;
        f.flush().await?;
    }
    Ok(())
}
async fn copy(r: &mut (impl AsyncRead + Unpin), w: &mut (impl AsyncWrite + Unpin), size: u64, done: &mut u64, tell: &mut impl FnMut(u64)) -> Result<()> {
    let mut b = vec![0u8; size.min(256 * 1024) as usize];
    let mut left = size;
    while left > 0 {
        let most = b.len().min(left as usize);
        let n = r.read(&mut b[..most]).await?;
        if n == 0 { bail!("It broke off, or a file changed meanwhile.") }
        w.write_all(&b[..n]).await?;
        left -= n as u64;
        *done += n as u64;
        tell(*done);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(path: &str, dir: bool) -> ClipItem { ClipItem { path: path.into(), dir, size: 0 } }
    #[tokio::test]
    async fn there_and_back() {
        let t = std::env::temp_dir().join(format!("vc-clip-{}", std::process::id()));
        for d in ["a/Fotos/März", "b", "a/Fotos/leer"] { std::fs::create_dir_all(t.join(d)).unwrap() }
        let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        for (f, d) in [("a/x.txt", &b"eins"[..]), ("b/x.txt", b"zwei"), ("a/Fotos/März/1.bin", &big), ("a/Fotos/nichts", b"")] { std::fs::write(t.join(f), d).unwrap() }
        let list = collect(&[t.join("a/x.txt"), t.join("b/x.txt"), t.join("a/Fotos")]).unwrap();
        let items: Vec<_> = list.iter().map(|s| s.item.clone()).collect();
        assert_eq!((total(&items).unwrap(), count(&items)), (700_008, 3));
        let mut line = vec![];
        give(&list, &mut line, |p| async move { Ok(std::fs::File::open(p)?) }, |_| {}).await.unwrap();
        let to = folder(&t).unwrap();
        let (files, top) = lay_out(&to, &items).unwrap();
        assert!(arrived(&top) && !arrived(&[t.join("a/x.txt")]));
        let mut seen = 0;
        take(files, &mut &line[..], |p| async move { create(&p) }, |n| seen = n).await.unwrap();
        assert_eq!(seen, 700_008);
        assert_eq!(top, [to.join("x.txt"), to.join("x (1).txt"), to.join("Fotos")]);
        assert_eq!(std::fs::read(to.join("x (1).txt")).unwrap(), b"zwei");
        assert!(std::fs::read(to.join("Fotos/März/1.bin")).unwrap() == big && to.join("Fotos/leer").is_dir() && to.join("Fotos/nichts").is_file());
        // A line that ends too early must not pass as a whole file.
        let to = folder(&t).unwrap();
        assert!(take(lay_out(&to, &items).unwrap().0, &mut &line[..line.len() - 1], |p| async move { create(&p) }, |_| {}).await.is_err());
        std::fs::remove_dir_all(t).unwrap();
    }
    #[test]
    fn stays_inside() {
        let t = std::env::temp_dir().join(format!("vc-clip-in-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        for bad in ["../x", "a/../../x", "", "/x", "a//b", "nul", "a/COM1.txt"] { assert!(lay_out(&t, &[item(bad, false)]).is_err(), "{bad}") }
        let (f, _) = lay_out(&t, &[item("C:\\Windows\\x.dll", false)]).unwrap();
        assert_eq!(f[0].0, t.join("x.dll"));
        assert!(lay_out(&t, &[]).is_err() && lay_out(&t, &[item("a/b", false)]).is_err());
        std::fs::remove_dir_all(t).unwrap();
    }
}
