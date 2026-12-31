use anyhow::{bail, Result};
use arboard::{Clipboard, ImageData};
use image::{codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder}, ImageDecoder, ImageEncoder};
use std::{hash::{DefaultHasher, Hash, Hasher}, io::Cursor, path::PathBuf, time::Duration};
use vc_proto::MAX_CLIPBOARD;
use windows::{core::{w, PCWSTR}, Win32::System::DataExchange::*};

/// Pictures are PNG files.
#[derive(Hash)]
pub enum Found { Text(String), Picture(Vec<u8>), Files(Vec<PathBuf>) }
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind { Text, Picture, Files }
impl Found {
    pub fn mark(&self) -> u64 { let mut h = DefaultHasher::new(); self.hash(&mut h); h.finish() }
    /// Files that were copied again can have changed, unless they are the ones that came from the other side.
    pub fn same_as(&self, mark: Option<u64>) -> bool { mark == Some(self.mark()) && !matches!(self, Found::Files(p) if !crate::arrived(p)) }
}

/// Changes with everything that's put into the clipboard.
pub fn seq() -> u32 { unsafe { GetClipboardSequenceNumber() } }
/// What there is, without opening it. Nothing if a password manager marked it as secret.
pub fn kind() -> Option<Kind> {
    let has = |f: u32| unsafe { IsClipboardFormatAvailable(f).is_ok() };
    let named = |n: PCWSTR| has(unsafe { RegisterClipboardFormatW(n) });
    if named(w!("ExcludeClipboardContentFromMonitorProcessing")) { return None }
    // CF_HDROP, CF_UNICODETEXT, CF_DIB, CF_DIBV5. Tables come as text and as a picture of it, there the text is what's meant.
    if has(15) { Some(Kind::Files) } else if has(13) { Some(Kind::Text) } else if has(8) || has(17) || named(w!("PNG")) { Some(Kind::Picture) } else { None }
}
/// Another program can have it open for a moment.
fn patient<T>(mut f: impl FnMut(&mut Clipboard) -> Result<T, arboard::Error>) -> Result<T> {
    let mut last = None;
    for _ in 0..8 {
        match Clipboard::new().and_then(|mut c| f(&mut c)) { Ok(x) => return Ok(x), Err(e @ arboard::Error::ContentNotAvailable) => return Err(e.into()), Err(e) => last = Some(e) }
        std::thread::sleep(Duration::from_millis(30));
    }
    bail!("The clipboard is in use: {}", last.map(|e| e.to_string()).unwrap_or_default())
}
pub fn read() -> Result<Option<Found>> {
    Ok(match kind() {
        Some(Kind::Text) => Some(patient(|c| c.get_text())?).filter(|t| !t.is_empty() && t.len() <= MAX_CLIPBOARD).map(Found::Text),
        Some(Kind::Files) => Some(patient(|c| c.get().file_list())?).filter(|l| !l.is_empty()).map(Found::Files),
        Some(Kind::Picture) => Some(Found::Picture(pack(patient(|c| c.get_image())?)?)),
        None => None,
    })
}
pub fn set(f: &Found) -> Result<()> {
    match f {
        Found::Text(t) => patient(|c| c.set_text(t.clone())),
        Found::Files(p) => patient(|c| c.set().file_list(p)),
        Found::Picture(b) => { let p = unpack(b)?; patient(|c| c.set_image(ImageData { width: p.width, height: p.height, bytes: p.bytes.as_ref().into() })) }
    }
}
/// So that nobody pastes what was there before while the new one is still on its way.
pub fn clear() -> Result<()> { patient(|c| c.clear()) }

fn pack(mut p: ImageData) -> Result<Vec<u8>> {
    // Many programs leave the transparency at zero and mean a solid picture.
    if p.bytes.chunks_exact(4).all(|c| c[3] == 0) { p.bytes.to_mut().chunks_exact_mut(4).for_each(|c| c[3] = 255) }
    let mut b = vec![];
    PngEncoder::new_with_quality(&mut b, CompressionType::Fast, FilterType::Adaptive).write_image(&p.bytes, p.width as u32, p.height as u32, image::ExtendedColorType::Rgba8)?;
    if b.len() as u64 > crate::MAX_PICTURE { bail!("That picture is too big for the shared clipboard.") }
    Ok(b)
}
fn unpack(b: &[u8]) -> Result<ImageData<'static>> {
    let d = PngDecoder::new(Cursor::new(b))?;
    let (w, h) = d.dimensions();
    if w as u64 * h as u64 > 120_000_000 { bail!("That picture is too big.") }
    let p = image::DynamicImage::from_decoder(d)?.into_rgba8();
    Ok(ImageData { width: w as usize, height: h as usize, bytes: p.into_raw().into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    // One test, as there is only one clipboard.
    #[test]
    fn round_trips() {
        let (w, h) = (37usize, 21usize);
        let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % 256) as u8, (i / w * 11) as u8, 200, 255]).collect();
        let png = pack(ImageData { width: w, height: h, bytes: px.clone().into() }).unwrap();
        let before = seq();
        set(&Found::Picture(png.clone())).unwrap();
        assert!(seq() != before && kind() == Some(Kind::Picture));
        let Some(Found::Picture(back)) = read().unwrap() else { panic!("no picture") };
        assert!(unpack(&back).unwrap().bytes[..] == px[..], "pixels");
        assert!(Found::Picture(back).same_as(Some(Found::Picture(png).mark())), "doesn't go back and forth");

        let mut clear_px = px.clone();
        clear_px.chunks_exact_mut(4).for_each(|c| c[3] = 0);
        assert!(unpack(&pack(ImageData { width: w, height: h, bytes: clear_px.into() }).unwrap()).unwrap().bytes[..] == px[..], "solid");

        let d = std::env::temp_dir().join(format!("vc-board-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("März 1.txt");
        std::fs::write(&f, "x").unwrap();
        set(&Found::Files(vec![f.clone()])).unwrap();
        assert_eq!(kind(), Some(Kind::Files));
        let Some(Found::Files(l)) = read().unwrap() else { panic!("no files") };
        assert_eq!(std::fs::canonicalize(&l[0]).unwrap(), std::fs::canonicalize(&f).unwrap());
        std::fs::remove_dir_all(d).unwrap();

        set(&Found::Text("Grüße".into())).unwrap();
        assert!(matches!(read().unwrap(), Some(Found::Text(t)) if t == "Grüße"));
        clear().unwrap();
        assert_eq!(kind(), None);
    }
}
