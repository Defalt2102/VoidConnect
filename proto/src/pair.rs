//! Pairing. The code has 80 random bits and never crosses the wire: both sides prove they know it over key
//! material of this one TLS connection, so someone in the middle can neither pass the proof on nor guess the code.
use anyhow::Result;
use hmac::{Hmac, Mac};
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;

const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const LEN: usize = 16;

pub fn new_code() -> String {
    let mut b = [0u8; LEN];
    OsRng.fill_bytes(&mut b);
    let s: String = b.iter().map(|x| ALPHABET[(x % 32) as usize] as char).collect();
    [&s[..4], &s[4..8], &s[8..12], &s[12..]].join("-")
}
/// Forgives lower case, spaces and dashes. None when it can't be a code.
pub fn normalize(code: &str) -> Option<String> {
    let s: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect();
    (s.len() == LEN && s.bytes().all(|b| ALPHABET.contains(&b))).then_some(s)
}
fn mac(conn: &quinn::Connection, code: &str, who: &[u8]) -> Result<Hmac<Sha256>> {
    let code = normalize(code).ok_or_else(|| anyhow::anyhow!("not a pairing code"))?;
    let mut ekm = [0u8; 32];
    conn.export_keying_material(&mut ekm, b"EXPORTER-voidconnect-pair", b"")
        .map_err(|_| anyhow::anyhow!("no key material"))?;
    let mut m = Hmac::<Sha256>::new_from_slice(code.as_bytes())?;
    m.update(who);
    m.update(&ekm);
    Ok(m)
}
pub fn prove(conn: &quinn::Connection, code: &str, who: &[u8]) -> Result<[u8; 32]> {
    Ok(mac(conn, code, who)?.finalize().into_bytes().into())
}
/// Compares in constant time.
pub fn check(conn: &quinn::Connection, code: &str, who: &[u8], proof: &[u8; 32]) -> bool {
    mac(conn, code, who).map(|m| m.verify_slice(proof).is_ok()).unwrap_or(false)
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
        assert!(normalize("ABCD").is_none());
        assert!(normalize("0000-0000-0000-0000").is_none());
    }
}
