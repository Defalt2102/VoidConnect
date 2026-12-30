//! Tells decoders that every picture can be shown at once. Encoders on graphics chips often leave that out, and
//! then a decoder has to assume that pictures come in a different order, and keeps several of them back first.

struct Bits<'a> { d: &'a [u8], at: usize }
impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> { let b = *self.d.get(self.at / 8)? >> (7 - self.at % 8) & 1; self.at += 1; Some(b as u32) }
    fn take(&mut self, n: usize) -> Option<u32> { let mut v = 0u32; for _ in 0..n { v = v << 1 | self.bit()? } Some(v) }
    fn ue(&mut self) -> Option<u32> { let mut n = 0; while self.bit()? == 0 { n += 1; if n > 31 { return None } } Some(((1u64 << n) - 1 + self.take(n)? as u64) as u32) }
}
#[derive(Default)]
struct Out { d: Vec<u8>, n: usize }
impl Out {
    fn put(&mut self, v: u32, n: usize) { for i in (0..n).rev() { if self.n % 8 == 0 { self.d.push(0) } *self.d.last_mut().unwrap() |= ((v >> i & 1) as u8) << (7 - self.n % 8); self.n += 1; } }
    fn ue(&mut self, v: u32) { let n = 32 - (v + 1).leading_zeros() as usize; self.put(0, n - 1); self.put(v + 1, n); }
}
fn hrd(b: &mut Bits) -> Option<()> {
    let n = b.ue()? + 1;
    if n > 32 { return None }
    b.take(8)?;
    for _ in 0..n { b.ue()?; b.ue()?; b.take(1)?; }
    b.take(20)?;
    Some(())
}
/// One parameter set without its start code. None leaves it as it is.
fn fix(nal: &[u8]) -> Option<Vec<u8>> {
    // Without the bytes that keep start codes from appearing by chance.
    let mut raw: Vec<u8> = vec![];
    for (i, b) in nal.iter().enumerate() { if *b == 3 && i >= 2 && nal[i - 1] == 0 && nal[i - 2] == 0 { continue } raw.push(*b) }
    let mut b = Bits { d: &raw, at: 8 };
    let profile = b.take(8)?;
    b.take(16)?;
    b.ue()?;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128].contains(&profile) {
        if b.ue()? == 3 { b.take(1)?; }
        b.ue()?; b.ue()?; b.take(1)?;
        if b.take(1)? == 1 { return None }
    }
    b.ue()?;
    match b.ue()? {
        0 => { b.ue()?; }
        1 => { b.take(1)?; b.ue()?; b.ue()?; for _ in 0..b.ue()?.min(255) { b.ue()?; } }
        _ => {}
    }
    let refs = b.ue()?;
    b.take(1)?; b.ue()?; b.ue()?;
    if b.take(1)? == 0 { b.take(1)?; }
    b.take(1)?;
    if b.take(1)? == 1 { for _ in 0..4 { b.ue()?; } }
    let mut o = Out::default();
    let copy = |o: &mut Out, to: usize| { let mut r = Bits { d: &raw, at: 0 }; for _ in 0..to { o.put(r.bit().unwrap_or(0), 1) } };
    if b.take(1)? == 1 {
        if b.take(1)? == 1 && b.take(8)? == 255 { b.take(32)?; }
        if b.take(1)? == 1 { b.take(1)?; }
        if b.take(1)? == 1 { b.take(4)?; if b.take(1)? == 1 { b.take(24)?; } }
        if b.take(1)? == 1 { b.ue()?; b.ue()?; }
        if b.take(1)? == 1 { b.take(32)?; b.take(32)?; b.take(1)?; }
        let one = b.take(1)?; if one == 1 { hrd(&mut b)?; }
        let two = b.take(1)?; if two == 1 { hrd(&mut b)?; }
        if one + two > 0 { b.take(1)?; }
        b.take(1)?;
        copy(&mut o, b.at);
    } else {
        copy(&mut o, b.at - 1);
        o.put(1, 1);
        o.put(0, 8);
    }
    o.put(1, 1);
    o.put(1, 1);
    for v in [2, 1, 16, 16, 0, refs.max(1)] { o.ue(v) }
    o.put(1, 1);
    let mut safe = Vec::with_capacity(o.d.len() + 4);
    for x in o.d { if x <= 3 && safe.ends_with(&[0, 0]) { safe.push(3) } safe.push(x) }
    Some(safe)
}
/// A whole picture with start codes.
pub fn at_once(d: Vec<u8>) -> Vec<u8> {
    let code = |from: usize| (from..d.len().saturating_sub(3)).find(|i| d[*i..].starts_with(&[0, 0, 1]));
    // Parameter sets come first, so the picture itself isn't searched.
    let mut at = 0;
    while let Some(i) = code(at) {
        match d[i + 3] & 31 {
            7 => {
                let end = code(i + 3).map(|e| if e > 0 && d[e - 1] == 0 { e - 1 } else { e }).unwrap_or(d.len());
                return match fix(&d[i + 3..end]) { Some(s) => [&d[..i + 3], &s, &d[end..]].concat(), None => d };
            }
            1 | 5 => break,
            _ => at = i + 3,
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The last two numbers: pictures that change places, and pictures to keep.
    fn ends_with(n: &[u8], refs: u32) -> bool {
        let mut o = Out::default();
        for v in [2, 1, 16, 16, 0, refs] { o.ue(v) }
        let text = |d: &[u8], n: usize| (0..n).map(|i| (b'0' + (d[i / 8] >> (7 - i % 8) & 1)) as char).collect::<String>();
        let all = text(n, n.len() * 8);
        all.trim_end_matches('0').ends_with(&format!("11{}1", text(&o.d, o.n)))
    }
    #[test]
    fn parameter_sets() {
        // Baseline, 1920 x 1088 cut to 1080, one picture to refer to, and nothing about the order.
        let mut o = Out::default();
        o.put(0x67, 8); o.put(66, 8); o.put(0xC0, 8); o.put(40, 8);
        for v in [0, 0, 2, 1] { o.ue(v) }
        o.put(0, 1); o.ue(119); o.ue(67); o.put(1, 1); o.put(1, 1); o.put(1, 1);
        for v in [0, 0, 0, 4] { o.ue(v) }
        let before = o.n;
        o.put(0, 1); o.put(1, 1);
        let n = fix(&o.d).unwrap();
        assert!(ends_with(&n, 1) && n[..before / 8] == o.d[..before / 8]);
        // Doing it again finds what's there and changes nothing.
        assert_eq!(fix(&n).unwrap(), n);
        let pic = [&[0, 0, 0, 1][..], &o.d, &[0, 0, 0, 1, 0x68, 1, 2, 0, 0, 1, 0x65, 9, 9]].concat();
        assert_eq!(at_once(pic), [&[0, 0, 0, 1][..], &n, &[0, 0, 0, 1, 0x68, 1, 2, 0, 0, 1, 0x65, 9, 9]].concat());
        for odd in [vec![], vec![0, 0, 1], vec![0, 0, 1, 0x67], vec![0, 0, 1, 0x67, 66, 0, 0, 0, 0], vec![0, 0, 1, 0x61, 1, 2]] { assert_eq!(at_once(odd.clone()), odd) }
    }
    #[test]
    fn still_decodes() {
        use openh264::{decoder::Decoder, encoder::Encoder, formats::YUVBuffer};
        let (mut e, mut d) = (Encoder::new().unwrap(), Decoder::new().unwrap());
        for t in 0..5 {
            let v = e.encode(&YUVBuffer::from_vec(vec![t * 40; 320 * 240 * 3 / 2], 320, 240)).unwrap().to_vec();
            let n = at_once(v);
            assert!(d.decode(&n).unwrap().is_some());
        }
    }
}
