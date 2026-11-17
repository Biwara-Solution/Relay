//! Generated media: a source of any size whose bytes are a known pattern, and scripted sources that
//! misbehave on purpose. Nothing here holds the file in memory.

use std::io;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, stream};
use relay::media::{ByteStream, MediaSource};

/// The pattern repeats every `PERIOD` bytes; the byte at position `p` is `p % 251`.
pub const PERIOD: usize = 251 * 261;

/// The byte a generated source has at `position`.
pub fn pattern_byte(position: u64) -> u8 {
    (position % 251) as u8
}

/// True when `data`, which starts at `offset` in a generated source, has the pattern bytes.
pub fn matches_pattern(data: &[u8], offset: u64) -> bool {
    data.iter()
        .enumerate()
        .all(|(i, byte)| *byte == pattern_byte(offset + i as u64))
}

/// A file of `size` bytes made of the pattern, delivered in pieces of `item` bytes.
pub struct GeneratedSource {
    size: u64,
    mime: String,
    item: usize,
    block: Bytes,
}

impl GeneratedSource {
    pub fn new(size: u64, mime: &str) -> GeneratedSource {
        let block: Vec<u8> = (0..PERIOD).map(|i| (i % 251) as u8).collect();
        GeneratedSource {
            size,
            mime: mime.to_string(),
            item: 64 * 1024,
            block: Bytes::from(block),
        }
    }

    /// Delivers pieces of at most `item` bytes.
    pub fn with_item_len(mut self, item: usize) -> GeneratedSource {
        self.item = item.max(1);
        self
    }
}

#[async_trait]
impl MediaSource for GeneratedSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn mime(&self) -> &str {
        &self.mime
    }

    async fn open(&self) -> Result<ByteStream, io::Error> {
        let block = self.block.clone();
        let size = self.size;
        let item = self.item;
        let pieces = stream::unfold(0u64, move |position| {
            let block = block.clone();
            async move {
                if position >= size {
                    return None;
                }
                let offset = (position % PERIOD as u64) as usize;
                let want = item.min(PERIOD - offset).min((size - position) as usize);
                let piece = block.slice(offset..offset + want);
                Some((Ok::<Bytes, io::Error>(piece), position + want as u64))
            }
        });
        Ok(Box::pin(pieces))
    }
}

/// One step of a scripted stream.
#[derive(Clone)]
pub enum Step {
    Data(Vec<u8>),
    Fail(&'static str),
}

/// A source that delivers exactly the scripted steps, whatever size it declares.
pub struct ScriptedSource {
    declared: u64,
    mime: String,
    steps: Vec<Step>,
}

impl ScriptedSource {
    pub fn new(declared: u64, steps: Vec<Step>) -> ScriptedSource {
        ScriptedSource {
            declared,
            mime: "video/mp4".to_string(),
            steps,
        }
    }

    /// `data` split into pieces of `piece` bytes, declared with its true length.
    pub fn exact(data: &[u8], piece: usize) -> ScriptedSource {
        let steps = data
            .chunks(piece.max(1))
            .map(|part| Step::Data(part.to_vec()))
            .collect();
        ScriptedSource::new(data.len() as u64, steps)
    }
}

#[async_trait]
impl MediaSource for ScriptedSource {
    fn size(&self) -> u64 {
        self.declared
    }

    fn mime(&self) -> &str {
        &self.mime
    }

    async fn open(&self) -> Result<ByteStream, io::Error> {
        let steps = self.steps.clone();
        Ok(Box::pin(stream::iter(steps.into_iter().map(
            |step| match step {
                Step::Data(bytes) => Ok(Bytes::from(bytes)),
                Step::Fail(message) => Err(io::Error::other(message)),
            },
        ))))
    }
}

/// Reads a stream to its end.
pub async fn collect(mut stream: ByteStream) -> Vec<u8> {
    let mut all = Vec::new();
    while let Some(piece) = stream.next().await {
        all.extend_from_slice(&piece.expect("the stream delivers"));
    }
    all
}
