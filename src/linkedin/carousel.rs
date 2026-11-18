//! LinkedIn: the image carousel as a PDF document.
//!
//! A carousel is a document post (N13, N14): the approved images become the pages of one PDF, one
//! image per page, the page as large as the image is in pixels (one point per pixel). The
//! Documents API takes PPT, PPTX, DOC, DOCX and PDF up to 100 MB and 300 pages
//! (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/documents-api>,
//! read 15 Nov 2026); the limits here are our own and stricter (2 to 20 pages, 16 000 000 pixels
//! a page, 40 MiB of sources, 90 000 000 bytes of PDF).
//!
//! The writer is `pdf-writer` (typed, no hidden state), `png` decodes PNG pages and `miniz_oxide`
//! compresses their samples. The result is a pure function of the pages:
//!
//! - no `/Info`, no `/ID`, no date, no producer string; object numbers follow the page order
//!   (1 catalog, 2 page tree, then per page: page, content stream, image, soft mask);
//! - a JPEG goes in as it is with `/DCTDecode` (only its markers are read for the size, the
//!   number of components and the precision; no codec runs), so the bytes LinkedIn renders are
//!   the approved bytes;
//! - a PNG is decoded to 8-bit samples (palette and low bit depths expanded, 16 bit reduced),
//!   the colour samples are deflated at a fixed level, and an alpha channel becomes a separate
//!   `/SMask`; colour is taken as it is (`DeviceGray` / `DeviceRGB`), the way a PNG without a
//!   colour profile is read everywhere else in the service.
//!
//! One page is decoded at a time and dropped before the next one is read. The finished PDF is
//! held in memory (at most [`MAX_PDF_BYTES`]).

use std::io;

use pdf_writer::{Content, Filter, Name, Pdf, Rect, Ref};

use crate::error::{Phase, SdkError};

use super::errors::PLATFORM;
use super::rules::{
    CAROUSEL_MAX_IMAGES, CAROUSEL_MAX_PIXELS, CAROUSEL_MAX_TOTAL_BYTES, CAROUSEL_MIN_IMAGES,
};

/// The deflate level of every PNG plane. Changing it changes the output bytes.
pub const FLATE_LEVEL: u8 = 6;
/// The most bytes of PDF one carousel may be (the Documents page says 100 MB).
pub const MAX_PDF_BYTES: usize = 90_000_000;
/// The most memory the PNG decoder may take for one page (16 000 000 pixels of RGBA is 64 MiB).
const PNG_DECODE_BYTES: usize = 192 * 1024 * 1024;

/// The type of a page's bytes. Only these two are carousel pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageMime {
    Jpeg,
    Png,
}

impl PageMime {
    /// `image/jpeg` and `image/png`; anything else is not a carousel page.
    pub fn of(mime: &str) -> Option<PageMime> {
        match mime {
            "image/jpeg" => Some(PageMime::Jpeg),
            "image/png" => Some(PageMime::Png),
            _ => None,
        }
    }
}

/// One page: the file as it was approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarouselPage {
    pub mime: PageMime,
    pub bytes: Vec<u8>,
}

/// What a carousel may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CarouselLimits {
    pub min_pages: usize,
    pub max_pages: usize,
    /// Width times height of one page.
    pub max_pixels: u64,
    /// The finished PDF.
    pub max_output: usize,
    /// The sum of the page files.
    pub max_input: u64,
}

impl Default for CarouselLimits {
    /// 2 to 20 pages of at most 16 000 000 pixels, 40 MiB of sources, 90 000 000 bytes of PDF.
    fn default() -> CarouselLimits {
        CarouselLimits {
            min_pages: CAROUSEL_MIN_IMAGES,
            max_pages: CAROUSEL_MAX_IMAGES,
            max_pixels: CAROUSEL_MAX_PIXELS,
            max_output: MAX_PDF_BYTES,
            max_input: CAROUSEL_MAX_TOTAL_BYTES,
        }
    }
}

/// Why no PDF was made. Nothing has been sent when one of these is raised. `page` counts from 1.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PdfError {
    #[error("a carousel needs at least {min} pages, got {count}")]
    TooFewPages { count: usize, min: usize },
    #[error("a carousel takes at most {limit} pages")]
    TooManyPages { limit: usize },
    #[error("page {page} has {pixels} pixels, the limit is {limit}")]
    Pixels {
        page: usize,
        pixels: u64,
        limit: u64,
    },
    /// The bytes are not the JPEG or PNG the page is declared to be, or are a kind of JPEG the
    /// document cannot carry.
    #[error("page {page} is not a usable JPEG or PNG")]
    Format { page: usize },
    #[error("the pages together are over {limit} bytes")]
    Total { limit: u64 },
    #[error("the document would be over {limit} bytes")]
    Output { limit: usize },
    /// A PNG that does not decode.
    #[error("page {page} could not be decoded")]
    Decode { page: usize },
    /// The source of a page failed while it was read.
    #[error("a page could not be read")]
    Source,
}

impl PdfError {
    /// The code of the refusal (`carousel_*`).
    pub fn code(&self) -> &'static str {
        match self {
            PdfError::TooFewPages { .. } => "carousel_too_few_pages",
            PdfError::TooManyPages { .. } => "carousel_too_many_pages",
            PdfError::Pixels { .. } => "carousel_pixels",
            PdfError::Format { .. } => "carousel_format",
            PdfError::Total { .. } => "carousel_total",
            PdfError::Output { .. } => "carousel_output",
            PdfError::Decode { .. } => "carousel_decode",
            PdfError::Source => "carousel_source",
        }
    }

    /// The refusal as the SDK reports it: nothing was created, the upload phase.
    pub fn into_sdk(self) -> SdkError {
        SdkError::refused(PLATFORM, Phase::Upload, self.code(), &self.to_string())
    }
}

/// The colour of one image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Space {
    Gray,
    Rgb,
}

/// A page ready to be written.
enum Image {
    /// The JPEG as it is.
    Jpeg {
        width: u32,
        height: u32,
        space: Space,
    },
    /// Deflated colour samples and, when the PNG has alpha, deflated alpha samples.
    Samples {
        width: u32,
        height: u32,
        space: Space,
        colour: Vec<u8>,
        alpha: Option<Vec<u8>>,
    },
}

impl Image {
    fn size(&self) -> (u32, u32) {
        match self {
            Image::Jpeg { width, height, .. } | Image::Samples { width, height, .. } => {
                (*width, *height)
            }
        }
    }
}

/// Builds the PDF. Equal inputs give equal bytes.
///
/// The pages are read from the iterator one at a time; reading stops at the first problem and
/// never goes beyond one page past `max_pages`. Every limit is checked before a page is written
/// (the pixel count before any sample buffer exists).
pub fn build_pdf(
    pages: impl Iterator<Item = Result<CarouselPage, io::Error>>,
    limits: &CarouselLimits,
) -> Result<Vec<u8>, PdfError> {
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let tree_id = Ref::new(2);
    let mut next_id = 3;
    let mut page_ids: Vec<Ref> = Vec::new();
    let mut total: u64 = 0;

    for (index, item) in pages.enumerate() {
        let number = index + 1;
        if number > limits.max_pages {
            return Err(PdfError::TooManyPages {
                limit: limits.max_pages,
            });
        }
        let page = item.map_err(|_| PdfError::Source)?;
        total += page.bytes.len() as u64;
        if total > limits.max_input {
            return Err(PdfError::Total {
                limit: limits.max_input,
            });
        }
        let image = read_page(number, &page, limits)?;
        let mut take = || {
            let id = Ref::new(next_id);
            next_id += 1;
            id
        };
        let page_id = take();
        let content_id = take();
        let image_id = take();
        let smask_id = match &image {
            Image::Samples { alpha: Some(_), .. } => Some(take()),
            _ => None,
        };
        write_page(
            &mut pdf,
            &Written {
                tree_id,
                page_id,
                content_id,
                image_id,
                smask_id,
            },
            &image,
            &page,
        );
        page_ids.push(page_id);
        if pdf.len() > limits.max_output {
            return Err(PdfError::Output {
                limit: limits.max_output,
            });
        }
    }
    if page_ids.len() < limits.min_pages {
        return Err(PdfError::TooFewPages {
            count: page_ids.len(),
            min: limits.min_pages,
        });
    }
    pdf.pages(tree_id)
        .kids(page_ids.iter().copied())
        .count(page_ids.len() as i32);
    pdf.catalog(catalog_id).pages(tree_id);
    let bytes = pdf.finish();
    if bytes.len() > limits.max_output {
        return Err(PdfError::Output {
            limit: limits.max_output,
        });
    }
    Ok(bytes)
}

/// The object numbers of one page.
struct Written {
    tree_id: Ref,
    page_id: Ref,
    content_id: Ref,
    image_id: Ref,
    smask_id: Option<Ref>,
}

fn write_page(pdf: &mut Pdf, ids: &Written, image: &Image, source: &CarouselPage) {
    let (width, height) = image.size();
    let image_name = Name(b"Im0");

    let mut content = Content::new();
    content.save_state();
    content.transform([width as f32, 0.0, 0.0, height as f32, 0.0, 0.0]);
    content.x_object(image_name);
    content.restore_state();
    let content = content.finish();

    {
        let mut page = pdf.page(ids.page_id);
        page.parent(ids.tree_id)
            .media_box(Rect::new(0.0, 0.0, width as f32, height as f32))
            .contents(ids.content_id);
        page.resources().x_objects().pair(image_name, ids.image_id);
    }
    pdf.stream(ids.content_id, content.as_slice());

    match image {
        Image::Jpeg { space, .. } => {
            let mut xobject = pdf.image_xobject(ids.image_id, &source.bytes);
            xobject.filter(Filter::DctDecode);
            xobject.width(width as i32);
            xobject.height(height as i32);
            set_space(&mut xobject, *space);
            xobject.bits_per_component(8);
        }
        Image::Samples {
            space,
            colour,
            alpha,
            ..
        } => {
            {
                let mut xobject = pdf.image_xobject(ids.image_id, colour);
                xobject.filter(Filter::FlateDecode);
                xobject.width(width as i32);
                xobject.height(height as i32);
                set_space(&mut xobject, *space);
                xobject.bits_per_component(8);
                if let Some(mask) = ids.smask_id {
                    xobject.s_mask(mask);
                }
            }
            if let (Some(mask), Some(alpha)) = (ids.smask_id, alpha) {
                let mut xobject = pdf.image_xobject(mask, alpha);
                xobject.filter(Filter::FlateDecode);
                xobject.width(width as i32);
                xobject.height(height as i32);
                xobject.color_space().device_gray();
                xobject.bits_per_component(8);
            }
        }
    }
}

fn set_space(xobject: &mut pdf_writer::writers::ImageXObject<'_>, space: Space) {
    match space {
        Space::Gray => xobject.color_space().device_gray(),
        Space::Rgb => xobject.color_space().device_rgb(),
    }
}

fn read_page(
    number: usize,
    page: &CarouselPage,
    limits: &CarouselLimits,
) -> Result<Image, PdfError> {
    match page.mime {
        PageMime::Jpeg => read_jpeg(number, &page.bytes, limits),
        PageMime::Png => read_png(number, &page.bytes, limits),
    }
}

fn check_pixels(
    number: usize,
    width: u32,
    height: u32,
    limits: &CarouselLimits,
) -> Result<(), PdfError> {
    let pixels = u64::from(width) * u64::from(height);
    if pixels > limits.max_pixels {
        return Err(PdfError::Pixels {
            page: number,
            pixels,
            limit: limits.max_pixels,
        });
    }
    Ok(())
}

/// What the markers of a JPEG say.
struct JpegFacts {
    width: u32,
    height: u32,
    components: u8,
}

/// Reads the markers of a JPEG up to its frame header. The file must start with SOI, end with
/// EOI (trailing zero bytes are ignored), and carry a baseline, extended-sequential or
/// progressive frame of 8-bit samples with one or three components; anything else (arithmetic
/// or lossless coding, CMYK, a truncated file) is `None`. No entropy-coded data is decoded.
fn jpeg_facts(bytes: &[u8]) -> Option<JpegFacts> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let last = bytes.iter().rposition(|byte| *byte != 0)?;
    if last < 3 || bytes[last - 1] != 0xFF || bytes[last] != 0xD9 {
        return None;
    }
    let mut at = 2usize;
    loop {
        if at >= bytes.len() || bytes[at] != 0xFF {
            return None;
        }
        // Fill bytes (any number of 0xFF) may come before the marker code.
        while at < bytes.len() && bytes[at] == 0xFF {
            at += 1;
        }
        let marker = *bytes.get(at)?;
        at += 1;
        match marker {
            // TEM and the restart markers stand alone.
            0x01 | 0xD0..=0xD7 => continue,
            // A second SOI, EOI before a frame, or the scan before a frame.
            0x00 | 0xD8 | 0xD9 | 0xDA => return None,
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]));
        if length < 2 || at + length > bytes.len() {
            return None;
        }
        match marker {
            0xC0..=0xC2 => {
                if length < 8 {
                    return None;
                }
                let precision = bytes[at + 2];
                let height = u32::from(u16::from_be_bytes([bytes[at + 3], bytes[at + 4]]));
                let width = u32::from(u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]));
                let components = bytes[at + 7];
                let sized = length == 8 + 3 * usize::from(components);
                let usable = precision == 8
                    && width > 0
                    && height > 0
                    && matches!(components, 1 | 3)
                    && sized;
                return usable.then_some(JpegFacts {
                    width,
                    height,
                    components,
                });
            }
            // The other frame types: differential, lossless and arithmetic coding.
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            _ => {}
        }
        at += length;
    }
}

fn read_jpeg(number: usize, bytes: &[u8], limits: &CarouselLimits) -> Result<Image, PdfError> {
    let facts = jpeg_facts(bytes).ok_or(PdfError::Format { page: number })?;
    check_pixels(number, facts.width, facts.height, limits)?;
    Ok(Image::Jpeg {
        width: facts.width,
        height: facts.height,
        space: if facts.components == 1 {
            Space::Gray
        } else {
            Space::Rgb
        },
    })
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn read_png(number: usize, bytes: &[u8], limits: &CarouselLimits) -> Result<Image, PdfError> {
    if bytes.len() < PNG_SIGNATURE.len() || bytes[..PNG_SIGNATURE.len()] != PNG_SIGNATURE {
        return Err(PdfError::Format { page: number });
    }
    let decode_error = |_| PdfError::Decode { page: number };
    let mut decoder = png::Decoder::new_with_limits(
        io::Cursor::new(bytes),
        png::Limits {
            bytes: PNG_DECODE_BYTES,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(decode_error)?;
    let (width, height) = reader.info().size();
    if width == 0 || height == 0 {
        return Err(PdfError::Decode { page: number });
    }
    // The pixel count is checked from the header, before any sample buffer exists.
    check_pixels(number, width, height, limits)?;
    let size = reader
        .output_buffer_size()
        .ok_or(PdfError::Decode { page: number })?;
    let mut samples = vec![0u8; size];
    let frame = reader.next_frame(&mut samples).map_err(decode_error)?;
    if frame.bit_depth != png::BitDepth::Eight || frame.width != width || frame.height != height {
        return Err(PdfError::Decode { page: number });
    }
    samples.truncate(frame.line_size * frame.height as usize);
    let pixels = width as usize * height as usize;
    let planes = match frame.color_type {
        png::ColorType::Grayscale => split(&samples, pixels, 1, false),
        png::ColorType::GrayscaleAlpha => split(&samples, pixels, 1, true),
        png::ColorType::Rgb => split(&samples, pixels, 3, false),
        png::ColorType::Rgba => split(&samples, pixels, 3, true),
        // `EXPAND` turns a palette into RGB or RGBA; it never comes out as it went in.
        png::ColorType::Indexed => None,
    }
    .ok_or(PdfError::Decode { page: number })?;
    drop(samples);
    let (colour, alpha) = planes;
    Ok(Image::Samples {
        width,
        height,
        space: if frame.color_type == png::ColorType::Grayscale
            || frame.color_type == png::ColorType::GrayscaleAlpha
        {
            Space::Gray
        } else {
            Space::Rgb
        },
        colour: miniz_oxide::deflate::compress_to_vec_zlib(&colour, FLATE_LEVEL),
        alpha: alpha.map(|alpha| miniz_oxide::deflate::compress_to_vec_zlib(&alpha, FLATE_LEVEL)),
    })
}

/// Splits interleaved samples (`colours` per pixel, plus one alpha sample when `alpha`) into the
/// colour plane and the alpha plane. `None` when the buffer is not `pixels` pixels long.
fn split(
    samples: &[u8],
    pixels: usize,
    colours: usize,
    alpha: bool,
) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let stride = colours + usize::from(alpha);
    if samples.len() != pixels.checked_mul(stride)? {
        return None;
    }
    if !alpha {
        return Some((samples.to_vec(), None));
    }
    let mut colour = Vec::with_capacity(pixels * colours);
    let mut mask = Vec::with_capacity(pixels);
    for pixel in samples.chunks_exact(stride) {
        colour.extend_from_slice(&pixel[..colours]);
        mask.push(pixel[colours]);
    }
    Some((colour, Some(mask)))
}
