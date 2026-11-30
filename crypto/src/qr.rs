//! Minimal ISO/IEC 18004 QR Code Model 2 encoder (Versions 1–6, EC level L, byte mode,
//! up to 134 bytes) for device-linking URIs and safety codes. Pure Rust, zero external
//! dependencies, renders directly to an SVG `<path d="...">`.

use crate::{Error, Result};

struct Spec {
    version: usize,
    data_words: usize,
    ec_per_block: usize,
    blocks: usize,
}

const SPECS: [Spec; 6] = [
    Spec { version: 1, data_words: 19, ec_per_block: 7, blocks: 1 },
    Spec { version: 2, data_words: 34, ec_per_block: 10, blocks: 1 },
    Spec { version: 3, data_words: 55, ec_per_block: 15, blocks: 1 },
    Spec { version: 4, data_words: 80, ec_per_block: 20, blocks: 1 },
    Spec { version: 5, data_words: 108, ec_per_block: 26, blocks: 1 },
    Spec { version: 6, data_words: 136, ec_per_block: 18, blocks: 2 },
];

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if b & 1 != 0 {
            p ^= a;
        }
        let hi = a & 0x80 != 0;
        a <<= 1;
        if hi {
            a ^= 0x1d;
        }
        b >>= 1;
    }
    p
}

fn rs_generator(degree: usize) -> Vec<u8> {
    let mut g = vec![0u8; degree];
    g[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            g[j] = gf_mul(g[j], root);
            if j + 1 < degree {
                g[j] ^= g[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }
    g
}

fn rs_remainder(data: &[u8], degree: usize) -> Vec<u8> {
    let gen = rs_generator(degree);
    let mut rem = vec![0u8; degree];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.rotate_left(1);
        rem[degree - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(&gen) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

fn encode_words(payload: &[u8], spec: &Spec) -> Vec<u8> {
    let mut bits = Vec::with_capacity(spec.data_words * 8);
    let mut push = |val: usize, len: usize| {
        for i in (0..len).rev() {
            bits.push(((val >> i) & 1) as u8);
        }
    };
    // Byte mode (0100) + 8-bit byte count (versions 1..=9).
    push(0b0100, 4);
    push(payload.len(), 8);
    for &b in payload {
        push(b as usize, 8);
    }
    let cap = spec.data_words * 8;
    for _ in 0..4.min(cap - bits.len()) {
        bits.push(0);
    }
    while bits.len() % 8 != 0 {
        bits.push(0);
    }
    let mut data: Vec<u8> = bits
        .chunks(8)
        .map(|c| c.iter().fold(0u8, |acc, &b| (acc << 1) | b))
        .collect();
    for &pad in [0xec_u8, 0x11].iter().cycle() {
        if data.len() >= spec.data_words {
            break;
        }
        data.push(pad);
    }
    if spec.blocks == 1 {
        let ec = rs_remainder(&data, spec.ec_per_block);
        data.extend(ec);
        data
    } else {
        let chunk = spec.data_words / spec.blocks;
        let blocks: Vec<&[u8]> = data.chunks(chunk).collect();
        let ecs: Vec<Vec<u8>> = blocks.iter().map(|b| rs_remainder(b, spec.ec_per_block)).collect();
        let mut out = Vec::with_capacity(spec.data_words + spec.ec_per_block * spec.blocks);
        for i in 0..chunk {
            for b in &blocks {
                out.push(b[i]);
            }
        }
        for i in 0..spec.ec_per_block {
            for ec in &ecs {
                out.push(ec[i]);
            }
        }
        out
    }
}

fn format_bits(mask: usize) -> u16 {
    // Error correction L = 01.
    let data = ((0b01usize << 3) | mask) as u16;
    let mut rem = data << 10;
    for i in (10..15).rev() {
        if (rem >> i) & 1 != 0 {
            rem ^= 0x537 << (i - 10);
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

fn mask_bit(mask: usize, r: usize, c: usize) -> bool {
    match mask {
        0 => (r + c) % 2 == 0,
        1 => r % 2 == 0,
        2 => c % 3 == 0,
        3 => (r + c) % 3 == 0,
        4 => (r / 2 + c / 3) % 2 == 0,
        5 => (r * c) % 2 + (r * c) % 3 == 0,
        6 => ((r * c) % 2 + (r * c) % 3) % 2 == 0,
        _ => ((r + c) % 2 + (r * c) % 3) % 2 == 0,
    }
}

fn draw_format(modules: &mut [Vec<bool>], is_fn: &mut [Vec<bool>], mask: usize) {
    let n = modules.len();
    let bits = format_bits(mask);
    let bit = |i: usize| ((bits >> i) & 1) != 0;
    let mut set = |r: usize, c: usize, v: bool| {
        modules[r][c] = v;
        is_fn[r][c] = true;
    };
    for i in 0..6 {
        set(i, 8, bit(i));
    }
    set(7, 8, bit(6));
    set(8, 8, bit(7));
    set(8, 7, bit(8));
    for i in 9..15 {
        set(8, 14 - i, bit(i));
    }
    for i in 0..8 {
        set(8, n - 1 - i, bit(i));
    }
    for i in 8..15 {
        set(n - 15 + i, 8, bit(i));
    }
    set(n - 8, 8, true);
}

fn penalty(m: &[Vec<bool>]) -> u32 {
    let n = m.len();
    let mut score = 0u32;
    let line_penalty = |line: &[bool]| -> u32 {
        let mut s = 0u32;
        let mut run = 1usize;
        for i in 1..line.len() {
            if line[i] == line[i - 1] {
                run += 1;
            } else {
                if run >= 5 {
                    s += 3 + (run as u32 - 5);
                }
                run = 1;
            }
        }
        if run >= 5 {
            s += 3 + (run as u32 - 5);
        }
        s
    };
    for r in 0..n {
        score += line_penalty(&m[r]);
        let col: Vec<bool> = (0..n).map(|k| m[k][r]).collect();
        score += line_penalty(&col);
    }
    for r in 0..n - 1 {
        for c in 0..n - 1 {
            let v = m[r][c];
            if m[r][c + 1] == v && m[r + 1][c] == v && m[r + 1][c + 1] == v {
                score += 3;
            }
        }
    }
    let dark: usize = m.iter().flatten().filter(|&&v| v).count();
    let total = n * n;
    let k = dark.abs_diff(total / 2) * 20 / total;
    score + (k as u32) * 10
}

/// Encodes `payload` (at most 134 bytes) into a square matrix of dark/light modules.
pub fn matrix(payload: &[u8]) -> Result<Vec<Vec<bool>>> {
    let spec = SPECS
        .iter()
        .find(|s| payload.len() + 2 <= s.data_words)
        .ok_or(Error::Format("qr payload too long"))?;
    let n = 17 + 4 * spec.version;
    let mut base = vec![vec![false; n]; n];
    let mut is_fn = vec![vec![false; n]; n];

    // Finder patterns + 1-module white separators.
    for (fr, fc) in [(0isize, 0isize), (0, n as isize - 7), (n as isize - 7, 0)] {
        for dy in -1..=7 {
            for dx in -1..=7 {
                let (r, c) = (fr + dy, fc + dx);
                if r >= 0 && r < n as isize && c >= 0 && c < n as isize {
                    let dark = (0..=6).contains(&dy)
                        && (0..=6).contains(&dx)
                        && (dy == 0 || dy == 6 || dx == 0 || dx == 6 || ((2..=4).contains(&dy) && (2..=4).contains(&dx)));
                    base[r as usize][c as usize] = dark;
                    is_fn[r as usize][c as usize] = true;
                }
            }
        }
    }

    // Timing lines.
    for i in 8..n - 8 {
        base[6][i] = i % 2 == 0;
        is_fn[6][i] = true;
        base[i][6] = i % 2 == 0;
        is_fn[i][6] = true;
    }

    // Single alignment pattern for versions 2..=6 at (n - 7, n - 7).
    if spec.version >= 2 {
        let center = n - 7;
        for dy in -2isize..=2 {
            for dx in -2isize..=2 {
                let (r, c) = ((center as isize + dy) as usize, (center as isize + dx) as usize);
                base[r][c] = dy.abs().max(dx.abs()) != 1;
                is_fn[r][c] = true;
            }
        }
    }

    // Reserve format areas.
    draw_format(&mut base, &mut is_fn, 0);

    // Zigzag codeword placement.
    let words = encode_words(payload, spec);
    let mut bit_idx = 0usize;
    let mut col = n as isize - 1;
    let mut upward = true;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..n {
            let r = if upward { n - 1 - step } else { step };
            for dc in [0isize, -1] {
                let c = (col + dc) as usize;
                if !is_fn[r][c] {
                    let dark = if bit_idx < words.len() * 8 {
                        ((words[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    base[r][c] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        col -= 2;
    }

    // Pick the lowest-penalty mask among 0..8.
    let mut best = (u32::MAX, base.clone());
    for mask in 0..8 {
        let mut candidate = base.clone();
        for r in 0..n {
            for c in 0..n {
                if !is_fn[r][c] && mask_bit(mask, r, c) {
                    candidate[r][c] = !candidate[r][c];
                }
            }
        }
        draw_format(&mut candidate, &mut is_fn.clone(), mask);
        let p = penalty(&candidate);
        if p < best.0 {
            best = (p, candidate);
        }
    }
    Ok(best.1)
}

/// Returns `(view_box_side, svg_path_d)` with a 4-module quiet zone around the QR code.
pub fn svg_path(payload: &[u8]) -> Result<(usize, String)> {
    let m = matrix(payload)?;
    let quiet = 4usize;
    let total = m.len() + quiet * 2;
    let mut d = String::new();
    for (r, row) in m.iter().enumerate() {
        let mut c = 0;
        while c < row.len() {
            if row[c] {
                let start = c;
                while c < row.len() && row[c] {
                    c += 1;
                }
                let w = c - start;
                let (x, y) = (start + quiet, r + quiet);
                d.push_str(&format!("M{x} {y}h{w}v1h-{w}z"));
            } else {
                c += 1;
            }
        }
    }
    Ok((total, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reed_solomon_divides_cleanly() {
        let data = b"goofychat-link:v1:abricot-ballon-cabane-dauphin-echarpe-faucon";
        let words = encode_words(data, &SPECS[3]);
        assert_eq!(words.len(), 100);
        // Evaluating the full codeword polynomial at 2^0 .. 2^19 must yield zero syndromes.
        for i in 0..20 {
            let mut root = 1u8;
            for _ in 0..i {
                root = gf_mul(root, 2);
            }
            let syn = words.iter().fold(0u8, |acc, &w| gf_mul(acc, root) ^ w);
            assert_eq!(syn, 0, "non-zero syndrome at root {i}");
        }
    }

    #[test]
    fn qr_matrix_and_svg_are_well_formed() {
        // Known format info for EC-L (01), mask 0 (000) in ISO/IEC 18004 Table C.1 is 0x77c4.
        assert_eq!(format_bits(0), 0x77c4);
        assert_eq!(format_bits(1), 0x72f3);

        let (side, path) = svg_path(b"goofychat-link:v1:abricot-ballon-cabane-dauphin-echarpe-faucon").unwrap();
        assert_eq!(side, 33 + 8);
        assert!(path.starts_with('M'));
        assert!(svg_path(&[b'x'; 200]).is_err());
    }
}
