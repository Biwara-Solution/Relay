def sub(path, old, new, count=1):
    s = open(path).read()
    assert old in s, (path, old[:70])
    s = s.replace(old, new, count)
    open(path, "w").write(s)

p = "src/facebook/publish.rs"
s = open(p).read()
i = s.index("    /// Publishes a **Reel** from a public video URL and waits until it is published.")
j = s.index("    /// True for an https URL on a Meta upload host")
k = s.index("    async fn wait_reel_published")
new_reel = '''    /// Publishes a **Reel** from a public video URL and waits until it is published.
    ///
    /// The three steps (start, hand Meta the URL, finish) are made once each. **Once the finish call
    /// has succeeded the Reel exists**: any later failure (a poll that fails, a Reel still processing
    /// when `wait` ends) is an unknown outcome, never a retryable error, and the
    /// [`ReelFailure`] carries the `video_id`: read it with [`Facebook::get_video`] instead of
    /// publishing again.
    pub async fn publish_reel(
        &self,
        access: &Secret<String>,
        page_id: &str,
        video_url: &str,
        description: &str,
        wait: &PublishWait,
    ) -> Result<PublishedReel, ReelFailure> {
        let fail = |error: SdkError, video_id: Option<&str>| ReelFailure {
            error,
            video_id: video_id.map(str::to_string),
        };
        https(video_url, "video_not_https").map_err(|e| fail(e, None))?;
        let reels = self
            .checked_path(page_id, "/video_reels")
            .map_err(|e| fail(e, None))?;
        let answer = self
            .post_form(
                access,
                Phase::Upload,
                &reels,
                vec![("upload_phase".to_string(), "start".to_string())],
            )
            .await
            .map_err(|e| fail(e, None))?;
        let value: Value = answer.json().map_err(|e| fail(e, None))?;
        let (Some(video_id), Some(upload_url)) = (
            id_of(&value, "video_id"),
            value.get("upload_url").and_then(Value::as_str),
        ) else {
            return Err(fail(
                answer.malformed(
                    "reel_start_malformed",
                    "the start answer has no video id or upload URL",
                ),
                None,
            ));
        };
        crate::meta::check_graph_id(PLATFORM, &video_id).map_err(|e| fail(e, None))?;
        if !self.upload_url_ok(upload_url) {
            return Err(fail(
                crate::http::untrusted_upload_url(PLATFORM, Phase::Upload),
                Some(&video_id),
            ));
        }
        // Meta pulls the file itself: the URL travels in a header, the body is empty.
        let oauth = Secret::new(format!("OAuth {}", access.expose()));
        let uploaded = self
            .http
            .request(PLATFORM, Phase::Upload, Method::POST, upload_url)
            .secret_header("authorization", &oauth)
            .secret(access.expose())
            .header("file_url", video_url)
            .send(errors::read_error)
            .await
            .map_err(|e| fail(e, Some(&video_id)))?;
        // Redirects are never followed, so a 3xx is not an upload; the answer says `success`.
        let value: Value = uploaded.json().unwrap_or(Value::Null);
        if !(200..300).contains(&uploaded.status)
            || value.get("success").and_then(Value::as_bool) == Some(false)
        {
            return Err(fail(
                refuse(
                    "reel_upload_not_confirmed",
                    "Facebook did not accept the video URL",
                ),
                Some(&video_id),
            ));
        }
        let mut pairs = vec![
            ("upload_phase".to_string(), "finish".to_string()),
            ("video_id".to_string(), video_id.clone()),
            ("video_state".to_string(), "PUBLISHED".to_string()),
        ];
        if !description.is_empty() {
            pairs.push(("description".to_string(), description.to_string()));
        }
        let answer = self
            .post_form(access, Phase::Commit, &reels, pairs)
            .await
            .map_err(|e| fail(e, Some(&video_id)))?;
        let value: Value = answer.json().map_err(|e| fail(e, Some(&video_id)))?;
        if value.get("success").and_then(Value::as_bool) != Some(true) {
            return Err(fail(
                answer.malformed(
                    "reel_finish_not_confirmed",
                    "the finish answer does not say success",
                ),
                Some(&video_id),
            ));
        }
        // From here the Reel exists.
        match self.wait_reel_published(access, &video_id, wait).await {
            Ok(()) => Ok(PublishedReel { video_id }),
            Err(mut error) => {
                if error.code != "reel_failed" {
                    error.class = ErrorClass::OutcomeUnknown;
                }
                Err(fail(error, Some(&video_id)))
            }
        }
    }

'''
s = s[:i] + new_reel + s[j:]
# the wait: phase errors and an unknown outcome at the end
s = s.replace('''            match (video_status, publish_status) {
                (_, "published") => return Ok(()),
                ("error" | "upload_failed" | "expired", _) | (_, "error") => {''', '''            let phase_failed = ["uploading_phase", "processing_phase", "publishing_phase"]
                .iter()
                .any(|phase| {
                    status
                        .and_then(|s| s.get(*phase))
                        .and_then(|p| p.get("status"))
                        .and_then(Value::as_str)
                        == Some("error")
                });
            match (video_status, publish_status) {
                (_, "published") => return Ok(()),
                _ if phase_failed => {
                    return Err(refuse(
                        "reel_failed",
                        "Facebook could not process or publish the Reel",
                    ));
                }
                ("error" | "upload_failed" | "expired", _) | (_, "error") => {''', 1)
s = s.replace('''            ErrorClass::Retryable,
            "reel_not_ready",
            "the Reel was still being processed when the wait ended",''', '''            ErrorClass::OutcomeUnknown,
            "reel_not_ready",
            "the Reel was still being processed when the wait ended: it exists, read it by its video id",''', 1)
# the result type
s = s.replace('''/// What a Reel publish made. The post id of a Reel is not in the answer: read the video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedReel {
    pub video_id: String,
}''', '''/// What a Reel publish made. The post id of a Reel is not in the answer: read the video with
/// [`Facebook::get_video`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedReel {
    pub video_id: String,
}

/// A Reel publish that did not finish. `video_id` is the Reel's id once the start call answered: from
/// the finish call on the Reel exists, and `error.class` is `OutcomeUnknown` for anything that
/// happens after it, so read the Reel by this id before publishing again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReelFailure {
    pub error: SdkError,
    pub video_id: Option<String>,
}

impl std::fmt::Display for ReelFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for ReelFailure {}''', 1)
open(p, "w").write(s)

sub("src/facebook/mod.rs", "PublishedPost, PublishedReel, REEL_MAX_PER_DAY, check_post,", "PublishedPost, PublishedReel, REEL_MAX_PER_DAY, ReelFailure, check_post,")

# errors: the permission test of this platform
sub("src/facebook/errors.rs", "/// The subcode of an error code", '''/// True when the error says a permission or a Page task is missing: code 3, 10, 200..299, or the
/// Page-task subcode `2853006`.
pub fn is_permission_error(code: &str) -> bool {
    let (code, sub) = numbers_of(code);
    code.is_some_and(|c| matches!(c, 3 | 10) || (200..=299).contains(&c)) || sub == Some(2_853_006)
}

/// The subcode of an error code''')

p = "src/facebook/read.rs"
sub(p, 'const POST_METRICS: &str =\n    "post_media_view,post_total_media_view_unique,post_reactions_by_type_total,post_clicks";',
    'const POST_METRICS: &str = "post_media_view,post_total_media_view_unique,post_reactions_by_type_total";\n/// A list of posts does not ask for the comment summary: a hundred of them make Graph answer "reduce the amount of data".\nconst LIST_FIELDS: &str =\n    "id,message,created_time,permalink_url,status_type,is_published,full_picture,shares";')
s = open(p).read()
s = s.replace('("fields", POST_FIELDS),\n            ("limit", limit.as_str()),\n            ("access_token", access.expose().as_str()),\n        ];\n        if let Some(after) = after {\n            pairs.push(("after", after));\n        }\n        let answer = self\n            .http\n            .request(\n                PLATFORM,\n                Phase::Read,\n                Method::GET,\n                &self.checked_path(page_id,',
              '("fields", LIST_FIELDS),\n            ("limit", limit.as_str()),\n            ("access_token", access.expose().as_str()),\n        ];\n        if let Some(after) = after {\n            pairs.push(("after", after));\n        }\n        let answer = self\n            .http\n            .request(\n                PLATFORM,\n                Phase::Read,\n                Method::GET,\n                &self.checked_path(page_id,', 1)
assert 'LIST_FIELDS),' in s
s = s.replace('            ("order", "chronological"),\n', '', 1)
s = s.replace("reactions.map(|map| map.values().filter_map(|v| number(Some(v))).sum())",
              "reactions.map(|map| {\n            map.values()\n                .filter_map(|v| number(Some(v)))\n                .fold(0i64, i64::saturating_add)\n        })")
s = s.replace("crate::threads::metrics::is_permission_code(&error.code)", "errors::is_permission_error(&error.code)")
s = s.replace('''        let mut metrics = parse_insights(data);''', '''        let mut metrics = parse_insights(data);
        if metrics == PostMetrics::default() {
            // Metrics with no value (an empty `values` list) are not numbers yet.
            return Ok(MetricsReading::Pending);
        }''', 1)
open(p, "w").write(s)

# a video can be read
s = open(p).read()
marker = "    /// The newest published posts of a Page"
add = '''    /// A video or a Reel by its video id: `GET /{video}?fields=id,title,description,created_time,
    /// permalink_url,status`. A video node has none of the fields of a post (`message`,
    /// `status_type`, `shares`), so [`Facebook::get_post`] does not answer for one. `status` is the
    /// `video_status` (`ready`, `processing`, `error`, ...).
    pub async fn get_video(
        &self,
        access: &Secret<String>,
        video_id: &str,
    ) -> Result<FacebookVideoInfo, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(video_id, "")?,
            )
            .secret(access.expose())
            .query(&[
                (
                    "fields",
                    "id,title,description,created_time,permalink_url,status",
                ),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let id = match value.get("id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => return Err(answer.malformed("video_malformed", "the video has no id")),
        };
        Ok(FacebookVideoInfo {
            id,
            title: text(&value, "title"),
            description: text(&value, "description"),
            created_time: text(&value, "created_time"),
            permalink_url: text(&value, "permalink_url"),
            status: value
                .get("status")
                .and_then(|s| s.get("video_status"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

'''
assert marker in s
s = s.replace(marker, add + marker, 1)
s = s.replace("/// One page of the newest posts.", '''/// A video or a Reel read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacebookVideoInfo {
    pub id: String,
    pub title: String,
    pub description: String,
    pub created_time: String,
    pub permalink_url: String,
    /// The `video_status`: `ready`, `processing`, `uploading`, `error`, `expired`, ...
    pub status: String,
}

/// One page of the newest posts.''', 1)
open(p, "w").write(s)
sub("src/facebook/mod.rs", "CommentsPage, FacebookComment, FacebookPostInfo,", "CommentsPage, FacebookComment, FacebookPostInfo, FacebookVideoInfo,")
