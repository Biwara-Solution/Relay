//! The highest JPEG quality whose measured size fits a byte limit (C4).

use super::{ConvertError, MIN_QUALITY, START_QUALITY};

/// The highest quality in `MIN_QUALITY..=START_QUALITY` whose *measured* size is within
/// `limit`. `encode` is injected, so a test can give it a non-monotonic size curve: every kept
/// candidate was really encoded and compared, never inferred. At most 8 encodes.
pub fn fit_quality(
    limit: Option<u64>,
    mut encode: impl FnMut(u8) -> Result<Vec<u8>, ConvertError>,
) -> Result<(Vec<u8>, u8), ConvertError> {
    let first = encode(START_QUALITY)?;
    let Some(limit) = limit else {
        return Ok((first, START_QUALITY));
    };
    if first.len() as u64 <= limit {
        return Ok((first, START_QUALITY));
    }
    let floor = encode(MIN_QUALITY)?;
    if floor.len() as u64 > limit {
        return Err(ConvertError::TooBigAtMinQuality {
            smallest: floor.len() as u64,
            limit,
        });
    }
    let mut best = (floor, MIN_QUALITY);
    // 51..=91: the two ends are already measured
    let (mut low, mut high) = (MIN_QUALITY + 1, START_QUALITY - 1);
    while low <= high {
        let mid = low + (high - low) / 2;
        let out = encode(mid)?;
        if out.len() as u64 <= limit {
            best = (out, mid);
            low = mid + 1;
        } else {
            high = mid - 1;
        }
    }
    Ok(best)
}
