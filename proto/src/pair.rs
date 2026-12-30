//! Pairing. A password has 60 random bits, a relay key 80. Neither ever crosses the wire: both sides prove they know it over key
//! material of this one TLS connection, so someone in the middle can't pass the proof on.
use anyhow::Result;
use hmac::{Hmac, Mac};
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;

const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const LEN: usize = 16;
const PASSWORD: usize = 12;

fn random(len: usize) -> String {
    let mut b = vec![0u8; len];
    OsRng.fill_bytes(&mut b);
    let s: Vec<char> = b.iter().map(|x| ALPHABET[(x % 32) as usize] as char).collect();
    s.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}
/// Key of a relay.
pub fn new_code() -> String { random(LEN) }
/// What a server shows next to its ID.
pub fn new_password() -> String { random(PASSWORD) }
/// Forgives lower case, spaces and dashes. None when it can't be a code.
pub fn normalize(code: &str) -> Option<String> {
    let s: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect();
    ((s.len() == LEN || s.len() == PASSWORD) && s.bytes().all(|b| ALPHABET.contains(&b))).then_some(s)
}
/// A receiver's changing password as a key.
pub fn key_of_code(code: &str) -> Option<Vec<u8>> { normalize(code).map(String::into_bytes) }
/// A password someone made up, as a key. Slow on purpose and different on every receiver, so that neither a
/// stolen file nor the same password elsewhere gives it away.
pub fn key_of_own(password: &str, fingerprint: &str) -> Vec<u8> {
    pbkdf2::pbkdf2_hmac_array::<Sha256, 32>(password.as_bytes(), fingerprint.as_bytes(), 200_000).to_vec()
}
/// Everything the typed text could mean.
pub fn keys_of(typed: &str, fingerprint: &str) -> Vec<Vec<u8>> {
    key_of_code(typed).into_iter().chain([key_of_own(typed.trim(), fingerprint)]).collect()
}
fn mac(conn: &quinn::Connection, key: &[u8], who: &[u8]) -> Result<Hmac<Sha256>> {
    let mut ekm = [0u8; 32];
    conn.export_keying_material(&mut ekm, b"EXPORTER-voidconnect-pair", b"")
        .map_err(|_| anyhow::anyhow!("no key material"))?;
    let mut m = Hmac::<Sha256>::new_from_slice(key)?;
    m.update(who);
    m.update(&ekm);
    Ok(m)
}
pub fn prove_key(conn: &quinn::Connection, key: &[u8], who: &[u8]) -> Result<[u8; 32]> {
    Ok(mac(conn, key, who)?.finalize().into_bytes().into())
}
/// Compares in constant time.
pub fn check_key(conn: &quinn::Connection, key: &[u8], who: &[u8], proof: &[u8; 32]) -> bool {
    mac(conn, key, who).map(|m| m.verify_slice(proof).is_ok()).unwrap_or(false)
}
pub fn prove(conn: &quinn::Connection, code: &str, who: &[u8]) -> Result<[u8; 32]> {
    prove_key(conn, &key_of_code(code).ok_or_else(|| anyhow::anyhow!("not a valid key"))?, who)
}
pub fn check(conn: &quinn::Connection, code: &str, who: &[u8], proof: &[u8; 32]) -> bool {
    key_of_code(code).is_some_and(|k| check_key(conn, &k, who, proof))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codes() {
        let c = new_code();
        assert_eq!(c.len(), 19);
        assert_ne!(c, new_code());
        assert_eq!(normalize(&c.to_lowercase().replace('-', " ")).unwrap(), c.replace('-', ""));
        assert_eq!(new_password().len(), 14);
        assert!(normalize(&new_password()).is_some());
        assert!(normalize("ABCD").is_none());
        assert!(normalize("0000-0000-0000-0000").is_none());
    }
}
