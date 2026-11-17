//! Decoding a source image to 8-bit RGB under hard limits (C3, C5).
//!
//! The order matters and is the defence against decompression bombs: the size the header
//! declares is checked first (nothing is allocated before it is known), the decoder then runs
//! under `image::Limits`, and only after both is a pixel buffer created.

use std::io::Cursor;

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

use super::flatten::flatten_on_background;
use super::sniff::header_size;
use super::{ConvertError, MAX_ALLOC, MAX_PIXELS, MAX_SIDE, SourceKind};

/// Pixels transformed by the colour profile per call, so the scratch buffer stays small.
const PROFILE_CHUNK_PIXELS: usize = 1 << 16;

/// Decodes `source` (of `kind`) to 8-bit RGB: the header first (no pixel buffer exists before
/// the size is known), the orientation applied, an alpha channel flattened onto white, a
/// profile that is not sRGB applied. Grayscale, palette and 16-bit images are expanded or
/// reduced to 8-bit RGB; an animated PNG gives its default image.
#[allow(clippy::field_reassign_with_default)]
pub fn decode_rgb(source: &[u8], kind: SourceKind) -> Result<image::RgbImage, ConvertError> {
    let format = match kind {
        SourceKind::Png => ImageFormat::Png,
        SourceKind::Jpeg => ImageFormat::Jpeg,
        SourceKind::Webp | SourceKind::Other => return Err(ConvertError::NotConvertible),
    };
    // 1. what the header declares, before any decoder exists
    let (declared_w, declared_h) = header_size(source, kind).ok_or(ConvertError::Decode)?;
    check_size(declared_w, declared_h)?;
    // The JPEG decoder may fill a cut file with grey instead of failing: a JPEG must end with
    // its end-of-image marker (zero padding after it is allowed).
    if kind == SourceKind::Jpeg && !jpeg_is_complete(source) {
        return Err(ConvertError::Decode);
    }

    // 2. the decoder under limits
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(source), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(read_error)?;
    let (width, height) = decoder.dimensions();
    check_size(width, height)?;
    let has_alpha = decoder.color_type().has_alpha();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let profile = match decoder.icc_profile().ok().flatten() {
        Some(bytes) => profile_to_apply(&bytes)?,
        None => None,
    };

    // 3. the pixels
    let mut image = DynamicImage::from_decoder(decoder).map_err(read_error)?;
    image.apply_orientation(orientation);
    if has_alpha {
        let mut rgba = image.into_rgba8();
        if let Some(profile) = &profile {
            apply_profile(profile, &mut rgba, Layout::Rgba, 4)?;
        }
        Ok(flatten_on_background(&rgba))
    } else {
        let mut rgb = image.into_rgb8();
        if let Some(profile) = &profile {
            apply_profile(profile, &mut rgb, Layout::Rgb, 3)?;
        }
        Ok(rgb)
    }
}

/// C5: a side over 16 000 pixels or more than 16 000 000 pixels is refused; an empty image is
/// not an image.
fn check_size(width: u32, height: u32) -> Result<(), ConvertError> {
    if width == 0 || height == 0 {
        return Err(ConvertError::Decode);
    }
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(ConvertError::Pixels);
    }
    Ok(())
}

/// A limit the decoder hit is a size problem; anything else is a file that cannot be read.
fn read_error(error: ImageError) -> ConvertError {
    match error {
        ImageError::Limits(_) => ConvertError::Pixels,
        _ => ConvertError::Decode,
    }
}

/// Whether the last two bytes (ignoring zero padding) are the end-of-image marker.
fn jpeg_is_complete(source: &[u8]) -> bool {
    let end = source
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |last| last + 1);
    end >= 2 && source[end - 2..end] == [0xFF, 0xD9]
}

/// The profile to apply, if there is one that matters. No profile means sRGB. A profile that
/// cannot be parsed is `Decode`. A profile that is not for RGB samples (a gray profile on a
/// gray image) is ignored: the samples are expanded to RGB as they are. A profile that maps
/// every colour to itself within one level is sRGB and is not applied, so a picture that is
/// already sRGB keeps its exact values.
fn profile_to_apply(bytes: &[u8]) -> Result<Option<ColorProfile>, ConvertError> {
    let profile = ColorProfile::new_from_slice(bytes).map_err(|_| ConvertError::Decode)?;
    if !matches!(profile.color_space, DataColorSpace::Rgb) {
        return Ok(None);
    }
    if behaves_as_srgb(&profile)? {
        return Ok(None);
    }
    Ok(Some(profile))
}

fn behaves_as_srgb(profile: &ColorProfile) -> Result<bool, ConvertError> {
    let transform = profile
        .create_transform_8bit(
            Layout::Rgb,
            &ColorProfile::new_srgb(),
            Layout::Rgb,
            TransformOptions::default(),
        )
        .map_err(|_| ConvertError::Decode)?;
    let levels = [0u8, 36, 73, 109, 146, 182, 219, 255];
    let mut probe = Vec::with_capacity(levels.len().pow(3) * 3);
    for red in levels {
        for green in levels {
            for blue in levels {
                probe.extend_from_slice(&[red, green, blue]);
            }
        }
    }
    let mut mapped = vec![0u8; probe.len()];
    transform
        .transform(&probe, &mut mapped)
        .map_err(|_| ConvertError::Decode)?;
    Ok(probe
        .iter()
        .zip(&mapped)
        .all(|(before, after)| before.abs_diff(*after) <= 1))
}

/// Transforms the samples to sRGB in place, a chunk of pixels at a time (an alpha channel is
/// carried over untouched).
fn apply_profile(
    profile: &ColorProfile,
    samples: &mut [u8],
    layout: Layout,
    channels: usize,
) -> Result<(), ConvertError> {
    let transform = profile
        .create_transform_8bit(
            layout,
            &ColorProfile::new_srgb(),
            layout,
            TransformOptions::default(),
        )
        .map_err(|_| ConvertError::Decode)?;
    let chunk_len = PROFILE_CHUNK_PIXELS * channels;
    let mut scratch = vec![0u8; chunk_len];
    for chunk in samples.chunks_mut(chunk_len) {
        let out = &mut scratch[..chunk.len()];
        transform
            .transform(chunk, out)
            .map_err(|_| ConvertError::Decode)?;
        chunk.copy_from_slice(out);
    }
    Ok(())
}
