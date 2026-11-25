//! Media as a sequential byte stream with a known size, and a reader that cuts it into chunks
//! without ever holding more than one chunk.

use std::fmt;
use std::io;
use std::pin::Pin;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures::{Stream, StreamExt};

/// A sequence of byte pieces, read once from the start.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send>>;

/// A file the SDK uploads. It is never read whole: [`MediaSource::open`] gives a stream that can
/// be opened again, and every open starts at the first byte.
#[async_trait]
pub trait MediaSource: Send + Sync {
    /// The exact number of bytes the stream will deliver.
    fn size(&self) -> u64;
    /// The MIME type of the file.
    fn mime(&self) -> &str;
    /// A new, independent stream from the first byte.
    async fn open(&self) -> Result<ByteStream, io::Error>;
}

/// How a stream disagreed with its declared size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LengthKind {
    /// The stream ended after `got` bytes.
    Shorter { got: u64 },
    /// The stream still had bytes after the declared size.
    Longer,
    /// More bytes were asked for than the declared size leaves.
    Overrun { requested: u64, remaining: u64 },
}

impl fmt::Display for LengthKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LengthKind::Shorter { got } => write!(f, "it ended after {got} bytes"),
            LengthKind::Longer => f.write_str("it has more bytes"),
            LengthKind::Overrun {
                requested,
                remaining,
            } => write!(f, "{requested} bytes were asked for, {remaining} remain"),
        }
    }
}

/// A media stream that failed or did not match its size.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MediaError {
    #[error("the media stream does not match its declared size of {declared} bytes: {kind}")]
    LengthMismatch { declared: u64, kind: LengthKind },
    #[error("the media stream failed: {0}")]
    Io(#[from] io::Error),
}

/// Reads a stream in chunks of the sizes the caller plans.
///
/// There is one buffer, and it holds one chunk at a time: [`ChunkReader::read_chunk`] fills it and
/// hands it out as `Bytes`; the allocation is taken back once that `Bytes` is dropped. Bytes of a
/// stream item that belong to the next chunk are kept as a view of that item, not copied.
pub struct ChunkReader {
    stream: ByteStream,
    declared: u64,
    consumed: u64,
    pending: Bytes,
    buffer: BytesMut,
    peak: usize,
}

impl ChunkReader {
    /// Reads `stream`, which must deliver exactly `declared` bytes.
    pub fn new(stream: ByteStream, declared: u64) -> ChunkReader {
        ChunkReader {
            stream,
            declared,
            consumed: 0,
            pending: Bytes::new(),
            buffer: BytesMut::new(),
            peak: 0,
        }
    }

    /// Opens `source` and reads it with its own declared size.
    pub async fn open(source: &dyn MediaSource) -> Result<ChunkReader, MediaError> {
        let stream = source.open().await?;
        Ok(ChunkReader::new(stream, source.size()))
    }

    /// The next `len` bytes. A stream that ends first fails with `LengthMismatch`, as does asking
    /// for more than the declared size leaves.
    pub async fn read_chunk(&mut self, len: usize) -> Result<Bytes, MediaError> {
        let remaining = self.declared - self.consumed;
        if len as u64 > remaining {
            return Err(MediaError::LengthMismatch {
                declared: self.declared,
                kind: LengthKind::Overrun {
                    requested: len as u64,
                    remaining,
                },
            });
        }
        if len == 0 {
            return Ok(Bytes::new());
        }
        self.buffer.reserve(len);
        while self.buffer.len() < len {
            if self.pending.is_empty() {
                match self.stream.next().await {
                    Some(Ok(piece)) => self.pending = piece,
                    Some(Err(error)) => return Err(MediaError::Io(error)),
                    None => {
                        return Err(MediaError::LengthMismatch {
                            declared: self.declared,
                            kind: LengthKind::Shorter {
                                got: self.consumed + self.buffer.len() as u64,
                            },
                        });
                    }
                }
                continue;
            }
            let take = (len - self.buffer.len()).min(self.pending.len());
            let part = self.pending.split_to(take);
            self.buffer.extend_from_slice(&part);
        }
        self.consumed += len as u64;
        self.peak = self.peak.max(self.buffer.len());
        Ok(self.buffer.split().freeze())
    }

    /// The final check before the last chunk is sent: everything declared has been read and the
    /// stream has nothing more. A longer stream fails here, so the caller never sends a final
    /// chunk that cannot be the end of the file.
    pub async fn finish_expecting_eof(&mut self) -> Result<(), MediaError> {
        if self.consumed != self.declared {
            return Err(MediaError::LengthMismatch {
                declared: self.declared,
                kind: LengthKind::Shorter { got: self.consumed },
            });
        }
        if !self.pending.is_empty() {
            return Err(MediaError::LengthMismatch {
                declared: self.declared,
                kind: LengthKind::Longer,
            });
        }
        loop {
            match self.stream.next().await {
                None => return Ok(()),
                Some(Err(error)) => return Err(MediaError::Io(error)),
                Some(Ok(piece)) if piece.is_empty() => {}
                Some(Ok(_)) => {
                    return Err(MediaError::LengthMismatch {
                        declared: self.declared,
                        kind: LengthKind::Longer,
                    });
                }
            }
        }
    }

    /// The most bytes the chunk buffer ever held at once.
    pub fn peak_buffer_bytes(&self) -> usize {
        self.peak
    }

    /// Bytes handed out so far.
    pub fn consumed(&self) -> u64 {
        self.consumed
    }
}
