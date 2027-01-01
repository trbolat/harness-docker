//! Standard, padded base64: how Go's JSON carries byte strings.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const INVALID: u8 = 0xff;

const VALUES: [u8; 256] = {
    let mut values = [INVALID; 256];
    let mut i = 0;
    while i < ALPHABET.len() {
        values[ALPHABET[i] as usize] = i as u8;
        i += 1;
    }
    values
};

#[derive(Debug, PartialEq, Eq)]
pub struct Invalid;

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("illegal base64 data")
    }
}

impl std::error::Error for Invalid {}

pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let mut group = [0u8; 3];
        group[..chunk.len()].copy_from_slice(chunk);
        let bits = u32::from(group[0]) << 16 | u32::from(group[1]) << 8 | u32::from(group[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(bits >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn decode(text: &str) -> Result<Vec<u8>, Invalid> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut decoder = Decoder::default();
    decoder.feed(text.as_bytes(), &mut out)?;
    decoder.finish()?;
    Ok(out)
}

/// Decodes a stream that arrives in pieces of any size.
#[derive(Default)]
pub struct Decoder {
    quad: [u8; 4],
    quad_len: usize,
    padded: bool,
}

impl Decoder {
    pub fn feed(&mut self, mut input: &[u8], out: &mut Vec<u8>) -> Result<(), Invalid> {
        while self.quad_len != 0 && !input.is_empty() {
            self.push(input[0], out)?;
            input = &input[1..];
        }
        let (quads, remainder) = input.as_chunks::<4>();
        for quad in quads {
            let [a, b, c, d] = [
                VALUES[quad[0] as usize],
                VALUES[quad[1] as usize],
                VALUES[quad[2] as usize],
                VALUES[quad[3] as usize],
            ];
            // INVALID has the high bit set, no value of the alphabet has.
            if (a | b | c | d) & 0x80 == 0 && !self.padded {
                let bits = u32::from(a) << 18 | u32::from(b) << 12 | u32::from(c) << 6 | u32::from(d);
                out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
            } else {
                for &byte in quad {
                    self.push(byte, out)?;
                }
            }
        }
        for &byte in remainder {
            self.push(byte, out)?;
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<(), Invalid> {
        if self.quad_len == 0 { Ok(()) } else { Err(Invalid) }
    }

    fn push(&mut self, byte: u8, out: &mut Vec<u8>) -> Result<(), Invalid> {
        if self.padded || (byte != b'=' && VALUES[byte as usize] == INVALID) {
            return Err(Invalid);
        }
        self.quad[self.quad_len] = byte;
        self.quad_len += 1;
        if self.quad_len < 4 {
            return Ok(());
        }
        self.quad_len = 0;
        self.flush_quad(out)
    }

    /// Decodes a quad that may end in padding.
    fn flush_quad(&mut self, out: &mut Vec<u8>) -> Result<(), Invalid> {
        let padding = self.quad.iter().rev().take_while(|&&b| b == b'=').count();
        if padding > 2 || self.quad[..4 - padding].contains(&b'=') {
            return Err(Invalid);
        }
        let mut bits = 0u32;
        for (i, &byte) in self.quad[..4 - padding].iter().enumerate() {
            bits |= u32::from(VALUES[byte as usize]) << (18 - 6 * i);
        }
        let bytes = [(bits >> 16) as u8, (bits >> 8) as u8, bits as u8];
        out.extend_from_slice(&bytes[..3 - padding]);
        self.padded = padding > 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Printed by Go's base64.StdEncoding for the first n bytes of the same input.
    #[test]
    fn matches_go_for_every_padding() {
        let input: Vec<u8> = (0..32u32).map(|i| (i * 37 + 250) as u8).collect();
        for (n, text) in [
            (0, ""),
            (1, "+g=="),
            (2, "+h8="),
            (3, "+h9E"),
            (4, "+h9EaQ=="),
            (31, "+h9EaY6z2P0iR2yRttsAJUpvlLneAyhNcpe84QYrUA=="),
        ] {
            assert_eq!(encode(&input[..n]), text);
            assert_eq!(decode(text).unwrap(), input[..n]);
        }
    }

    #[test]
    fn refuses_what_is_not_base64() {
        for text in ["a", "abc", "ab=c", "a===", "====", "ab==cdef", "ab cd", "abc\\"] {
            assert_eq!(decode(text), Err(Invalid), "{text:?}");
        }
    }
}
