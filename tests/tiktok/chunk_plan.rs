//! `ChunkPlan`: the chunk arithmetic of the media transfer guide, as properties.

use relay::tiktok::upload::{
    ByteRange, ChunkPlan, DEFAULT_CHUNK, MAX_CHUNK, MAX_CHUNKS, MAX_FINAL, MAX_VIDEO, MIN_CHUNK,
    PlanError,
};

const PREFERRED: [u64; 4] = [MIN_CHUNK, DEFAULT_CHUNK, MAX_CHUNK, 0];

fn fixed_sizes() -> Vec<u64> {
    let mut sizes = vec![1, 4_999_999, 5_000_000];
    for c in [MIN_CHUNK, DEFAULT_CHUNK, MAX_CHUNK] {
        sizes.extend([c - 1, c, 2 * c - 1, 2 * c]);
    }
    sizes.extend([
        64_000_000,
        64_000_001,
        127_999_999,
        128_000_000,
        3_999_999_999,
        4_000_000_000,
        4_000_000_001,
    ]);
    sizes
}

/// A fixed pseudo-random sequence (no dependency, the same on every run).
fn random_sizes(count: usize) -> Vec<u64> {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    (0..count)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            // Spread over several orders of magnitude, including sizes above 4 GB.
            let span = [10_000_000u64, 200_000_000, 4_100_000_000][i % 3];
            1 + state % span
        })
        .collect()
}

fn assert_plan(size: u64, preferred: u64) {
    let result = ChunkPlan::new(size, preferred);
    if size == 0 || size > MAX_VIDEO {
        assert_eq!(result, Err(PlanError::Size), "size {size}");
        return;
    }
    let plan = result.unwrap_or_else(|e| panic!("size {size} preferred {preferred}: {e}"));
    let context = format!("size {size} preferred {preferred} plan {plan:?}");
    assert_eq!(plan.video_size, size, "{context}");
    assert!(
        (1..=MAX_CHUNKS).contains(&plan.total_chunk_count),
        "{context}"
    );
    assert_eq!(
        plan.total_chunk_count,
        size / plan.chunk_size,
        "floor(size / chunk_size): {context}"
    );
    // The ranges are contiguous, start at 0 and end at size - 1.
    let mut next = 0u64;
    for index in 0..plan.total_chunk_count {
        let ByteRange { first, last } = plan.range(index);
        assert_eq!(first, next, "contiguous at {index}: {context}");
        assert!(last >= first, "{context}");
        next = last + 1;
        if index + 1 < plan.total_chunk_count {
            assert_eq!(last - first + 1, plan.chunk_size, "{context}");
        }
    }
    assert_eq!(next, size, "the last range ends at size - 1: {context}");
    let last = plan.range(plan.total_chunk_count - 1);
    assert!(last.byte_len() <= MAX_FINAL, "final chunk: {context}");
    if plan.total_chunk_count > 1 {
        assert!(
            (MIN_CHUNK..=MAX_CHUNK).contains(&plan.chunk_size),
            "chunk size: {context}"
        );
    } else {
        // A video above 64 MB must be uploaded in several chunks.
        assert!(size <= MAX_CHUNK, "one chunk above 64 MB: {context}");
        assert_eq!(plan.chunk_size, size, "{context}");
    }
}

#[test]
fn q_k7_plans_hold_the_documented_properties_for_the_boundary_sizes() {
    for preferred in PREFERRED {
        for size in fixed_sizes() {
            assert_plan(size, preferred);
        }
    }
}

#[test]
fn q_k7_plans_hold_the_documented_properties_for_random_sizes() {
    for size in random_sizes(2000) {
        for preferred in PREFERRED {
            assert_plan(size, preferred);
        }
    }
}

#[test]
fn q_k7_zero_and_oversized_videos_have_no_plan() {
    for preferred in PREFERRED {
        assert_eq!(ChunkPlan::new(0, preferred), Err(PlanError::Size));
        assert_eq!(
            ChunkPlan::new(MAX_VIDEO + 1, preferred),
            Err(PlanError::Size)
        );
        assert!(ChunkPlan::new(MAX_VIDEO, preferred).is_ok());
    }
}

#[test]
fn q_k7_a_video_under_five_megabytes_is_one_chunk_of_its_own_size() {
    let plan = ChunkPlan::new(4_999_999, DEFAULT_CHUNK).expect("plan");
    assert_eq!(
        plan,
        ChunkPlan {
            video_size: 4_999_999,
            chunk_size: 4_999_999,
            total_chunk_count: 1,
        }
    );
}

#[test]
fn q_k8_twenty_five_mib_with_ten_mib_chunks_is_two_chunks_the_last_takes_the_rest() {
    let size = 25 * 1024 * 1024;
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    assert_eq!(plan.chunk_size, DEFAULT_CHUNK);
    assert_eq!(plan.total_chunk_count, 2);
    assert_eq!(
        plan.range(0),
        ByteRange {
            first: 0,
            last: DEFAULT_CHUNK - 1,
        }
    );
    assert_eq!(
        plan.range(1),
        ByteRange {
            first: DEFAULT_CHUNK,
            last: size - 1,
        }
    );
    assert_eq!(plan.range(1).byte_len(), 15 * 1024 * 1024);
}

#[test]
fn q_k8_a_file_below_twice_the_chunk_size_is_sent_whole() {
    let size = 6 * 1024 * 1024;
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    assert_eq!(plan.total_chunk_count, 1);
    assert_eq!(plan.chunk_size, size);
    assert_eq!(
        plan.range(0),
        ByteRange {
            first: 0,
            last: size - 1,
        }
    );
}
