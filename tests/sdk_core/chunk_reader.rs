//! Cutting a stream into planned chunks without holding more than one chunk.

use relay::media::{ChunkReader, LengthKind, MediaError, MediaSource};

use crate::support::source::{GeneratedSource, ScriptedSource, Step, matches_pattern};

const MIB: usize = 1024 * 1024;

#[tokio::test]
async fn chunks_have_exactly_the_planned_lengths_and_one_buffer_is_enough() {
    let total = 10 * MIB + 123;
    let source = GeneratedSource::new(total as u64, "video/mp4");
    let mut reader = ChunkReader::open(&source).await.expect("open");
    let plan = [4 * MIB, 4 * MIB, 2 * MIB + 123];
    let mut offset = 0u64;
    for (index, len) in plan.iter().enumerate() {
        let chunk = reader.read_chunk(*len).await.expect("chunk");
        assert_eq!(chunk.len(), *len);
        assert!(
            matches_pattern(&chunk, offset),
            "chunk {index} has the wrong bytes"
        );
        offset += *len as u64;
    }
    reader
        .finish_expecting_eof()
        .await
        .expect("the stream ends where declared");
    assert_eq!(reader.consumed(), total as u64);
    assert!(
        reader.peak_buffer_bytes() <= 4 * MIB,
        "{}",
        reader.peak_buffer_bytes()
    );
}

#[tokio::test]
async fn pieces_that_straddle_a_chunk_boundary_are_split_not_lost() {
    let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    let source = ScriptedSource::exact(&data, 300);
    let mut reader = ChunkReader::open(&source).await.expect("open");
    let first = reader.read_chunk(450).await.expect("first");
    let second = reader.read_chunk(550).await.expect("second");
    assert_eq!(&first[..], &data[..450]);
    assert_eq!(&second[..], &data[450..]);
    reader.finish_expecting_eof().await.expect("exact");
}

#[tokio::test]
async fn a_shorter_stream_fails_with_a_length_mismatch() {
    let source = ScriptedSource::new(
        1000,
        vec![Step::Data(vec![7u8; 400]), Step::Data(vec![7u8; 500])],
    );
    let mut reader = ChunkReader::open(&source).await.expect("open");
    reader.read_chunk(500).await.expect("first chunk");
    let error = reader.read_chunk(500).await.expect_err("only 400 left");
    assert!(
        matches!(
            error,
            MediaError::LengthMismatch {
                declared: 1000,
                kind: LengthKind::Shorter { got: 900 }
            }
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_longer_stream_fails_at_the_final_check_before_the_last_chunk_is_sent() {
    let data = vec![1u8; 1001];
    let source = ScriptedSource::new(
        1000,
        vec![
            Step::Data(data[..600].to_vec()),
            Step::Data(data[600..].to_vec()),
        ],
    );
    let mut reader = ChunkReader::open(&source).await.expect("open");
    reader.read_chunk(500).await.expect("first");
    // The caller reads the final chunk, then must check for the end before sending it.
    let last = reader
        .read_chunk(500)
        .await
        .expect("the last chunk is readable");
    assert_eq!(last.len(), 500);
    let error = reader
        .finish_expecting_eof()
        .await
        .expect_err("one byte too many");
    assert!(
        matches!(
            error,
            MediaError::LengthMismatch {
                kind: LengthKind::Longer,
                ..
            }
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn extra_bytes_in_a_later_piece_are_found_too() {
    let source = ScriptedSource::new(
        10,
        vec![
            Step::Data(vec![0; 10]),
            Step::Data(Vec::new()),
            Step::Data(vec![1]),
        ],
    );
    let mut reader = ChunkReader::open(&source).await.expect("open");
    reader.read_chunk(10).await.expect("all declared bytes");
    assert!(matches!(
        reader.finish_expecting_eof().await,
        Err(MediaError::LengthMismatch {
            kind: LengthKind::Longer,
            ..
        })
    ));
}

#[tokio::test]
async fn empty_pieces_are_skipped() {
    let source = ScriptedSource::new(
        4,
        vec![
            Step::Data(Vec::new()),
            Step::Data(vec![1, 2]),
            Step::Data(Vec::new()),
            Step::Data(vec![3, 4]),
        ],
    );
    let mut reader = ChunkReader::open(&source).await.expect("open");
    assert_eq!(
        &reader.read_chunk(4).await.expect("chunk")[..],
        &[1, 2, 3, 4]
    );
    reader.finish_expecting_eof().await.expect("end");
}

#[tokio::test]
async fn a_stream_that_errors_midway_surfaces_the_error() {
    let source = ScriptedSource::new(
        1000,
        vec![Step::Data(vec![0; 500]), Step::Fail("disk gone")],
    );
    let mut reader = ChunkReader::open(&source).await.expect("open");
    reader.read_chunk(400).await.expect("first");
    let error = reader.read_chunk(400).await.expect_err("the stream fails");
    assert!(matches!(error, MediaError::Io(_)), "{error:?}");
}

#[tokio::test]
async fn asking_for_more_than_is_declared_is_an_overrun() {
    let source = ScriptedSource::exact(&[0u8; 100], 100);
    let mut reader = ChunkReader::open(&source).await.expect("open");
    let error = reader.read_chunk(101).await.expect_err("overrun");
    assert!(
        matches!(
            error,
            MediaError::LengthMismatch {
                kind: LengthKind::Overrun {
                    requested: 101,
                    remaining: 100
                },
                ..
            }
        ),
        "{error:?}"
    );
    assert!(reader.read_chunk(0).await.expect("empty").is_empty());
}

#[tokio::test]
async fn finishing_early_is_a_mismatch() {
    let source = ScriptedSource::exact(&[0u8; 100], 100);
    let mut reader = ChunkReader::open(&source).await.expect("open");
    reader.read_chunk(60).await.expect("part");
    assert!(matches!(
        reader.finish_expecting_eof().await,
        Err(MediaError::LengthMismatch {
            kind: LengthKind::Shorter { got: 60 },
            ..
        })
    ));
}

#[tokio::test]
async fn opening_twice_gives_two_independent_readers() {
    let source = GeneratedSource::new(300_000, "video/mp4");
    let mut first = ChunkReader::open(&source).await.expect("open one");
    let mut second = ChunkReader::open(&source).await.expect("open two");
    let a = first.read_chunk(100_000).await.expect("a");
    let b = first.read_chunk(100_000).await.expect("b");
    let c = second.read_chunk(100_000).await.expect("c");
    assert_eq!(a, c);
    assert_ne!(a, b);
    assert!(matches_pattern(&b, 100_000));
    assert_eq!(source.size(), 300_000);
    assert_eq!(source.mime(), "video/mp4");
}
