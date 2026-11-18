//! Memory while a carousel of 20 pages of 2 MiB is turned into a PDF. This binary holds a single
//! test so that nothing else moves the process high-water mark (`VmHWM`).
#![cfg(target_os = "linux")]

mod support;

use relay::linkedin::carousel::{CarouselLimits, CarouselPage, PageMime, build_pdf};
use support::vm_hwm_kb;

const MIB: usize = 1024 * 1024;

/// A baseline JPEG of 8 x 8 pixels, one component: SOI, DQT, SOF0, two DHT, SOS, EOI.
const JPEG_8X8_GRAY_HEX: &str = concat!(
    "ffd8ffdb00430001010101010101010101010101010101010101010101010101",
    "0101010101010101010101010101010101010101010101010101010101010101",
    "01010101010101ffc0000b080008000801011100ffc400140001000000000000",
    "00000000000000000000ffc40014100100000000000000000000000000000000",
    "ffda0008010100003f003fffd9",
);

/// Page `n`: the JPEG with filler between the scan and the end marker, 2 MiB in all.
fn page(n: usize) -> CarouselPage {
    let mut bytes = hex::decode(JPEG_8X8_GRAY_HEX).expect("the hex literal is valid");
    // The frame says 1000 x 1000 pixels, so the page passes the pixel limit.
    let sof = bytes
        .windows(2)
        .position(|pair| pair == [0xFF, 0xC0])
        .expect("a SOF0");
    bytes[sof + 5..sof + 7].copy_from_slice(&1000u16.to_be_bytes());
    bytes[sof + 7..sof + 9].copy_from_slice(&1000u16.to_be_bytes());
    let tail = bytes.split_off(bytes.len() - 2);
    let filler = 2 * MIB - bytes.len() - tail.len();
    bytes.extend(std::iter::repeat_n(0x50 + (n % 16) as u8, filler));
    bytes.extend(tail);
    assert_eq!(bytes.len(), 2 * MIB);
    CarouselPage {
        mime: PageMime::Jpeg,
        bytes,
    }
}

#[test]
fn carousel_memory_flat() {
    let before = vm_hwm_kb();
    // The pages are made one at a time, as the builder asks for them.
    let pages = (0..20).map(|n| Ok(page(n)));
    let pdf = build_pdf(pages, &CarouselLimits::default()).expect("the pdf");
    let after = vm_hwm_kb();

    assert!(pdf.starts_with(b"%PDF-"));
    assert!(pdf.len() > 20 * 2 * MIB, "every page is in the document");
    assert!(pdf.len() < 90_000_000);
    let grown_kb = after.saturating_sub(before);
    assert!(
        grown_kb < 300 * 1024,
        "the high-water mark grew by {grown_kb} kB"
    );
}
