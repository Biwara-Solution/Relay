//! Encoding the JPEG that is sent (C4, C6).

use super::ConvertError;

/// One JPEG of `rgb` at `quality`, with no EXIF, ICC or thumbnail. The encoder is the pinned
/// `image` JPEG encoder: pure Rust, no clock, no randomness, so the same pixels and quality
/// give the same bytes.
pub fn encode_jpeg(rgb: &image::RgbImage, quality: u8) -> Result<Vec<u8>, ConvertError> {
    let mut out = Vec::with_capacity(256 * 1024);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|_| ConvertError::Encode)?;
    Ok(out)
}
