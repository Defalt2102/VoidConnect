//! Updates come from the releases on GitHub. Whoever could change something there still can't get anything onto a
//! computer: the list of files is signed with a key that only the computer that builds has.
use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const REPO: &str = "https://github.com/Defalt2102/VoidConnect";
pub const SERVER: &str = "VoidConnect-Server.exe";
pub const CLIENT: &str = "VoidConnect-Client-Setup.exe";
/// Grows with every release: the time it was made, like 202612302000. 0 when built by hand, those don't update.
pub fn build() -> u64 { option_env!("VOIDCONNECT_BUILD").and_then(|b| b.trim().parse().ok()).unwrap_or(0) }
pub fn version() -> String { format!("{} (build {})", crate::VERSION, build()) }
/// Of another computer, from what it says about itself.
pub fn build_in(version: &str) -> u64 { version.split_once("(build ").and_then(|(_, b)| b.trim_end_matches(')').parse().ok()).unwrap_or(0) }

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct File { pub sha256: String, pub size: u64 }
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Manifest { pub build: u64, pub files: BTreeMap<String, File> }

pub fn hex(b: &[u8]) -> String { b.iter().map(|b| format!("{b:02x}")).collect() }
fn unhex(s: &str) -> Option<Vec<u8>> { let s = s.trim(); (s.len() % 2 == 0 && s.is_ascii()).then(|| (0..s.len() / 2).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect())? }
/// `key` and `signature` as hexadecimal text.
pub fn verify(text: &[u8], signature: &str, key: &str) -> Result<Manifest> {
    let (k, s) = (unhex(key).ok_or_else(|| anyhow!("There is no valid update key."))?, unhex(signature).ok_or_else(|| anyhow!("The update isn’t signed."))?);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, k).verify(text, &s).map_err(|_| anyhow!("The signature of the update is wrong, so it wasn’t used."))?;
    Ok(serde_json::from_slice(text)?)
}
impl Manifest {
    pub fn check(&self, name: &str, data: &[u8]) -> Result<()> {
        let f = self.files.get(name).ok_or_else(|| anyhow!("The update has no {name}."))?;
        ensure!(data.len() as u64 == f.size && hex(&Sha256::digest(data)) == f.sha256, "The update arrived damaged.");
        Ok(())
    }
}
/// Tests point this elsewhere.
#[cfg(feature = "fetch")]
fn base() -> String { std::env::var("VOIDCONNECT_UPDATES").unwrap_or(format!("{REPO}/releases")) }
/// Some networks look into every connection, with a certificate that only Windows knows. That's fine here: what counts
/// is the signature.
#[cfg(feature = "fetch")]
fn get(url: &str, max: u64) -> Result<Vec<u8>> {
    use ureq::{tls::{RootCerts, TlsConfig}, Agent};
    let mut last = None;
    for roots in [RootCerts::WebPki, RootCerts::PlatformVerifier] {
        let agent: Agent = Agent::config_builder().tls_config(TlsConfig::builder().root_certs(roots).build())
            .timeout_connect(Some(std::time::Duration::from_secs(10))).timeout_global(Some(std::time::Duration::from_secs(600))).build().into();
        match agent.get(url).header("User-Agent", "VoidConnect").call() {
            Ok(mut r) => return Ok(r.body_mut().with_config().limit(max).read_to_vec()?),
            Err(ureq::Error::StatusCode(404)) => anyhow::bail!("There is no release yet."),
            Err(e) => last = Some(e),
        }
    }
    Err(anyhow!("GitHub can’t be reached: {}", last.map(|e| e.to_string()).unwrap_or_default()))
}
/// The newest release if it's newer than this program. Blocks, like `fetch`.
#[cfg(feature = "fetch")]
pub fn newer(key: &str) -> Result<Option<Manifest>> {
    if build() == 0 { anyhow::bail!("This version was built by hand and doesn’t update itself.") }
    let at = format!("{}/latest/download", base());
    let (text, sig) = (get(&format!("{at}/update.json"), 65_536)?, get(&format!("{at}/update.json.sig"), 1024)?);
    let m = verify(&text, &String::from_utf8_lossy(&sig), key)?;
    // An old list with a good signature must not bring back an old version.
    Ok((m.build > build()).then_some(m))
}
#[cfg(feature = "fetch")]
pub fn fetch(m: &Manifest, name: &str) -> Result<Vec<u8>> {
    let size = m.files.get(name).ok_or_else(|| anyhow!("The update has no {name}."))?.size;
    let d = get(&format!("{}/download/build-{}/{name}", base(), m.build), size + 1)?;
    m.check(name, &d)?;
    Ok(d)
}

/// What build.ps1 attaches to the setups: with it, nobody has to enter anything. It isn't in the public releases.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Built { pub relay: String, pub key: String, pub update: String }
const END: &[u8; 8] = b"VCSETUP1";
pub fn stamp(program: &[u8], b: &Built) -> Result<Vec<u8>> {
    let (mut o, t) = (program.to_vec(), serde_json::to_vec(b)?);
    o.extend_from_slice(&t);
    o.extend_from_slice(&(t.len() as u32).to_le_bytes());
    o.extend_from_slice(END);
    Ok(o)
}
pub fn stamped(program: &[u8]) -> Option<Built> {
    let rest = program.strip_suffix(END)?;
    let (rest, n) = rest.split_at_checked(rest.len().checked_sub(4)?)?;
    let n = u32::from_le_bytes(n.try_into().ok()?) as usize;
    serde_json::from_slice(&rest[rest.len().checked_sub(n)?..]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    #[test]
    fn only_signed_ones() {
        let k = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let public = hex(k.public_key().as_ref());
        let m = Manifest { build: 5, files: [("a".to_string(), File { sha256: hex(&Sha256::digest(b"hello")), size: 5 })].into() };
        let t = serde_json::to_vec(&m).unwrap();
        let s = hex(k.sign(&t).as_ref());
        let v = verify(&t, &s, &public).unwrap();
        assert!(v.build == 5 && v.check("a", b"hello").is_ok() && v.check("a", b"hellO").is_err() && v.check("b", b"hello").is_err());
        let mut bad = t.clone(); bad[10] ^= 1;
        assert!(verify(&bad, &s, &public).is_err() && verify(&t, "", &public).is_err() && verify(&t, &s, "").is_err());
        assert!(verify(&t, &s, &hex(Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap().public_key().as_ref())).is_err());
        assert_eq!((build_in("0.1.0 (build 202612302000)"), build_in("0.1.0")), (202612302000, 0));
    }
    #[test]
    fn stamps() {
        let b = Built { relay: "relay.example.com".into(), key: "ABCD".into(), update: "00".into() };
        let s = stamp(b"program", &b).unwrap();
        assert_eq!((stamped(&s), stamped(b"program"), stamped(b""), stamped(END)), (Some(b), None, None, None));
        assert_eq!(stamped(b"\xff\xff\xff\xffVCSETUP1"), None);
    }
}
