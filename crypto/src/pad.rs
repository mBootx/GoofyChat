//! Length padding, so a ciphertext only reveals a size class.
//!
//! Sizes are rounded up with Padmé (Nikitin et al., 2019): at most about 12% overhead, and
//! only O(log log n) bits of the length leak. Padded plaintexts are framed as a big-endian
//! `u32` length, the bytes, then zeros.

use crate::{Error, Result};

/// The smallest padded size of a framed plaintext (messages, notes, profile blobs): short
/// texts all look the same.
pub const MIN_FRAME: usize = 256;

/// Rounds a length up to its Padmé size class.
pub fn padme(len: u64) -> u64 {
    if len < 2 {
        return len;
    }
    // e = floor(log2 len), s = floor(log2 e) + 1
    let e = 63 - u64::from(len.leading_zeros());
    let s = 64 - u64::from(e.leading_zeros());
    let mask = (1u64 << (e - s)) - 1;
    (len + mask) & !mask
}

/// Frames and pads a plaintext to at least [`MIN_FRAME`] bytes.
pub fn pad(bytes: &[u8]) -> Vec<u8> {
    let framed = 4 + bytes.len();
    let total = (padme(framed as u64) as usize).max(MIN_FRAME).max(framed);
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    out.resize(total, 0);
    out
}

/// Takes the plaintext back out of [`pad`]'s frame.
pub fn unpad(framed: &[u8]) -> Result<Vec<u8>> {
    let len = framed.get(..4).ok_or(Error::Format("padding"))?;
    let len = u32::from_be_bytes(len.try_into().unwrap()) as usize;
    framed.get(4..4 + len).map(<[u8]>::to_vec).ok_or(Error::Format("padding"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padme_classes() {
        assert_eq!(padme(0), 0);
        assert_eq!(padme(1), 1);
        for len in [2u64, 3, 9, 100, 1000, 65_537, 10_000_000, 1 << 30] {
            let p = padme(len);
            assert!(p >= len, "{len}");
            assert!((p - len) as f64 <= len as f64 * 0.12 + 1.0, "{len} -> {p}");
        }
        // Lengths of one class map to the same size.
        assert_eq!(padme(1000), padme(1001));
        assert_eq!(padme(padme(12_345)), padme(12_345));
    }

    #[test]
    fn frame_round_trip() {
        let texts: [&[u8]; 3] = [b"", b"salut", &[7u8; 5000]];
        for text in texts {
            let framed = pad(text);
            assert!(framed.len() >= MIN_FRAME);
            assert_eq!(unpad(&framed).unwrap(), text);
        }
        // Short texts all have the same size.
        assert_eq!(pad(b"a").len(), pad(&[b'a'; 200]).len());
        assert!(unpad(&[0, 0, 1]).is_err());
        assert!(unpad(&[0, 0, 0, 9, 1]).is_err());
    }
}
