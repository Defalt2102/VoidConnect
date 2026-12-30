//! What the receiver keeps: its identity, settings, who is paired, and the open pairing code.
use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{path::{Path, PathBuf}, sync::Mutex, time::{SystemTime, UNIX_EPOCH}};
use vc_proto::{net::Identity, pair};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    pub port: u16,
    /// Address and key of the relay this receiver signs in at.
    pub relay: Option<(String, String)>,
    /// The key when this machine runs the relay.
    pub relay_here: Option<String>,
}
impl Default for Config {
    fn default() -> Self { Self { port: vc_proto::DEFAULT_PORT, relay: None, relay_here: None } }
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Paired { pub name: String, pub fingerprint: String, pub since: u64 }
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Code { pub code: String, pub until: u64 }

pub struct Store { pub dir: PathBuf, lock: Mutex<()> }

pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

/// Below Program Files, where only administrators can put anything.
pub fn home() -> PathBuf { PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or("C:\\Program Files".into())).join("VoidConnect") }

impl Store {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir: dir.as_ref().into(), lock: Mutex::new(()) })
    }
    fn read<T: DeserializeOwned>(&self, f: &str) -> Option<T> {
        serde_json::from_slice(&std::fs::read(self.dir.join(f)).ok()?).ok()
    }
    /// Written beside and then swapped, so a power cut never leaves half a file.
    fn write(&self, f: &str, b: &[u8]) -> Result<()> {
        let (to, part) = (self.dir.join(f), self.dir.join(format!("{f}.new")));
        std::fs::write(&part, b).with_context(|| format!("can’t write {}", part.display()))?;
        std::fs::rename(&part, &to)?;
        Ok(())
    }
    pub fn identity(&self) -> Result<Identity> {
        match std::fs::read(self.dir.join("identity")) {
            Ok(b) => Identity::from_bytes(&b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let i = Identity::new()?;
                self.write("identity", &i.to_bytes())?;
                Ok(i)
            }
            Err(e) => Err(e.into()),
        }
    }
    pub fn config(&self) -> Config { self.read("config.json").unwrap_or_default() }
    pub fn set_config(&self, c: &Config) -> Result<()> { self.write("config.json", &serde_json::to_vec_pretty(c)?) }
    pub fn paired(&self) -> Vec<Paired> { self.read("paired.json").unwrap_or_default() }
    pub fn is_paired(&self, fp: &str) -> bool { self.paired().iter().any(|p| p.fingerprint == fp) }
    pub fn unpair(&self, i: usize) -> Result<Option<Paired>> {
        let _l = self.lock.lock().unwrap();
        let mut all = self.paired();
        if i >= all.len() { return Ok(None) }
        let gone = all.remove(i);
        self.write("paired.json", &serde_json::to_vec_pretty(&all)?)?;
        Ok(Some(gone))
    }
    pub fn open_code(&self, code: Option<String>, secs: u64) -> Result<String> {
        let code = code.unwrap_or_else(pair::new_code);
        anyhow::ensure!(pair::normalize(&code).is_some(), "“{code}” is not a pairing code.");
        self.write("code.json", &serde_json::to_vec(&Code { code: code.clone(), until: now() + secs })?)?;
        Ok(code)
    }
    /// Remembers the client if `proven` says yes to the open code, which then stops working.
    pub fn pair(&self, name: &str, fp: &str, proven: impl Fn(&str) -> bool) -> Result<Option<String>> {
        let _l = self.lock.lock().unwrap();
        let Some(c) = self.read::<Code>("code.json").filter(|c| c.until > now()) else { return Ok(None) };
        if !proven(&c.code) { return Ok(None) }
        let mut all = self.paired();
        all.retain(|p| p.fingerprint != fp);
        all.push(Paired { name: name.chars().filter(|c| !c.is_control()).take(64).collect(), fingerprint: fp.into(), since: now() });
        self.write("paired.json", &serde_json::to_vec_pretty(&all)?)?;
        std::fs::remove_file(self.dir.join("code.json"))?;
        Ok(Some(c.code))
    }
    pub fn log(&self, line: &str) {
        use std::io::Write;
        let _l = self.lock.lock().unwrap();
        let f = self.dir.join("log.txt");
        if std::fs::metadata(&f).is_ok_and(|m| m.len() > 1 << 20) { let _ = std::fs::rename(&f, self.dir.join("log-old.txt")); }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
            let t = now();
            let _ = writeln!(f, "{} {:02}:{:02}:{:02} UTC  {line}", date(t / 86400), t / 3600 % 24, t / 60 % 60, t % 60);
        }
    }
}
/// Days since 1970 as a date (Howard Hinnant's civil_from_days).
fn date(days: u64) -> String {
    let z = days as i64 + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + (m <= 2) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates() { assert_eq!(date(0), "1970-01-01"); assert_eq!(date(20817), "2026-12-30"); }
    #[test]
    fn code_works_once() {
        let d = std::env::temp_dir().join(format!("vc-store-{}", std::process::id()));
        let s = Store::open(&d).unwrap();
        let c = s.open_code(None, 60).unwrap();
        assert!(s.pair("a", "fp", |x| x == "wrong").unwrap().is_none());
        assert!(!s.is_paired("fp"));
        assert!(s.pair("a", "fp", |x| x == c).unwrap().is_some());
        assert!(s.is_paired("fp"));
        assert!(s.pair("b", "fp2", |x| x == c).unwrap().is_none(), "the code worked twice");
        s.open_code(Some(c.clone()), 0).unwrap();
        assert!(s.pair("b", "fp2", |x| x == c).unwrap().is_none(), "an old code worked");
        s.unpair(0).unwrap();
        assert!(!s.is_paired("fp"));
        std::fs::remove_dir_all(d).unwrap();
    }
}
