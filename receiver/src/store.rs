//! What the receiver keeps: its identity, settings, who is paired, and its password.
use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{path::{Path, PathBuf}, sync::Mutex, time::{SystemTime, UNIX_EPOCH}};
use vc_proto::{net::Identity, pair};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub port: u16,
    /// Address and key of the relay this receiver signs in at.
    pub relay: Option<(String, String)>,
    /// The key when this machine runs the relay.
    pub relay_here: Option<String>,
    /// The changing one: new at every start of the service and whenever someone asks for it.
    pub password: String,
    /// Key of the one set by hand, which always works. The password itself isn't kept.
    pub own: Option<String>,
    /// Key that updates have to be signed with, from the setup.
    pub update: Option<String>,
    /// A build that didn't keep running here.
    pub skip: Option<u64>,
}
impl Default for Config {
    fn default() -> Self { Self { port: vc_proto::DEFAULT_PORT, relay: None, relay_here: None, password: String::new(), own: None, update: None, skip: None } }
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Paired {
    pub name: String,
    pub fingerprint: String,
    pub since: u64,
    /// Which password let it in. Once that one has changed, it has to enter the new one.
    #[serde(default)]
    pub by: String,
}
fn hex(b: &[u8]) -> String { b.iter().map(|b| format!("{b:02x}")).collect() }
fn tag(key: &[u8]) -> String { vc_proto::net::fingerprint(key)[..16].into() }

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
    pub fn load<T: DeserializeOwned>(&self, f: &str) -> Option<T> { self.read(f) }
    pub fn save(&self, f: &str, x: &impl Serialize) -> Result<()> { self.write(f, &serde_json::to_vec_pretty(x)?) }
    pub fn forget(&self, f: &str) { let _ = std::fs::remove_file(self.dir.join(f)); }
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
    /// Whoever may come in without a password right now.
    pub fn paired(&self) -> Vec<Paired> {
        let good: Vec<String> = self.keys().iter().map(|k| tag(k)).collect();
        let mut all: Vec<Paired> = self.read("paired.json").unwrap_or_default();
        all.retain(|p| good.contains(&p.by));
        all
    }
    /// Of the changing password and of the own one, if there is one.
    fn keys(&self) -> Vec<Vec<u8>> {
        let c = self.config();
        let own = c.own.map(|o| (0..o.len() / 2).filter_map(|i| u8::from_str_radix(o.get(i * 2..i * 2 + 2)?, 16).ok()).collect::<Vec<u8>>()).filter(|k| k.len() == 32);
        pair::key_of_code(&c.password).into_iter().chain(own).collect()
    }
    pub fn is_paired(&self, fp: &str) -> bool { self.paired().iter().any(|p| p.fingerprint == fp) }
    pub fn unpair(&self, i: usize) -> Result<Option<Paired>> {
        let _l = self.lock.lock().unwrap();
        let mut all = self.paired();
        if i >= all.len() { return Ok(None) }
        let gone = all.remove(i);
        self.write("paired.json", &serde_json::to_vec_pretty(&all)?)?;
        Ok(Some(gone))
    }
    /// The password, made on first use.
    pub fn password(&self) -> Result<String> {
        let mut c = self.config();
        if pair::normalize(&c.password).is_none() { c.password = pair::new_password(); self.set_config(&c)?; }
        Ok(c.password)
    }
    pub fn new_password(&self) -> Result<String> {
        let _l = self.lock.lock().unwrap();
        let mut c = self.config();
        c.password = pair::new_password();
        self.set_config(&c)?;
        Ok(c.password)
    }
    /// The password that always works. None removes it.
    pub fn set_own(&self, password: Option<&str>) -> Result<()> {
        let own = match password.map(str::trim) {
            Some(p) => { anyhow::ensure!(p.chars().count() >= 8, "Your own password needs at least 8 characters."); Some(hex(&pair::key_of_own(p, &self.identity()?.fingerprint()))) }
            None => None,
        };
        let _l = self.lock.lock().unwrap();
        self.set_config(&Config { own, ..self.config() })
    }
    /// Remembers the client if `proven` says yes to one of the keys, and returns that one.
    pub fn pair(&self, name: &str, fp: &str, proven: impl Fn(&[u8]) -> bool) -> Result<Option<Vec<u8>>> {
        let _l = self.lock.lock().unwrap();
        let Some(key) = self.keys().into_iter().find(|k| proven(k)) else { return Ok(None) };
        let mut all = self.paired();
        all.retain(|p| p.fingerprint != fp);
        all.push(Paired { name: name.chars().filter(|c| !c.is_control()).take(64).collect(), fingerprint: fp.into(), since: now(), by: tag(&key) });
        self.write("paired.json", &serde_json::to_vec_pretty(&all)?)?;
        Ok(Some(key))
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
    fn passwords() {
        let d = std::env::temp_dir().join(format!("vc-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let s = Store::open(&d).unwrap();
        assert!(s.pair("a", "a", |_| true).unwrap().is_none(), "someone got in before there was a password");
        // Settings from before there were passwords stay as they are.
        std::fs::write(d.join("config.json"), r#"{"port":47999,"relay":null,"relay_here":null}"#).unwrap();
        let p = s.password().unwrap();
        assert_eq!((s.password().unwrap(), s.config().port), (p.clone(), 47999));
        let me = s.identity().unwrap().fingerprint();
        let enter = |who: &str, typed: &str| { let k = pair::keys_of(typed, &me); s.pair(who, who, |x| k.iter().any(|k| k == x)).unwrap().is_some() };
        assert!(!enter("a", "wrong") && !s.is_paired("a"));
        assert!(enter("a", &p.to_lowercase().replace('-', " ")) && s.is_paired("a"));
        assert!(s.set_own(Some("short")).is_err());
        s.set_own(Some("Mein Passwort ü1")).unwrap();
        assert!(!std::fs::read_to_string(d.join("config.json")).unwrap().contains("Passwort"), "it's readable in the file");
        assert!(!enter("b", "mein passwort ü1") && enter("b", "Mein Passwort ü1") && s.is_paired("b"));
        // A change only affects those who came in with that one.
        s.new_password().unwrap();
        assert!(!s.is_paired("a") && s.is_paired("b") && !enter("a", &p) && enter("c", "Mein Passwort ü1"));
        s.set_own(Some("something else")).unwrap();
        assert!(!s.is_paired("b") && !enter("b", "Mein Passwort ü1") && enter("b", "something else"));
        s.set_own(None).unwrap();
        assert!(!s.is_paired("b") && !enter("b", "something else"));
        std::fs::remove_dir_all(d).unwrap();
    }
}
