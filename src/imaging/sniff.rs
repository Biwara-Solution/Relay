//! What a file really is (from its first bytes), and whether it needs converting (C1).

use super::{ConvertError, ImagePolicy};

/// The kind of an image file, by its magic bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Png,
    Jpeg,
    Webp,
    Other,
}

/// The kind of a file from its first bytes; the stored MIME is never trusted.
pub fn sniff(head: &[u8]) -> SourceKind {
    match head {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => SourceKind::Png,
        [0xFF, 0xD8, 0xFF, ..] => SourceKind::Jpeg,
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => SourceKind::Webp,
        _ => SourceKind::Other,
    }
}

/// C1. Decided from the facts alone, so a file that needs nothing is never buffered. A WebP is
/// never re-encoded: over the byte limit it is `NotConvertible`.
pub fn needs_conversion(
    kind: SourceKind,
    byte_size: u64,
    policy: &ImagePolicy,
) -> Result<bool, ConvertError> {
    let accepted = match kind {
        SourceKind::Png => policy.accepted.contains(&"image/png"),
        SourceKind::Jpeg => policy.accepted.contains(&"image/jpeg"),
        SourceKind::Webp => policy.accepted.contains(&"image/webp"),
        SourceKind::Other => false,
    };
    let over = policy.max_bytes.is_some_and(|max| byte_size > max);
    match (accepted, kind) {
        (true, SourceKind::Webp) => {
            if over {
                Err(ConvertError::NotConvertible)
            } else {
                Ok(false)
            }
        }
        (true, _) => Ok(over),
        (false, SourceKind::Png | SourceKind::Jpeg) => Ok(true),
        (false, _) => Err(ConvertError::NotConvertible),
    }
}

/// The pixel size a file declares in its header: the `IHDR` chunk of a PNG or the first
/// `SOF` segment of a JPEG. Nothing is decoded and no pixel buffer exists, so a file that
/// declares an absurd size is known before anything is allocated (C5). `None` when the header
/// does not say (a WebP, a cut file, a file that is not what its first bytes claim).
pub fn header_size(source: &[u8], kind: SourceKind) -> Option<(u32, u32)> {
    match kind {
        SourceKind::Png => png_size(source),
        SourceKind::Jpeg => jpeg_size(source),
        SourceKind::Webp | SourceKind::Other => None,
    }
}

fn png_size(source: &[u8]) -> Option<(u32, u32)> {
    if source.len() < 24 || &source[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([source[16], source[17], source[18], source[19]]);
    let height = u32::from_be_bytes([source[20], source[21], source[22], source[23]]);
    Some((width, height))
}

fn jpeg_size(source: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2usize;
    while at + 4 <= source.len() {
        if source[at] != 0xFF {
            return None;
        }
        let marker = source[at + 1];
        match marker {
            // a fill byte before the next marker
            0xFF => {
                at += 1;
                continue;
            }
            // markers that carry no length: TEM, RSTn, SOI
            0x01 | 0xD0..=0xD8 => {
                at += 2;
                continue;
            }
            // EOI, or the scan: no frame header came before it
            0xD9 | 0xDA => return None,
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes([source[at + 2], source[at + 3]]));
        if length < 2 {
            return None;
        }
        let is_frame = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_frame {
            if at + 9 > source.len() {
                return None;
            }
            let height = u16::from_be_bytes([source[at + 5], source[at + 6]]);
            let width = u16::from_be_bytes([source[at + 7], source[at + 8]]);
            return Some((u32::from(width), u32::from(height)));
        }
        at += 2 + length;
    }
    None
}

/// True when the file carries metadata that can identify a person or a place: EXIF (which holds
/// the GPS position of a photo) or XMP or Photoshop resources in a JPEG, `eXIf` and text chunks in
/// a PNG, `EXIF` and `XMP ` chunks in a WebP. Only the structure is read; nothing is decoded.
/// The colour profile and the orientation are not counted: they change how the picture looks.
pub fn carries_metadata(source: &[u8], kind: SourceKind) -> bool {
    match kind {
        SourceKind::Jpeg => jpeg_has_metadata(source),
        SourceKind::Png => png_has_metadata(source),
        SourceKind::Webp => webp_has_metadata(source),
        SourceKind::Other => false,
    }
}

fn jpeg_has_metadata(source: &[u8]) -> bool {
    let mut at = 2usize;
    while at + 4 <= source.len() {
        if source[at] != 0xFF {
            return false;
        }
        match source[at + 1] {
            0xFF => {
                at += 1;
                continue;
            }
            0x01 | 0xD0..=0xD8 => {
                at += 2;
                continue;
            }
            // EOI, or the scan: the segments of the header are over
            0xD9 | 0xDA => return false,
            marker => {
                let length = usize::from(u16::from_be_bytes([source[at + 2], source[at + 3]]));
                if length < 2 {
                    return false;
                }
                let body = source
                    .get(at + 4..(at + 2 + length).min(source.len()))
                    .unwrap_or(&[]);
                let marked = match marker {
                    0xE1 => {
                        body.starts_with(b"Exif\0\0")
                            || body.starts_with(b"http://ns.adobe.com/xap/1.0/\0")
                    }
                    0xED => body.starts_with(b"Photoshop 3.0\0"),
                    _ => false,
                };
                if marked {
                    return true;
                }
                at += 2 + length;
            }
        }
    }
    false
}

fn png_has_metadata(source: &[u8]) -> bool {
    let mut at = 8usize;
    while at + 8 <= source.len() {
        let length =
            u32::from_be_bytes([source[at], source[at + 1], source[at + 2], source[at + 3]])
                as usize;
        let kind = &source[at + 4..at + 8];
        if matches!(kind, b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt") {
            return true;
        }
        if kind == b"IEND" {
            return false;
        }
        at = match at.checked_add(12).and_then(|next| next.checked_add(length)) {
            Some(next) => next,
            None => return false,
        };
    }
    false
}

fn webp_has_metadata(source: &[u8]) -> bool {
    let mut at = 12usize;
    while at + 8 <= source.len() {
        let kind = &source[at..at + 4];
        if kind == b"EXIF" || kind == b"XMP " {
            return true;
        }
        let length = u32::from_le_bytes([
            source[at + 4],
            source[at + 5],
            source[at + 6],
            source[at + 7],
        ]) as usize;
        // chunks are padded to an even length
        at = match at
            .checked_add(8)
            .and_then(|next| next.checked_add(length + (length & 1)))
        {
            Some(next) => next,
            None => return false,
        };
    }
    false
}
