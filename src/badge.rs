//! Deterministic, dependency-free badge rendering: a named or #RRGGBB colour
//! overlaid on a generated app glyph, emitted as a multi-size .ico.

pub const DEFAULT_BADGE: [u8; 3] = [0xe1, 0x1d, 0x48];

pub fn badge_colour(spec: &str) -> Option<[u8; 3]> {
    let s = spec.trim();
    let named = match s.to_ascii_lowercase().as_str() {
        "red" => Some([0xe1, 0x1d, 0x48]),
        "blue" => Some([0x25, 0x63, 0xeb]),
        "green" => Some([0x16, 0xa3, 0x4a]),
        "orange" => Some([0xea, 0x58, 0x0c]),
        "purple" => Some([0x7c, 0x3a, 0xed]),
        "teal" => Some([0x0d, 0x94, 0x88]),
        "pink" => Some([0xdb, 0x27, 0x77]),
        "grey" | "gray" => Some([0x47, 0x55, 0x69]),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

fn shade(u: f32, v: f32, base: [u8; 3], badge: [u8; 3]) -> Option<[u8; 3]> {
    let dx = (u - 0.5).abs();
    let dy = (v - 0.5).abs();
    let half = 0.5;
    let corner = 0.22;
    let inside = if dx <= half - corner || dy <= half - corner {
        dx <= half && dy <= half
    } else {
        let cx = dx - (half - corner);
        let cy = dy - (half - corner);
        cx * cx + cy * cy <= corner * corner
    };
    if !inside {
        return None;
    }
    let bx = u - 0.78;
    let by = v - 0.78;
    let d = (bx * bx + by * by).sqrt();
    if d <= 0.19 {
        return Some(badge);
    }
    if d <= 0.225 {
        return Some(base);
    }
    let gx = u - 0.5;
    let gy = v - 0.5;
    let gd = (gx * gx + gy * gy).sqrt();
    if (0.15..=0.24).contains(&gd) {
        return Some([0xff, 0xff, 0xff]);
    }
    Some(base)
}

fn render(size: u32, badge: [u8; 3]) -> Vec<[u8; 4]> {
    let base = [0x22u8, 0x22, 0x22];
    let mut px = vec![[0u8; 4]; (size * size) as usize];
    for y in 0..size {
        for x in 0..size {
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let u = (x as f32 + (sx as f32 + 0.5) / 4.0) / size as f32;
                    let v = (y as f32 + (sy as f32 + 0.5) / 4.0) / size as f32;
                    if let Some(c) = shade(u, v, base, badge) {
                        r += c[0] as u32;
                        g += c[1] as u32;
                        b += c[2] as u32;
                        hits += 1;
                    }
                }
            }
            let idx = (y * size + x) as usize;
            px[idx] = match hits {
                0 => [0, 0, 0, 0],
                n => [
                    (r / n) as u8,
                    (g / n) as u8,
                    (b / n) as u8,
                    (n * 255 / 16) as u8,
                ],
            };
        }
    }
    px
}

fn dib(size: u32, badge: [u8; 3]) -> Vec<u8> {
    let img = render(size, badge);
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    for y in (0..size).rev() {
        for x in 0..size {
            let p = img[(y * size + x) as usize];
            out.push(p[2]);
            out.push(p[1]);
            out.push(p[0]);
            out.push(p[3]);
        }
    }
    let stride = (size.div_ceil(32) * 4) as usize;
    let mut mask = vec![0u8; stride * size as usize];
    for y in 0..size {
        let row = (size - 1 - y) as usize;
        for x in 0..size {
            if img[(y * size + x) as usize][3] == 0 {
                mask[row * stride + (x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
    }
    out.extend_from_slice(&mask);
    out
}

pub const ICO_SIZES: [u32; 4] = [16, 32, 48, 256];

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for b in data {
        crc ^= *b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// A multi-size .icns with PNG-encoded ic07/ic08/ic09/ic10 chunks
/// (128/256/512/1024 px); no iconutil dependency.
pub fn badged_icns(badge: [u8; 3]) -> Vec<u8> {
    let chunks: [(&[u8; 4], u32); 4] = [
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
    ];
    let mut body = Vec::new();
    for (kind, size) in chunks {
        let png = badged_png(badge, size);
        body.extend_from_slice(kind);
        body.extend_from_slice(&((png.len() + 8) as u32).to_be_bytes());
        body.extend_from_slice(&png);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

/// Deterministic RGBA pixels of the badged glyph at `size`, for native tray
/// icon APIs that take raw pixel data instead of an encoded image.
pub fn badge_rgba(size: u32, badge: [u8; 3]) -> Vec<[u8; 4]> {
    render(size, badge)
}

/// A deterministic RGBA .png of the badged glyph at `size` (stored deflate
/// blocks, so no compressor and no dependency).
pub fn badged_png(badge: [u8; 3], size: u32) -> Vec<u8> {
    let px = render(size, badge);
    let mut raw = Vec::with_capacity((size * (size * 4 + 1)) as usize);
    for y in 0..size {
        raw.push(0);
        for x in 0..size {
            raw.extend_from_slice(&px[(y * size + x) as usize]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let mut i = 0usize;
    while i < raw.len() {
        let n = (raw.len() - i).min(65535);
        let last = i + n == raw.len();
        z.push(if last { 1 } else { 0 });
        z.extend_from_slice(&(n as u16).to_le_bytes());
        z.extend_from_slice(&(!(n as u16)).to_le_bytes());
        z.extend_from_slice(&raw[i..i + n]);
        i += n;
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &z);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

/// A multi-size .ico: 16, 32, 48 and 256 px, each an uncompressed 32bpp DIB.
pub fn badged_ico(badge: [u8; 3]) -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = ICO_SIZES.iter().map(|s| (*s, dib(*s, badge))).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, data) in &images {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.push(dim);
        out.push(dim);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &images {
        out.extend_from_slice(data);
    }
    out
}
