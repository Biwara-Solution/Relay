//! Image conversion at publish time: a deterministic JPEG rendering of an approved image.
//!
//! The approved PNG stays the archive copy; what is sent is a pure function of its bytes, the
//! platform's policy and [`CONVERTER_ID`]. Nothing here touches storage, a clock or a random
//! source. Rules C1 to C8 of the plan:
//!
//! - the real type of a file is sniffed from its bytes, the stored MIME is never trusted;
//! - an image is converted only if its type is not accepted or it is over the byte limit;
//! - a converted output is always a JPEG, never resized, with no metadata; a file that passes
//!   through is sent **as it is** and may carry EXIF (the GPS position of a photo), XMP or text
//!   chunks: [`Prepared::carries_metadata`] says so, and [`convert_clean`] converts such a file
//!   instead of passing it through;
//! - the decoder runs under hard limits (decompression bombs) and the size of the source and of
//!   the pixel buffer are known before any pixel is decoded.
//!
//! The pure function is [`convert`]: blocking, with no storage, clock or randomness; the caller
//! (the host application) supplies the blocking pool, the semaphore and the
//! timeout.

pub mod decode;
pub mod encode;
pub mod fit;
pub mod flatten;
pub mod policy;
pub mod sniff;

use sha2::{Digest, Sha256};

pub use fit::fit_quality;
pub use flatten::flatten_on_background;
pub use policy::{ImagePolicy, ImageUse, policy_for};
pub use sniff::{SourceKind, carries_metadata, header_size, needs_conversion, sniff};

/// Bumped whenever the output of a conversion could change (C6): the pinned `image` or
/// `moxcms` versions, or any constant of this module. A pinned-hash test
/// (`relay/tests/imaging.rs`) fails on a change of output and names this constant.
///
/// Documentation read before the code (15 Nov 2026, the pinned versions):
/// - `image` 0.25.10 (crates.io, published 2026-03-10): `ImageReader::{with_format, limits,
///   into_decoder}`, `ImageDecoder::{dimensions, color_type, orientation, icc_profile}`,
///   `DynamicImage::{from_decoder, apply_orientation, into_rgb8, into_rgba8}`,
///   `metadata::Orientation`, `Limits` (non-exhaustive: assign the fields), `JpegEncoder::
///   {new_with_quality, encode}`. Pages: docs.rs/image/0.25.10/image/{struct.ImageReader.html,
///   trait.ImageDecoder.html, enum.DynamicImage.html, struct.Limits.html,
///   codecs/jpeg/struct.JpegEncoder.html, metadata/enum.Orientation.html} and the source page
///   docs.rs/image/0.25.10/src/image/io/image_reader_type.rs.html (`into_decoder` sets the
///   limits on the decoder).
/// - `moxcms` 0.8.1 (crates.io, published 2026-03-07): `ColorProfile::{new_from_slice,
///   new_srgb}`, `create_transform_8bit(src_layout, &dst, dst_layout, TransformOptions)`,
///   `TransformExecutor::transform(&self, &[u8], &mut [u8])`. Pages:
///   docs.rs/moxcms/0.8.1/moxcms/{struct.ColorProfile.html, struct.TransformOptions.html,
///   trait.TransformExecutor.html, enum.Layout.html, enum.DataColorSpace.html}. The crate has
///   no "is this sRGB" call: an embedded profile that maps a grid of colours to themselves
///   within one level is taken as sRGB (`decode.rs`).
/// - Bluesky image types (C2): the plan and stage 2 take `image/jpeg`, `image/png` and
///   `image/webp` at 1 000 000 bytes (`app.bsky.embed.images`). UNCONFIRMED on 15 Nov 2026
///   by this task: the lexicon file on raw.githubusercontent.com answered 404 and
///   docs.bsky.app / bsky.network answered an empty page through the fetch tool; the table
///   in `bluesky::rules()` is unchanged.
pub const CONVERTER_ID: &str = "social-img/1";
/// The colour an alpha channel is flattened onto (C3).
pub const BACKGROUND: [u8; 3] = [255, 255, 255];
/// The first quality tried.
pub const START_QUALITY: u8 = 92;
/// The lowest quality tried; below it the image is refused as too big (C4).
pub const MIN_QUALITY: u8 = 50;
/// The largest source image that is read (C5).
pub const MAX_SOURCE_BYTES: u64 = 40 * 1024 * 1024;
/// The most pixels a source may have (C5).
pub const MAX_PIXELS: u64 = 16_000_000;
/// The longest side of a source, in pixels (C5).
pub const MAX_SIDE: u32 = 16_000;
/// The most memory the decoder may allocate (C5).
pub const MAX_ALLOC: u64 = 192 * 1024 * 1024;

/// What a conversion produced, or what a passthrough measured.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Prepared {
    /// `Some` for a conversion kept in memory (C5); `None` for a passthrough and for hash-only
    /// use.
    pub bytes: Option<bytes::Bytes>,
    pub mime: &'static str,
    pub byte_size: u64,
    pub width: u32,
    pub height: u32,
    /// The SHA-256 of the approved bytes, hex.
    pub source_sha256: String,
    /// The SHA-256 of the bytes that leave the service, hex.
    pub sent_sha256: String,
    pub converted: bool,
    pub quality: Option<u8>,
    /// True for a passthrough whose bytes carry EXIF, XMP, Photoshop or PNG text metadata (see
    /// [`carries_metadata`]). Always false for a conversion, which writes none.
    pub carries_metadata: bool,
}

impl Prepared {
    /// A file that was **measured** and is sent as it is: nothing converted, no bytes kept, the sent
    /// hash is the source hash and no metadata is claimed. For a service that streams a file once
    /// while it hashes and measures it (it cannot call the passthrough that reads a whole buffer),
    /// and for a test double.
    pub fn measured(
        mime: &'static str,
        byte_size: u64,
        width: u32,
        height: u32,
        sha256: String,
    ) -> Prepared {
        Prepared {
            bytes: None,
            mime,
            byte_size,
            width,
            height,
            source_sha256: sha256.clone(),
            sent_sha256: sha256,
            converted: false,
            quality: None,
            carries_metadata: false,
        }
    }

    /// The same file as a conversion: `bytes` is what is sent (`None` when only hashed), with its
    /// hash and the quality it was encoded at.
    pub fn with_conversion(
        mut self,
        bytes: Option<bytes::Bytes>,
        sent_sha256: String,
        quality: Option<u8>,
    ) -> Prepared {
        self.bytes = bytes;
        self.sent_sha256 = sent_sha256;
        self.quality = quality;
        self.converted = true;
        self
    }

    /// Says whether the sent bytes carry EXIF, XMP, Photoshop or PNG text metadata.
    pub fn with_metadata(mut self, carries_metadata: bool) -> Prepared {
        self.carries_metadata = carries_metadata;
        self
    }
}

/// Why an image could not be prepared. Everything here happens before any platform request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConvertError {
    #[error("source too big")]
    SourceTooBig,
    #[error("source changed")]
    SourceChanged,
    #[error("not convertible")]
    NotConvertible,
    #[error("pixels")]
    Pixels,
    #[error("decode")]
    Decode,
    #[error("encode")]
    Encode,
    #[error("too big at minimum quality")]
    TooBigAtMinQuality { smallest: u64, limit: u64 },
    #[error("timeout")]
    Timeout,
    #[error("too much memory")]
    TooMuchMemory,
}

/// The MIME type a passthrough of this kind reports.
pub fn mime_of(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Png => "image/png",
        SourceKind::Jpeg => "image/jpeg",
        SourceKind::Webp => "image/webp",
        SourceKind::Other => "application/octet-stream",
    }
}

/// A file that needs nothing: sent as it is, so both hashes are the source hash. The pixel size
/// is the one the header declares (0 x 0 when the header does not say); no pixel is decoded.
fn passthrough(source: &[u8], kind: SourceKind, source_sha256: String) -> Prepared {
    let carries_metadata = carries_metadata(source, kind);
    let (width, height) = header_size(source, kind).unwrap_or((0, 0));
    Prepared {
        bytes: None,
        mime: mime_of(kind),
        byte_size: source.len() as u64,
        width,
        height,
        sent_sha256: source_sha256.clone(),
        source_sha256,
        converted: false,
        quality: None,
        carries_metadata,
    }
}

/// Pure and blocking; the caller supplies the semaphore and the timeout (C5).
/// `expected_sha256` is the approved hash, when the row has one. `keep` says whether the
/// converted bytes are returned (`Prepared::bytes`) or only measured and hashed.
///
/// A file that needs nothing passes through (both hashes are the source hash); one that does
/// is decoded under the caps of C5, never resized, and encoded at the highest JPEG quality
/// whose measured size fits the policy's byte limit.
///
/// A passthrough is the file as it is: its pixel size is checked against the policy's
/// `max_pixels` (a header that declares more is [`ConvertError::Pixels`]), but its metadata is
/// kept. Use [`convert_clean`] to send no metadata at all.
pub fn convert(
    source: &[u8],
    expected_sha256: Option<&str>,
    policy: &ImagePolicy,
    keep: bool,
) -> Result<Prepared, ConvertError> {
    convert_with(source, expected_sha256, policy, keep, false)
}

/// Like [`convert`], but a file that carries metadata (EXIF with the GPS position of a photo, XMP,
/// PNG text) is never passed through: a JPEG or PNG is decoded, oriented and written again as a
/// JPEG with no metadata. A WebP that carries metadata cannot be rewritten here and is
/// [`ConvertError::NotConvertible`]. Use it for pictures a person took.
pub fn convert_clean(
    source: &[u8],
    expected_sha256: Option<&str>,
    policy: &ImagePolicy,
    keep: bool,
) -> Result<Prepared, ConvertError> {
    convert_with(source, expected_sha256, policy, keep, true)
}

fn convert_with(
    source: &[u8],
    expected_sha256: Option<&str>,
    policy: &ImagePolicy,
    keep: bool,
    strip_metadata: bool,
) -> Result<Prepared, ConvertError> {
    if source.len() as u64 > MAX_SOURCE_BYTES {
        return Err(ConvertError::SourceTooBig);
    }
    let source_sha256 = hex::encode(Sha256::digest(source));
    if expected_sha256.is_some_and(|expected| !expected.eq_ignore_ascii_case(&source_sha256)) {
        return Err(ConvertError::SourceChanged);
    }
    let kind = sniff(source);
    // the platform's pixel limit holds for a file that passes through as well: its header says
    if let (Some(max), Some((width, height))) = (policy.max_pixels, header_size(source, kind))
        && u64::from(width) * u64::from(height) > max
    {
        return Err(ConvertError::Pixels);
    }
    let dirty = strip_metadata && carries_metadata(source, kind);
    if !needs_conversion(kind, source.len() as u64, policy)? {
        if !dirty {
            return Ok(passthrough(source, kind, source_sha256));
        }
        if kind == SourceKind::Webp {
            return Err(ConvertError::NotConvertible);
        }
    }
    let rgb = decode::decode_rgb(source, kind)?;
    // never resized (C4): an image over the platform's pixel limit is refused
    if policy
        .max_pixels
        .is_some_and(|max| u64::from(rgb.width()) * u64::from(rgb.height()) > max)
    {
        return Err(ConvertError::Pixels);
    }
    let (jpeg, quality) = fit_quality(policy.max_bytes, |quality| {
        encode::encode_jpeg(&rgb, quality)
    })?;
    let sent_sha256 = hex::encode(Sha256::digest(&jpeg));
    let byte_size = jpeg.len() as u64;
    Ok(Prepared {
        bytes: keep.then(|| bytes::Bytes::from(jpeg)),
        mime: "image/jpeg",
        byte_size,
        width: rgb.width(),
        height: rgb.height(),
        source_sha256,
        sent_sha256,
        converted: true,
        quality: Some(quality),
        carries_metadata: false,
    })
}

#[cfg(test)]
mod prepared_builder_tests {
    use super::*;

    #[test]
    fn a_measured_file_is_sent_as_it_is_and_a_conversion_replaces_what_is_sent() {
        let measured = Prepared::measured("image/png", 1000, 640, 480, "a".repeat(64));
        assert!(!measured.converted && measured.bytes.is_none() && measured.quality.is_none());
        assert_eq!(measured.source_sha256, measured.sent_sha256);
        assert!(!measured.carries_metadata);
        let converted = measured
            .clone()
            .with_conversion(
                Some(bytes::Bytes::from_static(b"JPEG")),
                "b".repeat(64),
                Some(90),
            )
            .with_metadata(true);
        assert!(converted.converted && converted.carries_metadata);
        assert_eq!(converted.quality, Some(90));
        assert_eq!(converted.sent_sha256, "b".repeat(64));
        assert_eq!(converted.source_sha256, "a".repeat(64));
        assert_eq!(converted.byte_size, 1000);
    }
}
