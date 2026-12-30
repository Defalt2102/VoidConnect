//! File names from the other side are never trusted.
use anyhow::{bail, Context, Result};
use std::{fs::File, path::{Path, PathBuf}};

/// A name without any path, so nothing can land outside the folder.
pub fn clean(name: &str) -> Option<String> {
    let n: String = name.rsplit(['/', '\\']).next()?.chars().filter(|c| !c.is_control() && !r#"<>:"|?*"#.contains(*c)).collect();
    let n = n.trim_end_matches(['.', ' ']).trim_start().to_string();
    let stem = n.split('.').next()?.trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    (!n.is_empty() && n.len() <= 200 && !device).then_some(n)
}
pub fn create_free(dir: &Path, name: &str) -> Result<(File, PathBuf)> {
    let (stem, ext) = match name.rfind('.') { Some(i) if i > 0 => name.split_at(i), _ => (name, "") };
    for i in 0..1000 {
        let p = dir.join(if i == 0 { name.to_string() } else { format!("{stem} ({i}){ext}") });
        match File::options().write(true).create_new(true).open(&p) {
            Ok(f) => return Ok((f, p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("{} can’t be written", p.display())),
        }
    }
    bail!("There are too many files with that name.")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert_eq!(clean("..\\..\\Windows\\evil.dll").as_deref(), Some("evil.dll"));
        assert_eq!(clean("a.txt:stream").as_deref(), Some("a.txtstream"));
        assert_eq!(clean("Bericht für März.pdf").as_deref(), Some("Bericht für März.pdf"));
        for bad in ["..", "", "nul", "COM1.txt", "x/", "..."] { assert_eq!(clean(bad), None, "{bad}") }
    }
    #[test]
    fn never_replaces() {
        let d = std::env::temp_dir().join(format!("vc-files-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let names: Vec<_> = (0..3).map(|_| create_free(&d, "a.tar.gz").unwrap().1.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, ["a.tar.gz", "a.tar (1).gz", "a.tar (2).gz"]);
        std::fs::remove_dir_all(d).unwrap();
    }
}
