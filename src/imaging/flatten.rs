//! Alpha onto a background, in integer arithmetic (C3).

use super::BACKGROUND;

/// Integer compositing onto [`BACKGROUND`] in sRGB space: `(c*a + bg*(255-a) + 127) / 255`.
/// Alpha 255 is the identity, alpha 0 is the background.
pub fn flatten_on_background(rgba: &image::RgbaImage) -> image::RgbImage {
    let mut out = image::RgbImage::new(rgba.width(), rgba.height());
    for (src, dst) in rgba.pixels().zip(out.pixels_mut()) {
        let alpha = u32::from(src[3]);
        for (channel, background) in BACKGROUND.iter().enumerate() {
            let composed =
                u32::from(src[channel]) * alpha + u32::from(*background) * (255 - alpha) + 127;
            dst[channel] = (composed / 255) as u8;
        }
    }
    out
}
