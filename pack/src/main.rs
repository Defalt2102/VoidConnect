//! What build.ps1 needs to make setups and signed updates.
use anyhow::{anyhow, bail, Context, Result};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{fs, path::Path};
use vc_proto::update::{hex, stamp, verify, Built, File, Manifest};

/// Made once. Whoever has this file can bring programs onto every computer with VoidConnect.
fn key(file: &str) -> Result<Ed25519KeyPair> {
    if !Path::new(file).exists() {
        let doc = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).map_err(|_| anyhow!("no randomness"))?;
        fs::write(file, doc.as_ref())?;
    }
    Ed25519KeyPair::from_pkcs8(&fs::read(file)?).map_err(|_| anyhow!("{file} is damaged"))
}
fn env(n: &str) -> Result<String> { std::env::var(n).with_context(|| format!("{n} is missing")) }

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a[..] {
        // Prints the public half.
        ["key", file] => println!("{}", hex(key(file)?.public_key().as_ref())),
        ["stamp", file, from, to] => {
            let b = Built { relay: env("VOIDCONNECT_RELAY")?, key: env("VOIDCONNECT_RELAY_KEY")?, update: hex(key(file)?.public_key().as_ref()) };
            fs::write(to, stamp(&fs::read(from)?, &b)?)?;
        }
        // Lists every file in the folder and signs the list.
        ["sign", file, build, dir] => {
            let dir = Path::new(dir);
            let mut m = Manifest { build: build.parse()?, files: Default::default() };
            // GitHub builds without it, so it can't get in there.
            let secret = std::env::var("VOIDCONNECT_RELAY_KEY").unwrap_or_default();
            for f in fs::read_dir(dir)? {
                let f = f?;
                let (name, data) = (f.file_name().to_string_lossy().to_string(), fs::read(f.path())?);
                if name.starts_with("update.json") { continue }
                if !secret.is_empty() && data.windows(secret.len()).any(|w| w == secret.as_bytes()) { bail!("{name} contains the key of the relay, so it must not be published") }
                m.files.insert(name, File { sha256: hex(ring::digest::digest(&ring::digest::SHA256, &data).as_ref()), size: data.len() as u64 });
            }
            let (k, text) = (key(file)?, serde_json::to_vec_pretty(&m)?);
            let sig = hex(k.sign(&text).as_ref());
            verify(&text, &sig, &hex(k.public_key().as_ref()))?;
            fs::write(dir.join("update.json"), text)?;
            fs::write(dir.join("update.json.sig"), sig)?;
        }
        // Whether installed versions would go from the last release to this one.
        ["follows", file, build, list, sig] => {
            if !Path::new(file).exists() { bail!("{file} is missing") }
            let last = verify(&fs::read(list)?, &fs::read_to_string(sig)?, &hex(key(file)?.public_key().as_ref())).context("This isn't the key the last release was signed with")?;
            if build.parse::<u64>()? <= last.build { bail!("Build {} is already out, which is newer", last.build) }
        }
        _ => bail!("key FILE | follows FILE BUILD LIST SIGNATURE | stamp FILE FROM TO | sign FILE BUILD FOLDER"),
    }
    Ok(())
}
