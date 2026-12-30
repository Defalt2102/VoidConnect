//! The relay on its own, for a small rented server. Windows servers can run it inside the receiver instead.
use anyhow::Result;
use std::path::PathBuf;
use vc_proto::{net::Identity, pair, update};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a[..] {
        ["build"] => { println!("{}", update::build()); return Ok(()) }
        // For update.sh: checks the signed list, and a file from it if one is given.
        ["verify", key, list, sig, ref file @ ..] => {
            let m = update::verify(&std::fs::read(list)?, &std::fs::read_to_string(sig)?, key)?;
            if let [name, path] = file { m.check(name, &std::fs::read(path)?)? }
            println!("{}", m.build);
            return Ok(());
        }
        _ => {}
    }
    let dir = PathBuf::from(args.first().cloned().unwrap_or_else(|| "voidconnect-relay-data".into()));
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?; }
    let (idf, keyf) = (dir.join("identity"), dir.join("key"));
    let id = match std::fs::read(&idf) {
        Ok(b) => Identity::from_bytes(&b)?,
        Err(_) => { let i = Identity::new()?; std::fs::write(&idf, i.to_bytes())?; i }
    };
    let key = match std::fs::read_to_string(&keyf) {
        Ok(k) => k.trim().to_string(),
        Err(_) => { let k = pair::new_code(); std::fs::write(&keyf, &k)?; k }
    };
    let s = vc_proto::RELAY_SESSIONS;
    println!("VoidConnect relay on UDP {}. Also open UDP {} to {}.\nRelay key: {key}", vc_proto::RELAY_PORT, s.start(), s.end());
    tokio::select! { r = vc_relay::run(id, key, vc_proto::RELAY_PORT) => r, _ = tokio::signal::ctrl_c() => Ok(()) }
}
