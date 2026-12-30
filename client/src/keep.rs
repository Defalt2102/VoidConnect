//! Servers and settings on this computer. Keys are encrypted for the Windows account that made them.
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Mutex};
use vc_proto::{net::Identity, update::Built};
use windows::Win32::{Foundation::{LocalFree, HLOCAL}, Security::Cryptography::*};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Server {
    /// Start of the fingerprint, names the server inside the program.
    pub id: String,
    pub name: String,
    pub group: String,
    /// ID at the relay.
    pub ident: String,
    /// Address for the direct way, may be empty.
    pub addr: String,
    pub fingerprint: String,
    pub macs: Vec<String>,
    pub os: String,
    pub starred: bool,
    pub note: String,
    /// auto, sharp or saver.
    pub quality: String,
    pub view_only: bool,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub device: String,
    pub relay: String,
    /// Kept in the encrypted file, not in this one.
    #[serde(skip_deserializing)]
    pub relay_key: String,
    /// system, dark or light.
    pub theme: String,
    pub previews: bool,
    pub clipboard: bool,
    pub system_keys: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self { device: std::env::var("COMPUTERNAME").unwrap_or("Laptop".into()), relay: String::new(), relay_key: String::new(), theme: "dark".into(), previews: true, clipboard: true, system_keys: true }
    }
}
#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct Data { pub servers: Vec<Server>, pub settings: Settings }

pub struct Keep { dir: PathBuf, pub data: Mutex<Data>, pub identity: Identity, pub built: Option<Built> }

fn seal(b: &[u8], open: bool) -> Result<Vec<u8>> {
    unsafe {
        let i = CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 };
        let mut o = CRYPT_INTEGER_BLOB::default();
        if open { CryptUnprotectData(&i, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut o)? }
        else { CryptProtectData(&i, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut o)? }
        let v = std::slice::from_raw_parts(o.pbData, o.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(o.pbData as _)));
        Ok(v)
    }
}
impl Keep {
    pub fn open(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let idf = dir.join("identity");
        let identity = match std::fs::read(&idf) {
            Ok(b) => Identity::from_bytes(&seal(&b, true)?)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => { let i = Identity::new()?; std::fs::write(&idf, seal(&i.to_bytes(), false)?)?; i }
            Err(e) => return Err(e.into()),
        };
        let mut data: Data = match std::fs::read(dir.join("servers.json")) {
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(d) => d,
                // Never write over a list that can't be read.
                Err(e) => bail!("The server list {} is damaged: {e}", dir.join("servers.json").display()),
            },
            Err(_) => Data::default(),
        };
        if let Ok(b) = std::fs::read(dir.join("relay")) { data.settings.relay_key = String::from_utf8(seal(&b, true)?)?; }
        // Updates come without what the setup knew, so it's kept.
        let kept = dir.join("setup");
        let built = match vc_proto::built_in() {
            Some(b) => { std::fs::write(&kept, seal(&serde_json::to_vec(&b)?, false)?)?; Some(b) }
            None => std::fs::read(&kept).ok().and_then(|b| serde_json::from_slice(&seal(&b, true).ok()?).ok()),
        };
        Ok(Self { dir, data: Mutex::new(data), identity, built })
    }
    pub fn change<T>(&self, f: impl FnOnce(&mut Data) -> T) -> Result<T> {
        let mut d = self.data.lock().unwrap();
        let r = f(&mut d);
        let mut out = d.clone();
        out.settings.relay_key.clear();
        let (to, part) = (self.dir.join("servers.json"), self.dir.join("servers.json.new"));
        std::fs::write(&part, serde_json::to_vec_pretty(&out)?)?;
        std::fs::rename(part, to)?;
        std::fs::write(self.dir.join("relay"), seal(d.settings.relay_key.as_bytes(), false)?)?;
        Ok(r)
    }
    /// With the relay from the setup, unless another one was entered.
    pub fn settings(&self) -> Settings {
        let mut s = self.data.lock().unwrap().settings.clone();
        if s.relay.is_empty() { if let Some(b) = &self.built { s.relay = b.relay.clone(); s.relay_key = b.key.clone(); } }
        s
    }
    pub fn server(&self, id: &str) -> Option<Server> { self.data.lock().unwrap().servers.iter().find(|s| s.id == id).cloned() }
}
