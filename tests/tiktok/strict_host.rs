//! A strict fake of TikTok's upload host. The looser fake of `chunk_upload.rs` answers whatever it
//! is sent; this one enforces the rules the documentation states, so a client that sends chunks in
//! the wrong order, too small, or twice gets the refusal the real host gives:
//!
//! - the chunks arrive in order, each starting where the stored bytes end (`416` otherwise: a
//!   replay of a stored chunk and a gap are both out of range);
//! - every chunk is at least 5 MiB, a chunk that is not the last is at most 64 MB, the last at most
//!   128 MB, and a file under 5 MiB goes in a single chunk (`400` otherwise);
//! - `Content-Range` is present and agrees with the body and with the total of the first request;
//! - `206` for a chunk, `201` for the last one.
//!
//! The rules are those of the TikTok pages the crate was written from; they are UNCONFIRMED against
//! the live host until Tier 5.

use std::sync::Mutex;

use relay::error::{ErrorClass, Phase};
use relay::secret::Secret;
use relay::tiktok::upload::{
    ChunkPlan, DEFAULT_CHUNK, MAX_CHUNK, MAX_FINAL, MIN_CHUNK, upload_chunks,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::support::fast_http;
use crate::support::source::GeneratedSource;

const MIB: u64 = 1024 * 1024;

/// One request the host answered: where it started, how long it was, what the host said.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    first: u64,
    len: u64,
    status: u16,
}

#[derive(Default)]
struct State {
    stored: u64,
    total: Option<u64>,
    requests: usize,
    entries: Vec<Entry>,
}

struct StrictHost {
    state: Mutex<State>,
    /// The request with this number (1-based) is stored, but its answer is a `500`: the host did
    /// the work and the answer did not make it back.
    lose_answer_of: Option<usize>,
}

/// `bytes first-last/total`, or `None` when it is not that.
fn parse(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    Some((first.parse().ok()?, last.parse().ok()?, total.parse().ok()?))
}

impl Respond for StrictHost {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let mut state = self.state.lock().expect("state lock");
        state.requests += 1;
        let nth = state.requests;
        let range = request
            .headers
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .and_then(parse);
        let Some((first, last, total)) =
            range.filter(|(first, last, total)| first <= last && last < total)
        else {
            return ResponseTemplate::new(400);
        };
        let len = last - first + 1;
        let entry = |status: u16| Entry { first, len, status };
        let refuse = |state: &mut State, status: u16| {
            state.entries.push(entry(status));
            ResponseTemplate::new(status)
        };
        if request.headers.get("content-type").is_none() || request.body.len() as u64 != len {
            return refuse(&mut state, 400);
        }
        if state.total.is_some_and(|known| known != total) {
            return refuse(&mut state, 400);
        }
        state.total = Some(total);
        // order: a replay of a stored chunk and a gap are both out of range
        if first != state.stored {
            return refuse(&mut state, 416);
        }
        // size
        let is_last = last + 1 == total;
        let size_ok = if total < MIN_CHUNK {
            first == 0 && is_last
        } else {
            len >= MIN_CHUNK
                && if is_last {
                    len <= MAX_FINAL
                } else {
                    len <= MAX_CHUNK
                }
        };
        if !size_ok {
            return refuse(&mut state, 400);
        }
        state.stored = last + 1;
        let status = if is_last { 201 } else { 206 };
        if self.lose_answer_of == Some(nth) {
            state.entries.push(entry(500));
            return ResponseTemplate::new(500);
        }
        state.entries.push(entry(status));
        ResponseTemplate::new(status)
            .insert_header("content-range", format!("bytes {first}-{last}/{total}"))
    }
}

struct Host {
    server: MockServer,
}

impl Host {
    async fn start(lose_answer_of: Option<usize>) -> (Host, std::sync::Arc<StrictHost>) {
        let server = MockServer::start().await;
        let strict = std::sync::Arc::new(StrictHost {
            state: Mutex::new(State::default()),
            lose_answer_of,
        });
        struct Shared(std::sync::Arc<StrictHost>);
        impl Respond for Shared {
            fn respond(&self, request: &Request) -> ResponseTemplate {
                self.0.respond(request)
            }
        }
        Mock::given(method("PUT"))
            .and(path("/upload/strict"))
            .respond_with(Shared(strict.clone()))
            .mount(&server)
            .await;
        (Host { server }, strict)
    }

    fn url(&self) -> String {
        format!(
            "{}/upload/strict?upload_id=STRICT-SECRET",
            self.server.uri()
        )
    }
}

fn entries(strict: &StrictHost) -> Vec<Entry> {
    strict.state.lock().expect("state lock").entries.clone()
}

async fn put(url: &str, content_range: &str, body: Vec<u8>) -> u16 {
    reqwest::Client::new()
        .put(url)
        .header("content-type", "video/mp4")
        .header("content-range", content_range)
        .body(body)
        .send()
        .await
        .expect("the strict host answers")
        .status()
        .as_u16()
}

#[tokio::test]
async fn the_strict_host_enforces_order_size_and_replay() {
    let (host, strict) = Host::start(None).await;
    let url = host.url();
    let total = 3 * 6 * MIB;
    let chunk = (6 * MIB) as usize;
    // a gap: the second chunk first
    assert_eq!(
        put(
            &url,
            &format!("bytes {}-{}/{total}", 6 * MIB, 12 * MIB - 1),
            vec![0; chunk]
        )
        .await,
        416
    );
    // a chunk under the minimum that is not the whole file
    assert_eq!(
        put(
            &url,
            &format!("bytes 0-{}/{total}", MIB - 1),
            vec![0; MIB as usize]
        )
        .await,
        400
    );
    // a Content-Range that does not match the body
    assert_eq!(
        put(
            &url,
            &format!("bytes 0-{}/{total}", 6 * MIB - 1),
            vec![0; 10]
        )
        .await,
        400
    );
    // the right first chunk, then the same one again
    assert_eq!(
        put(
            &url,
            &format!("bytes 0-{}/{total}", 6 * MIB - 1),
            vec![0; chunk]
        )
        .await,
        206
    );
    assert_eq!(
        put(
            &url,
            &format!("bytes 0-{}/{total}", 6 * MIB - 1),
            vec![0; chunk]
        )
        .await,
        416
    );
    // a total that changes
    assert_eq!(
        put(
            &url,
            &format!("bytes {}-{}/{}", 6 * MIB, 12 * MIB - 1, total + 1),
            vec![0; chunk]
        )
        .await,
        400
    );
    // the rest in order: 206, then 201 for the last
    assert_eq!(
        put(
            &url,
            &format!("bytes {}-{}/{total}", 6 * MIB, 12 * MIB - 1),
            vec![0; chunk]
        )
        .await,
        206
    );
    assert_eq!(
        put(
            &url,
            &format!("bytes {}-{}/{total}", 12 * MIB, 18 * MIB - 1),
            vec![0; chunk]
        )
        .await,
        201
    );
    assert_eq!(strict.state.lock().expect("state lock").stored, total);
}

#[tokio::test]
async fn every_size_the_plan_accepts_is_uploaded_in_order_and_in_full() {
    let sizes = [
        MIB,
        MIN_CHUNK - 1,
        MIN_CHUNK,
        MIN_CHUNK + 1,
        12 * MIB,
        2 * DEFAULT_CHUNK + 3,
        25 * MIB,
    ];
    for size in sizes {
        let (host, strict) = Host::start(None).await;
        let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("the plan");
        let source = GeneratedSource::new(size, "video/mp4");
        upload_chunks(
            &fast_http(),
            &Secret::new(host.url()),
            &source,
            &plan,
            "video/mp4",
        )
        .await
        .unwrap_or_else(|error| panic!("{size} bytes: {error}"));
        let seen = entries(&strict);
        assert!(
            seen.iter()
                .all(|entry| entry.status == 206 || entry.status == 201),
            "{size}: {seen:?}"
        );
        assert_eq!(seen.last().map(|entry| entry.status), Some(201), "{size}");
        assert_eq!(
            seen.iter().map(|entry| entry.len).sum::<u64>(),
            size,
            "{size}: {seen:?}"
        );
        assert_eq!(
            strict.state.lock().expect("state lock").stored,
            size,
            "{size}"
        );
    }
}

#[tokio::test]
async fn a_chunk_stored_whose_answer_was_lost_ends_unknown_and_nothing_more_is_sent() {
    // The host stores the first chunk and answers 500. The client repeats the same chunk, which is
    // now a replay: the host says 416. The upload must end as unknown (the bytes are stored, the
    // video may or may not be posted) and must not push the remaining chunks.
    let size = 3 * 6 * MIB;
    let (host, strict) = Host::start(Some(1)).await;
    let plan = ChunkPlan::new(size, 6 * MIB).expect("the plan");
    let source = GeneratedSource::new(size, "video/mp4");
    let error = upload_chunks(
        &fast_http(),
        &Secret::new(host.url()),
        &source,
        &plan,
        "video/mp4",
    )
    .await
    .expect_err("the replay is refused");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{error}");
    assert_eq!(error.phase, Phase::Commit, "{error}");
    assert_eq!(error.status, Some(416), "{error}");
    assert!(!error.nothing_created(), "{error}");
    let seen = entries(&strict);
    assert_eq!(
        seen.iter()
            .map(|entry| (entry.first, entry.status))
            .collect::<Vec<_>>(),
        vec![(0, 500), (0, 416)],
        "the stored chunk, then its replay, then nothing"
    );
    assert!(
        !error.to_string().contains("STRICT-SECRET"),
        "the upload URL is in no error"
    );
}
