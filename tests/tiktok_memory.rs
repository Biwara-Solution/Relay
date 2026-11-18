//! Memory stays flat while 512 MiB go through the TikTok upload as 10 MiB chunks. This binary holds
//! a single test so that nothing else moves the process high-water mark (`VmHWM`).
#![cfg(target_os = "linux")]

mod support;

use relay::secret::Secret;
use relay::tiktok::upload::{ChunkPlan, DEFAULT_CHUNK, upload_chunks};

use support::sink::Sink;
use support::source::GeneratedSource;
use support::{fast_http, vm_hwm_kb};

const MIB: u64 = 1024 * 1024;

#[tokio::test]
async fn memory_flat() {
    let size = 512 * MIB;
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    assert_eq!(plan.total_chunk_count, 51);
    let sink = Sink::start().await;
    for _ in 0..plan.total_chunk_count - 1 {
        sink.answer_next(206, &[]);
    }
    sink.answer_next(201, &[]);
    let source = GeneratedSource::new(size, "video/mp4");
    let url = Secret::new(sink.url("/upload/abc?upload_id=x"));

    let before = vm_hwm_kb();
    upload_chunks(&fast_http(), &url, &source, &plan, "video/mp4")
        .await
        .expect("uploaded");
    let after = vm_hwm_kb();

    let seen = sink.requests();
    assert_eq!(seen.len() as u64, plan.total_chunk_count);
    let mut total = 0;
    for (index, request) in seen.iter().enumerate() {
        let range = plan.range(index as u64);
        assert_eq!(request.method, "PUT");
        assert_eq!(request.bytes, range.byte_len(), "chunk {index}");
        assert_eq!(
            request.header("content-range"),
            Some(format!("bytes {}-{}/{}", range.first, range.last, size).as_str())
        );
        assert_eq!(
            request.header("content-length"),
            Some(range.byte_len().to_string().as_str())
        );
        total += request.bytes;
    }
    assert_eq!(total, size);
    // The last chunk takes the remainder: 12 MiB at most is held, never the file.
    let largest = seen.iter().map(|r| r.bytes).max().expect("requests");
    assert!(largest < 2 * DEFAULT_CHUNK);
    let grown_kb = after.saturating_sub(before);
    assert!(
        grown_kb < 64 * 1024,
        "the high-water mark grew by {grown_kb} kB"
    );
}
