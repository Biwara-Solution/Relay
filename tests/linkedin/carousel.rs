//! N14: the carousel PDF. Deterministic, pinned by a hash, read back with a PDF reader, and
//! refused before any output when a limit or a page is wrong.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use relay::linkedin::carousel::{CarouselLimits, CarouselPage, PageMime, PdfError, build_pdf};
use sha2::{Digest, Sha256};

/// The SHA-256 of the PDF built from the three fixture pages. A change of the writer, of the
/// deflate level or of the page layout changes it, and then it is changed here on purpose.
const EXPECTED_PDF_SHA256: &str =
    "da6c2a5d40011f67c09f95c1c282c2448eeb8acdca9a0d910632499ff2df8693";

/// A baseline JPEG of 8 x 8 pixels, one component (mid grey): SOI, DQT, SOF0, two DHT, SOS, EOI.
const JPEG_8X8_GRAY_HEX: &str = concat!(
    "ffd8ffdb00430001010101010101010101010101010101010101010101010101",
    "0101010101010101010101010101010101010101010101010101010101010101",
    "01010101010101ffc0000b080008000801011100ffc400140001000000000000",
    "00000000000000000000ffc40014100100000000000000000000000000000000",
    "ffda0008010100003f003fffd9",
);

fn jpeg() -> Vec<u8> {
    hex::decode(JPEG_8X8_GRAY_HEX).expect("the hex literal is valid")
}

/// The same JPEG with the frame size patched to `width` x `height`.
fn jpeg_sized(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = jpeg();
    let at = bytes
        .windows(2)
        .position(|pair| pair == [0xFF, 0xC0])
        .expect("a SOF0");
    bytes[at + 5..at + 7].copy_from_slice(&height.to_be_bytes());
    bytes[at + 7..at + 9].copy_from_slice(&width.to_be_bytes());
    bytes
}

/// The JPEG with `extra` bytes of filler between the scan and the end marker.
fn jpeg_padded(extra: usize) -> Vec<u8> {
    let mut bytes = jpeg_sized(1000, 1000);
    let end = bytes.len() - 2;
    let tail = bytes.split_off(end);
    bytes.extend(std::iter::repeat_n(0x55u8, extra));
    bytes.extend(tail);
    bytes
}

fn encode_png(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(data).expect("pixels");
        writer.finish().expect("end");
    }
    out
}

fn png_rgb(width: u32, height: u32) -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&[(x * 6) as u8, (y * 8) as u8, ((x + y) * 3) as u8]);
        }
    }
    encode_png(width, height, png::ColorType::Rgb, &data)
}

fn png_rgba(width: u32, height: u32) -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&[
                (255 - x * 5) as u8,
                (y * 7) as u8,
                ((x * y) % 256) as u8,
                ((x * 9 + y * 3) % 256) as u8,
            ]);
        }
    }
    encode_png(width, height, png::ColorType::Rgba, &data)
}

fn png_gray(width: u32, height: u32) -> Vec<u8> {
    encode_png(
        width,
        height,
        png::ColorType::Grayscale,
        &vec![7u8; width as usize * height as usize],
    )
}

fn png_page(bytes: Vec<u8>) -> CarouselPage {
    CarouselPage {
        mime: PageMime::Png,
        bytes,
    }
}

fn jpeg_page(bytes: Vec<u8>) -> CarouselPage {
    CarouselPage {
        mime: PageMime::Jpeg,
        bytes,
    }
}

/// An RGB PNG, an RGBA PNG and a JPEG.
fn fixture_pages() -> Vec<CarouselPage> {
    vec![
        png_page(png_rgb(40, 30)),
        png_page(png_rgba(40, 30)),
        jpeg_page(jpeg()),
    ]
}

fn build(pages: Vec<CarouselPage>) -> Result<Vec<u8>, PdfError> {
    build_pdf(pages.into_iter().map(Ok), &CarouselLimits::default())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|part| part == needle)
}

#[test]
fn carousel_pdf_is_deterministic_and_pinned() {
    let first = build(fixture_pages()).expect("the pdf");
    let second = build(fixture_pages()).expect("the pdf");
    assert_eq!(first, second, "equal pages give equal bytes");
    assert!(first.starts_with(b"%PDF-"));
    let digest = hex::encode(Sha256::digest(&first));
    assert_eq!(
        digest, EXPECTED_PDF_SHA256,
        "the hash of the fixture PDF is {digest}"
    );
}

#[test]
fn carousel_pdf_reads_back() {
    let pdf = build(fixture_pages()).expect("the pdf");
    let doc = lopdf::Document::load_mem(&pdf).expect("a PDF reader opens it");
    let pages = doc.get_pages();
    assert_eq!(pages.len(), 3);

    // (width, height, filter, colour space, has a soft mask)
    type ExpectedPage<'a> = (f32, f32, &'a [u8], &'a [u8], bool);
    let expected: [ExpectedPage; 3] = [
        (40.0, 30.0, &b"FlateDecode"[..], &b"DeviceRGB"[..], false),
        (40.0, 30.0, &b"FlateDecode"[..], &b"DeviceRGB"[..], true),
        (8.0, 8.0, &b"DCTDecode"[..], &b"DeviceGray"[..], false),
    ];
    for ((number, page_id), (width, height, filter, space, mask)) in pages.iter().zip(expected) {
        let page = doc.get_dictionary(*page_id).expect("a page");
        let media_box: Vec<f32> = page
            .get(b"MediaBox")
            .expect("a MediaBox")
            .as_array()
            .expect("an array")
            .iter()
            .map(|value| value.as_float().expect("a number"))
            .collect();
        assert_eq!(media_box, vec![0.0, 0.0, width, height], "page {number}");

        let resources = page
            .get(b"Resources")
            .expect("resources")
            .as_dict()
            .expect("a dictionary");
        let images = resources
            .get(b"XObject")
            .expect("images")
            .as_dict()
            .expect("a dictionary");
        let image_id = images
            .get(b"Im0")
            .expect("the image")
            .as_reference()
            .expect("a reference");
        let image = doc
            .get_object(image_id)
            .expect("the image object")
            .as_stream()
            .expect("a stream");
        assert_eq!(
            image.dict.get(b"Filter").expect("a filter").as_name().ok(),
            Some(filter),
            "page {number}"
        );
        assert_eq!(
            image
                .dict
                .get(b"ColorSpace")
                .expect("a colour space")
                .as_name()
                .ok(),
            Some(space),
            "page {number}"
        );
        assert_eq!(image.dict.has(b"SMask"), mask, "page {number}");
        assert_eq!(
            image.dict.get(b"Width").expect("width").as_float().ok(),
            Some(width)
        );
    }

    // The JPEG is the approved file, byte for byte.
    let last = *pages.get(&3).expect("page 3");
    let page = doc.get_dictionary(last).expect("a page");
    let image_id = page
        .get(b"Resources")
        .and_then(|value| value.as_dict())
        .and_then(|resources| resources.get(b"XObject"))
        .and_then(|value| value.as_dict())
        .and_then(|images| images.get(b"Im0"))
        .and_then(|value| value.as_reference())
        .expect("the image of page 3");
    let image = doc
        .get_object(image_id)
        .and_then(|object| object.as_stream())
        .expect("a stream");
    assert_eq!(image.content, jpeg());

    // Nothing that dates or identifies the file.
    assert!(!doc.trailer.has(b"Info"), "no /Info");
    assert!(!doc.trailer.has(b"ID"), "no /ID");
    for needle in [
        &b"CreationDate"[..],
        b"ModDate",
        b"/Producer",
        b"/Creator",
        b"/Info",
        b"/ID",
    ] {
        assert!(
            !contains(&pdf, needle),
            "the PDF holds {}",
            String::from_utf8_lossy(needle)
        );
    }
}

#[test]
fn carousel_page_order_follows_input() {
    let wide = |width| png_page(png_rgb(width, 10));
    let widths = |pdf: &[u8]| -> Vec<f32> {
        let doc = lopdf::Document::load_mem(pdf).expect("a PDF");
        doc.get_pages()
            .values()
            .map(|id| {
                let page = doc.get_dictionary(*id).expect("a page");
                let media_box = page.get(b"MediaBox").and_then(|v| v.as_array());
                media_box.expect("a box")[2].as_float().expect("a number")
            })
            .collect()
    };
    let forward = build(vec![wide(10), wide(20), wide(30)]).expect("pdf");
    let shuffled = build(vec![wide(30), wide(10), wide(20)]).expect("pdf");
    assert_eq!(widths(&forward), vec![10.0, 20.0, 30.0]);
    assert_eq!(widths(&shuffled), vec![30.0, 10.0, 20.0]);
    assert_ne!(forward, shuffled);
}

#[test]
fn carousel_rejects_corrupt_jpeg_and_png_before_output() {
    let good = || png_page(png_rgb(16, 16));

    // A JPEG that stops before its end marker.
    let mut cut = jpeg();
    cut.truncate(cut.len() - 2);
    assert_eq!(
        build(vec![good(), jpeg_page(cut)]),
        Err(PdfError::Format { page: 2 })
    );
    // Not a JPEG at all, empty, or the start of one.
    for bytes in [vec![], vec![0xFF, 0xD8], b"not an image".to_vec()] {
        assert_eq!(
            build(vec![jpeg_page(bytes), good()]),
            Err(PdfError::Format { page: 1 })
        );
    }
    // No frame header before the scan.
    let mut no_frame = jpeg();
    let sof = no_frame
        .windows(2)
        .position(|pair| pair == [0xFF, 0xC0])
        .expect("a SOF0");
    no_frame.drain(sof..sof + 13);
    assert_eq!(
        build(vec![good(), jpeg_page(no_frame)]),
        Err(PdfError::Format { page: 2 })
    );
    // Four components (CMYK) are not carried.
    let mut cmyk = jpeg();
    let sof = cmyk
        .windows(2)
        .position(|pair| pair == [0xFF, 0xC0])
        .expect("a SOF0");
    cmyk[sof + 9] = 4;
    assert_eq!(
        build(vec![good(), jpeg_page(cmyk)]),
        Err(PdfError::Format { page: 2 })
    );
    // A zero size.
    assert_eq!(
        build(vec![jpeg_page(jpeg_sized(0, 8)), good()]),
        Err(PdfError::Format { page: 1 })
    );

    // A PNG that stops in the middle, or has a damaged byte inside, or is something else.
    let whole = png_rgb(40, 30);
    let half = whole[..whole.len() / 2].to_vec();
    assert_eq!(
        build(vec![good(), png_page(half)]),
        Err(PdfError::Decode { page: 2 })
    );
    let mut damaged = whole.clone();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0xFF;
    assert_eq!(
        build(vec![png_page(damaged), good()]),
        Err(PdfError::Decode { page: 1 })
    );
    assert_eq!(
        build(vec![good(), png_page(jpeg())]),
        Err(PdfError::Format { page: 2 })
    );
    assert_eq!(
        build(vec![jpeg_page(whole), good()]),
        Err(PdfError::Format { page: 1 })
    );
}

#[test]
fn carousel_output_cap() {
    let pdf = build(fixture_pages()).expect("the pdf");
    let limit = |max_output| CarouselLimits {
        max_output,
        ..CarouselLimits::default()
    };
    let at = |max_output| build_pdf(fixture_pages().into_iter().map(Ok), &limit(max_output));
    assert_eq!(at(pdf.len()).as_deref(), Ok(pdf.as_slice()));
    assert_eq!(
        at(pdf.len() - 1),
        Err(PdfError::Output {
            limit: pdf.len() - 1
        })
    );
    assert_eq!(at(100), Err(PdfError::Output { limit: 100 }));
}

#[test]
fn q_n14_limits_of_the_builder() {
    // Too few pages.
    assert_eq!(
        build(vec![png_page(png_rgb(8, 8))]),
        Err(PdfError::TooFewPages { count: 1, min: 2 })
    );
    assert_eq!(
        build(vec![]),
        Err(PdfError::TooFewPages { count: 0, min: 2 })
    );

    // 21 pages: refused, and the iterator is not read past the 21st.
    let pulled = Arc::new(AtomicUsize::new(0));
    let counter = pulled.clone();
    let pages = std::iter::repeat_with(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok::<_, io::Error>(jpeg_page(jpeg()))
    });
    assert_eq!(
        build_pdf(pages, &CarouselLimits::default()),
        Err(PdfError::TooManyPages { limit: 20 })
    );
    assert_eq!(pulled.load(Ordering::SeqCst), 21);
    // 20 pages are fine.
    assert!(build(vec![jpeg_page(jpeg()); 20]).is_ok());

    // 16 000 000 pixels fit, 16 000 001 do not (the size comes from the header).
    assert!(build(vec![jpeg_page(jpeg_sized(4000, 4000)), jpeg_page(jpeg())]).is_ok());
    assert_eq!(
        build(vec![jpeg_page(jpeg()), jpeg_page(jpeg_sized(4001, 4000))]),
        Err(PdfError::Pixels {
            page: 2,
            pixels: 16_004_000,
            limit: 16_000_000
        })
    );
    assert_eq!(
        build(vec![png_page(png_gray(4001, 4001)), jpeg_page(jpeg())]),
        Err(PdfError::Pixels {
            page: 1,
            pixels: 16_008_001,
            limit: 16_000_000
        })
    );

    // 41 MiB of files together, each of them small enough.
    let mib = 1024 * 1024;
    assert_eq!(
        build(vec![
            jpeg_page(jpeg_padded(14 * mib)),
            jpeg_page(jpeg_padded(14 * mib)),
            jpeg_page(jpeg_padded(14 * mib)),
        ]),
        Err(PdfError::Total {
            limit: 40 * mib as u64
        })
    );

    // A page whose source fails.
    let broken = vec![
        Ok(jpeg_page(jpeg())),
        Err(io::Error::other("the stored file is gone")),
    ];
    assert_eq!(
        build_pdf(broken.into_iter(), &CarouselLimits::default()),
        Err(PdfError::Source)
    );
}

#[test]
fn the_refusals_have_codes_and_are_upload_phase_refusals() {
    let error = PdfError::Pixels {
        page: 2,
        pixels: 9,
        limit: 8,
    };
    assert_eq!(error.code(), "carousel_pixels");
    let sdk = error.into_sdk();
    assert_eq!(sdk.code, "carousel_pixels");
    assert_eq!(sdk.phase, relay::error::Phase::Upload);
    assert_eq!(sdk.class, relay::error::ErrorClass::RuleRefused);
    assert!(sdk.nothing_created());
}
