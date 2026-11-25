//! Threads: keeping the container before the publish, and a chain of posts.
//!
//! **The save hook.** A post is a container and a publish ([`publish`](super::publish)). If the
//! process dies between the two, the container id is gone, and with it the means to ask what became
//! of the post (live, publishing the same container again answers the same post id, so an id that
//! was kept is enough to finish the job safely). [`ContainerSink::container_made`] is awaited after
//! the container exists and before the wait and the publish; an error from it ends the publish with
//! nothing posted. It mirrors TikTok's `UploadTaskSink` and YouTube's `UploadSessionSink`.
//!
//! **A thread** (a chain of posts, each a reply to the one before) is made by [`Threads::publish_chain`]:
//! the first post is published, and each later one is published as a reply to the post just made. A
//! failure part-way returns the posts that were made ([`ChainFailure::published`]) and the item that
//! failed, so the caller can carry on from there instead of starting again.

use async_trait::async_trait;

use super::publish::{ContainerId, PublishFailure, PublishWait, PublishedPost, ThreadsPost};
use super::{PLATFORM, Threads};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::secret::Secret;

/// A container that was made and has not been published yet.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContainerRecord {
    /// The Threads user the container belongs to.
    pub user_id: String,
    pub container_id: ContainerId,
    /// The place of the post in a chain (0 for a single post and for the first of a chain).
    pub chain_index: usize,
}

/// The sink could not keep the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkError {
    /// A short fixed code; never text from a person or a platform.
    pub code: String,
}

impl SinkError {
    pub fn new(code: &str) -> SinkError {
        SinkError {
            code: code.to_string(),
        }
    }
}

/// Where the caller keeps the container before it is published. See the module text.
#[async_trait]
pub trait ContainerSink: Send + Sync {
    async fn container_made(&self, record: &ContainerRecord) -> Result<(), SinkError>;
}

/// A sink that keeps nothing (what [`Threads::publish`] uses).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSink;

#[async_trait]
impl ContainerSink for NoSink {
    async fn container_made(&self, _record: &ContainerRecord) -> Result<(), SinkError> {
        Ok(())
    }
}

/// A chain that did not finish: the posts that were made, the place of the one that failed and why.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChainFailure {
    /// The posts made before the failure, in order.
    pub published: Vec<PublishedPost>,
    /// The index in the list of the item that failed.
    pub failed_index: usize,
    pub failure: PublishFailure,
}

impl std::fmt::Display for ChainFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "item {} of the chain failed after {} posts: {}",
            self.failed_index,
            self.published.len(),
            self.failure
        )
    }
}

impl ChainFailure {
    /// True when the failed item may nevertheless exist (the publish call ended with an unknown
    /// outcome): `published` then does not list it. Republish `failure.container_id` first (Meta
    /// answered the same post id for a container published twice) and read the account's newest
    /// posts before making a new container, or the post is made twice.
    pub fn outcome_unknown(&self) -> bool {
        self.failure.error.class == crate::ErrorClass::OutcomeUnknown
    }
}

impl std::error::Error for ChainFailure {}

impl Threads {
    /// Makes a post like [`Threads::publish`], and awaits `sink` after the container exists and
    /// before the wait and the publish. A sink that fails ends the publish with nothing posted:
    /// the error is `container_not_saved` (retryable) and carries the container.
    pub async fn publish_saved(
        &self,
        access: &Secret<String>,
        user_id: &str,
        post: &ThreadsPost,
        wait: &PublishWait,
        sink: &dyn ContainerSink,
    ) -> Result<PublishedPost, PublishFailure> {
        self.publish_step(access, user_id, post, wait, sink, 0)
            .await
    }

    async fn publish_step(
        &self,
        access: &Secret<String>,
        user_id: &str,
        post: &ThreadsPost,
        wait: &PublishWait,
        sink: &dyn ContainerSink,
        chain_index: usize,
    ) -> Result<PublishedPost, PublishFailure> {
        let container = self
            .create_container(access, user_id, post)
            .await
            .map_err(|error| PublishFailure {
                error,
                container_id: None,
            })?;
        let failure = |error: SdkError| PublishFailure {
            error,
            container_id: Some(container.0.clone()),
        };
        let record = ContainerRecord {
            user_id: user_id.to_string(),
            container_id: container.clone(),
            chain_index,
        };
        if sink.container_made(&record).await.is_err() {
            return Err(failure(SdkError::new(
                PLATFORM,
                Phase::Upload,
                ErrorClass::Retryable,
                "container_not_saved",
                "the container could not be kept, so nothing was published",
                &[],
            )));
        }
        self.wait_until_ready(access, &container, wait)
            .await
            .map_err(failure)?;
        let post_id = self
            .publish_container(access, user_id, &container)
            .await
            .map_err(failure)?;
        Ok(PublishedPost {
            post_id,
            container_id: container,
        })
    }

    /// Makes a thread: the first post, then each of the others as a reply to the one before. The
    /// `reply_to_id` of the first item is kept (a thread can itself be a reply); the `reply_to_id` of
    /// every other item is replaced by the post just made. Replying needs `threads_manage_replies`.
    ///
    /// A failure returns the posts made so far and the index that failed ([`ChainFailure`]). The
    /// sink sees every container with its place in the chain.
    pub async fn publish_chain(
        &self,
        access: &Secret<String>,
        user_id: &str,
        posts: &[ThreadsPost],
        wait: &PublishWait,
        sink: &dyn ContainerSink,
    ) -> Result<Vec<PublishedPost>, Box<ChainFailure>> {
        if posts.is_empty() {
            return Err(Box::new(ChainFailure {
                published: Vec::new(),
                failed_index: 0,
                failure: PublishFailure {
                    error: SdkError::refused(
                        PLATFORM,
                        Phase::Upload,
                        "empty_chain",
                        "a thread needs at least one post",
                    ),
                    container_id: None,
                },
            }));
        }
        let mut made: Vec<PublishedPost> = Vec::with_capacity(posts.len());
        for (index, item) in posts.iter().enumerate() {
            let mut item = item.clone();
            if let Some(previous) = made.last() {
                item.reply_to_id = Some(previous.post_id.0.clone());
            }
            match self
                .publish_step(access, user_id, &item, wait, sink, index)
                .await
            {
                Ok(post) => made.push(post),
                Err(failure) => {
                    return Err(Box::new(ChainFailure {
                        published: made,
                        failed_index: index,
                        failure,
                    }));
                }
            }
        }
        Ok(made)
    }
}
