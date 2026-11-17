//! Real image files built by hand from the standard library alone, so a fixture is the same
//! bytes on every machine and is not made by the code under test. Shared (by path) with the
//! tests of the other crates that need a real PNG. Nothing here is a binary file in the
//! repository: every fixture is generated.
#![allow(dead_code)]

pub const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

/// CRC-32 of the parts, one after the other.
pub fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for part in parts {
        for byte in *part {
            crc = CRC_TABLE[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
        }
    }
    !crc
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for block in data.chunks(5552) {
        for byte in block {
            a += u32::from(*byte);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// A zlib stream made of stored (uncompressed) blocks.
pub fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    if raw.is_empty() {
        out.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        out.push(u8::from(blocks.peek().is_none()));
        let len = block.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(block);
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

pub fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
    out
}

/// A PNG under construction: the header values, the chunks that go before the image data and
/// the scanlines (filter byte included) in transmission order.
pub struct Png {
    pub width: u32,
    pub height: u32,
    pub color_type: u8,
    pub depth: u8,
    pub interlaced: bool,
    pub before_idat: Vec<Vec<u8>>,
    pub scanlines: Vec<u8>,
}

impl Png {
    pub fn ihdr_data(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity(13);
        data.extend_from_slice(&self.width.to_be_bytes());
        data.extend_from_slice(&self.height.to_be_bytes());
        data.extend_from_slice(&[self.depth, self.color_type, 0, 0, u8::from(self.interlaced)]);
        data
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = SIGNATURE.to_vec();
        out.extend_from_slice(&chunk(b"IHDR", &self.ihdr_data()));
        for extra in &self.before_idat {
            out.extend_from_slice(extra);
        }
        out.extend_from_slice(&chunk(b"IDAT", &zlib_stored(&self.scanlines)));
        out.extend_from_slice(&chunk(b"IEND", &[]));
        out
    }

    pub fn with_chunk(mut self, chunk: Vec<u8>) -> Png {
        self.before_idat.push(chunk);
        self
    }
}

fn scanlines(width: u32, height: u32, mut push: impl FnMut(u32, u32, &mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::new();
    for y in 0..height {
        out.push(0);
        for x in 0..width {
            push(x, y, &mut out);
        }
    }
    out
}

/// 8-bit RGB.
pub fn rgb(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Png {
    Png {
        width,
        height,
        color_type: 2,
        depth: 8,
        interlaced: false,
        before_idat: Vec::new(),
        scanlines: scanlines(width, height, |x, y, out| {
            out.extend_from_slice(&pixel(x, y))
        }),
    }
}

/// 8-bit RGBA.
pub fn rgba(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Png {
    Png {
        width,
        height,
        color_type: 6,
        depth: 8,
        interlaced: false,
        before_idat: Vec::new(),
        scanlines: scanlines(width, height, |x, y, out| {
            out.extend_from_slice(&pixel(x, y))
        }),
    }
}

/// 16-bit grayscale.
pub fn gray16(width: u32, height: u32, pixel: impl Fn(u32, u32) -> u16) -> Png {
    Png {
        width,
        height,
        color_type: 0,
        depth: 16,
        interlaced: false,
        before_idat: Vec::new(),
        scanlines: scanlines(width, height, |x, y, out| {
            out.extend_from_slice(&pixel(x, y).to_be_bytes())
        }),
    }
}

/// 8-bit palette; `alphas` is the `tRNS` table (one byte per palette entry) when given.
pub fn palette(
    width: u32,
    height: u32,
    colours: &[[u8; 3]],
    alphas: Option<&[u8]>,
    index: impl Fn(u32, u32) -> u8,
) -> Png {
    let table: Vec<u8> = colours.iter().flatten().copied().collect();
    let mut png = Png {
        width,
        height,
        color_type: 3,
        depth: 8,
        interlaced: false,
        before_idat: vec![chunk(b"PLTE", &table)],
        scanlines: scanlines(width, height, |x, y, out| out.push(index(x, y))),
    };
    if let Some(alphas) = alphas {
        png.before_idat.push(chunk(b"tRNS", alphas));
    }
    png
}

/// 8-bit RGB in Adam7 order.
pub fn rgb_interlaced(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Png {
    const PASSES: [(u32, u32, u32, u32); 7] = [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];
    let mut out = Vec::new();
    for (x0, y0, dx, dy) in PASSES {
        if x0 >= width || y0 >= height {
            continue;
        }
        for y in (y0..height).step_by(dy as usize) {
            out.push(0);
            for x in (x0..width).step_by(dx as usize) {
                out.extend_from_slice(&pixel(x, y));
            }
        }
    }
    Png {
        width,
        height,
        color_type: 2,
        depth: 8,
        interlaced: true,
        before_idat: Vec::new(),
        scanlines: out,
    }
}

/// An animated PNG of two frames: `first` is the default image (the `IDAT` data), `second` is
/// the next frame (`fdAT`).
pub fn apng_rgb(width: u32, height: u32, first: [u8; 3], second: [u8; 3]) -> Vec<u8> {
    let frame =
        |colour: [u8; 3]| scanlines(width, height, |_, _, out| out.extend_from_slice(&colour));
    let control = |sequence: u32| {
        let mut data = Vec::with_capacity(26);
        data.extend_from_slice(&sequence.to_be_bytes());
        data.extend_from_slice(&width.to_be_bytes());
        data.extend_from_slice(&height.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&10u16.to_be_bytes());
        data.extend_from_slice(&[0, 0]);
        chunk(b"fcTL", &data)
    };
    let mut animation = Vec::new();
    animation.extend_from_slice(&2u32.to_be_bytes());
    animation.extend_from_slice(&0u32.to_be_bytes());
    let mut next_frame = 2u32.to_be_bytes().to_vec();
    next_frame.extend_from_slice(&zlib_stored(&frame(second)));

    let head = Png {
        width,
        height,
        color_type: 2,
        depth: 8,
        interlaced: false,
        before_idat: Vec::new(),
        scanlines: Vec::new(),
    };
    let mut out = SIGNATURE.to_vec();
    out.extend_from_slice(&chunk(b"IHDR", &head.ihdr_data()));
    out.extend_from_slice(&chunk(b"acTL", &animation));
    out.extend_from_slice(&control(0));
    out.extend_from_slice(&chunk(b"IDAT", &zlib_stored(&frame(first))));
    out.extend_from_slice(&control(1));
    out.extend_from_slice(&chunk(b"fdAT", &next_frame));
    out.extend_from_slice(&chunk(b"IEND", &[]));
    out
}

/// The `iCCP` chunk carrying `profile`.
pub fn icc_chunk(profile: &[u8]) -> Vec<u8> {
    let mut data = b"profile".to_vec();
    data.push(0);
    data.push(0);
    data.extend_from_slice(&zlib_stored(profile));
    chunk(b"iCCP", &data)
}

/// The same PNG with one more chunk straight after the header.
pub fn with_chunk_after_header(png: &[u8], extra: &[u8]) -> Vec<u8> {
    let cut = 8 + 25;
    let mut out = png[..cut].to_vec();
    out.extend_from_slice(extra);
    out.extend_from_slice(&png[cut..]);
    out
}

/// The same PNG padded with an ancillary text chunk to exactly `size` bytes (the picture is
/// unchanged).
pub fn pad_to(png: &[u8], size: usize) -> Vec<u8> {
    assert!(size >= png.len() + 16, "the padding needs room for a chunk");
    let mut data = b"pad\0".to_vec();
    let filler = size - png.len() - 12 - data.len();
    data.extend((0..filler).map(|i| b'a' + (i % 23) as u8));
    let out = with_chunk_after_header(png, &chunk(b"tEXt", &data));
    assert_eq!(out.len(), size);
    out
}

/// A small slide-like picture: a gradient with sharp black and white stripes.
pub fn slide_pixel(width: u32, height: u32) -> impl Fn(u32, u32) -> [u8; 3] {
    let across = u64::from(width.saturating_sub(1).max(1));
    let down = u64::from(height.saturating_sub(1).max(1));
    let diagonal = u64::from((width + height).saturating_sub(2).max(1));
    move |x, y| {
        let band = (y / 8) % 4;
        let on = (x / 2) % 2 == 0;
        if band == 0 && on {
            return [0, 0, 0];
        }
        if band == 1 && on {
            return [255, 255, 255];
        }
        [
            (u64::from(x) * 255 / across) as u8,
            (u64::from(y) * 255 / down) as u8,
            ((u64::from(x) + u64::from(y)) * 255 / diagonal) as u8,
        ]
    }
}

/// Noise over a gradient, each channel moved by up to `mask / 2` levels (`mask` is 3, 7, 15 or
/// 31): JPEG cannot squeeze it much, so its size moves with quality.
pub fn noisy_pixel(width: u32, height: u32, seed: u64, mask: u64) -> impl Fn(u32, u32) -> [u8; 3] {
    let base = slide_pixel(width, height);
    move |x, y| {
        let mut h = u64::from(x).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ u64::from(y).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ seed;
        h ^= h >> 29;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 32;
        let pixel = base(x, y);
        let jitter = |shift: u32, value: u8| {
            let delta = ((h >> shift) & mask) as i32 - (mask / 2) as i32;
            (i32::from(value) + delta).clamp(0, 255) as u8
        };
        [
            jitter(0, pixel[0]),
            jitter(8, pixel[1]),
            jitter(16, pixel[2]),
        ]
    }
}

/// Fully random pixels: the least compressible picture.
pub fn random_pixel(seed: u64) -> impl Fn(u32, u32) -> [u8; 3] {
    move |x, y| {
        let mut h = u64::from(x).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ u64::from(y).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ seed;
        h ^= h >> 29;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 32;
        [h as u8, (h >> 8) as u8, (h >> 16) as u8]
    }
}

pub fn slide_png(width: u32, height: u32) -> Vec<u8> {
    rgb(width, height, slide_pixel(width, height)).bytes()
}

/// A real, small PNG of exactly `size` bytes whose picture depends on `seed`.
pub fn png_sized(size: usize, seed: u8) -> Vec<u8> {
    let small = rgb(8, 8, |x, y| {
        [
            seed.wrapping_mul(37),
            (x * 30) as u8,
            seed.wrapping_add((y * 20) as u8),
        ]
    })
    .bytes();
    pad_to(&small, size)
}

/// Bytes that start like a JPEG and are never decoded (a file that needs no conversion).
pub fn fake_jpeg(size: usize, seed: u8) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE0];
    out.extend((0..size.saturating_sub(6)).map(|i| (i as u8).wrapping_add(seed)));
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

/// Bytes that start like a WebP and are never decoded.
pub fn fake_webp(size: usize) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&((size as u32).saturating_sub(8)).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.resize(size, 0);
    out
}
