//! Memory stays flat while hundreds of megabytes go through the HTTP layer, both as one streamed
//! body and as chunks cut by the chunk reader. This binary holds a single test so that nothing else
//! moves the process high-water mark.
#![cfg(target_os = "linux")]

mod support;

use relay::error::Phase;
use relay::http::generic_error;
use relay::media::{ChunkReader, MediaSource};
use reqwest::Method;

use support::sink::Sink;
use support::source::GeneratedSource;
use support::{fast_http, vm_hwm_kb};

const MIB: u64 = 1024 * 1024;

#[tokio::test]
async fn streaming_and_chunked_uploads_keep_memory_flat() {
    let sink = Sink::start().await;
    let http = fast_http();
    let before = vm_hwm_kb();

    let big = GeneratedSource::new(256 * MIB, "video/mp4");
    http.request("test", Phase::Upload, Method::PUT, &sink.url("/stream"))
        .stream(big.open().await.expect("open"), big.size(), "video/mp4")
        .timeout(std::time::Duration::from_secs(300))
        .send(generic_error)
        .await
        .expect("the streamed upload");

    let chunk = 8 * MIB;
    let file = GeneratedSource::new(128 * MIB, "video/mp4");
    let mut reader = ChunkReader::open(&file).await.expect("open");
    let mut first = 0u64;
    while first < file.size() {
        let body = reader.read_chunk(chunk as usize).await.expect("chunk");
        let last = first + chunk - 1;
        http.request("test", Phase::Commit, Method::PUT, &sink.url("/chunks"))
            .bytes(body, "video/mp4")
            .header(
                "content-range",
                &format!("bytes {first}-{last}/{}", file.size()),
            )
            .timeout(std::time::Duration::from_secs(300))
            .send(generic_error)
            .await
            .expect("a chunk");
        first += chunk;
    }
    reader.finish_expecting_eof().await.expect("the end");
    let after = vm_hwm_kb();

    let seen = sink.requests();
    assert_eq!(seen.len(), 1 + 16);
    assert_eq!(seen[0].bytes, 256 * MIB);
    assert_eq!(seen[0].header("content-length"), Some("268435456"));
    assert!(seen[0].header("transfer-encoding").is_none());
    for request in &seen[1..] {
        assert_eq!(request.bytes, chunk);
    }
    assert_eq!(reader.peak_buffer_bytes() as u64, chunk);
    let grown_kb = after.saturating_sub(before);
    assert!(
        grown_kb < 64 * 1024,
        "the high-water mark grew by {grown_kb} kB"
    );
}
