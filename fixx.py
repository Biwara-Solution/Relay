def sub(path, old, new, count=1):
    s = open(path).read()
    assert old in s, (path, old[:70])
    s = s.replace(old, new, count)
    open(path, "w").write(s)

# ---- read.rs
p = "src/x/read.rs"
sub(p, '''        let Some(data) = value.get("data") else {
            return Err(answer.malformed("post_malformed", "the answer has no data"));
        };''', '''        let Some(data) = value.get("data") else {
            // A post that is gone is a 200 with an `errors` list (`resource-not-found`,
            // `resource-unavailable`), not a 404: say so, as a refusal that names the problem.
            if let Some(problem) = value
                .get("errors")
                .and_then(Value::as_array)
                .and_then(|list| list.first())
            {
                let kind = problem
                    .get("type")
                    .and_then(Value::as_str)
                    .and_then(|t| t.rsplit('/').next())
                    .filter(|k| !k.is_empty())
                    .unwrap_or("post_error");
                let detail = problem
                    .get("detail")
                    .and_then(Value::as_str)
                    .unwrap_or("the post could not be read");
                return Err(SdkError::new(
                    PLATFORM,
                    Phase::Read,
                    ErrorClass::RuleRefused,
                    kind,
                    detail,
                    &[],
                ));
            }
            return Err(answer.malformed("post_malformed", "the answer has no data"));
        };''')
sub(p, '''            Err(error)
                if error.class == ErrorClass::RuleRefused
                    && matches!(error.status, Some(403 | 404)) =>
            {
                Ok(MetricsReading::Unavailable("post_unavailable".to_string()))
            }''', '''            // Gone (a 404, or a 200 with `resource-not-found` / `resource-unavailable`) or not visible
            // to this member. Any other refusal (a missing scope, an app that is not enrolled, an
            // IP block) is an error, so its real cause is not hidden.
            Err(error)
                if error.class == ErrorClass::RuleRefused
                    && (error.status == Some(404)
                        || matches!(
                            error.code.as_str(),
                            "resource_not_found"
                                | "resource_unavailable"
                                | "not_authorized_for_resource"
                        )) =>
            {
                Ok(MetricsReading::Unavailable("post_unavailable".to_string()))
            }''')
sub(p, "///   - a post that is gone or private (`404`, `403`): `Unavailable(\"post_unavailable\")`;" if False else "/// - a post that is gone or private (`404`, `403`): `Unavailable(\"post_unavailable\")`;",
    "/// - a post that is gone or not visible (`404`, `resource-not-found`, `resource-unavailable`,\n    ///   `not-authorized-for-resource`): `Unavailable(\"post_unavailable\")`;")

# ---- errors: a 402 is the plan or the credit balance
sub("src/x/errors.rs", "        _ if legacy_code.as_deref() == Some(\"88\") => Hint::RateLimited,",
    "        _ if legacy_code.as_deref() == Some(\"88\") => Hint::RateLimited,\n        // Payment required: the credit balance or the plan's quota is used up (retry after a top-up).\n        _ if status == 402 => Hint::RateLimited,")

# ---- oauth: a dead refresh token is a reconnect
p = "src/x/oauth.rs"
sub(p, '''        self.token_call(app, form, &[refresh_token.expose().as_str()])
            .await
    }''', '''        self.token_call(app, form, &[refresh_token.expose().as_str()])
            .await
            .map_err(|mut error| {
                // A used, rotated or revoked refresh token may be answered `invalid_request`: the
                // member's grant is gone and they must connect again.
                if error.status == Some(400) && error.code == "invalid_request" {
                    error.class = crate::ErrorClass::AuthExpired;
                }
                error
            })
    }''')
sub(p, '''            .secret_header("authorization", &basic(app))''', '''            .header("accept", "application/json")
            .secret_header("authorization", &basic(app))''')

# ---- media: a chunk may be slow, and the server says when to look again
p = "src/x/media.rs"
sub(p, '''                .bearer(access)
                .bytes(body.into(), &format!("multipart/form-data; boundary={boundary}"))''',
    '''                .bearer(access)
                // A chunk of 4 MiB on a slow uplink takes longer than the default timeout.
                .timeout(Duration::from_secs(180))
                .bytes(body.into(), &format!("multipart/form-data; boundary={boundary}"))''')
sub(p, '''            tokio::time::sleep(wait.interval.max(Duration::from_millis(1))).await;''',
    '''            // The server says when to look again; never wait longer than the caller's interval.
            let asked = current
                .get("check_after_secs")
                .and_then(Value::as_u64)
                .map(Duration::from_secs)
                .unwrap_or(wait.interval);
            tokio::time::sleep(asked.min(wait.interval).max(Duration::from_millis(1))).await;''')

# ---- post.rs
p = "src/x/post.rs"
s = open(p).read()
i = s.index("/// The length X is likely to count")
j = s.index("/// Checks a post before any request")
s = s[:i] + '''/// The weight of one character as X has long counted it (twitter-text): Latin and the common
/// punctuation ranges weigh 1, every other character (CJK, Hangul, kana, emoji) weighs 2.
fn char_weight(c: char) -> usize {
    match c as u32 {
        0x0000..=0x10FF | 0x2000..=0x200D | 0x2010..=0x201F | 0x2032..=0x2037 => 1,
        _ => 2,
    }
}

fn weight_of(text: &str) -> usize {
    text.chars().map(char_weight).sum()
}

/// The length X is likely to count, as weighted characters. A link counts as 23 wherever it sits in
/// a word (`(https://x.com/a)`, `see:https://x.com`, `HTTPS://X.COM`), with the punctuation that
/// closes it counted on its own. The pages read do not state the counting rules, so this is an
/// estimate of the twitter-text rules: it is used to refuse only what is surely too long.
pub fn estimated_length(text: &str) -> usize {
    let mut total = 0;
    let mut word = String::new();
    let mut flush = |word: &mut String, total: &mut usize| {
        let lower = word.to_ascii_lowercase();
        let start = lower.find("https://").or_else(|| lower.find("http://"));
        match start {
            Some(start) => {
                let (before, rest) = word.split_at(start);
                let link = rest.trim_end_matches(|c: char| ".,;:!?)]}'\\"".contains(c));
                *total += weight_of(before) + LINK_ESTIMATED_CHARS + weight_of(&rest[link.len()..]);
            }
            None => *total += weight_of(word),
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_whitespace() {
            flush(&mut word, &mut total);
            total += 1;
        } else {
            word.push(c);
        }
    }
    flush(&mut word, &mut total);
    total
}

''' + s[j:]
s = s.replace('''        Err(answer.malformed("delete_not_confirmed", "the answer does not say deleted"))''',
 '''        Err(SdkError::new(
                PLATFORM,
                Phase::Commit,
                ErrorClass::RuleRefused,
                "post_not_deleted",
                "X answered that the post was not deleted",
                &[],
            ))''') if False else s
open(p, "w").write(s)
sub(p, 'use crate::error::{Phase, SdkError};', 'use crate::error::{ErrorClass, Phase, SdkError};')
sub(p, '''            Err(answer.malformed("delete_not_confirmed", "the answer does not say deleted"))''',
    '''            // A definite "not deleted" is a refusal, not an unknown outcome.
            let said_false = value
                .get("data")
                .and_then(|d| d.get("deleted"))
                .and_then(Value::as_bool)
                == Some(false);
            if said_false {
                Err(SdkError::new(
                    PLATFORM,
                    Phase::Commit,
                    ErrorClass::RuleRefused,
                    "post_not_deleted",
                    "X answered that the post was not deleted",
                    &[],
                ))
            } else {
                Err(answer.malformed("delete_not_confirmed", "the answer does not say deleted"))
            }''')
sub(p, '''        for (index, post) in posts.iter().enumerate() {
            check_post(post).map_err(|error| {''', '''        if posts.is_empty() {
            return Err(Box::new(ThreadFailure {
                posted: Vec::new(),
                failed_index: 0,
                error: refuse("thread_empty", "a thread needs at least one post"),
            }));
        }
        for (index, post) in posts.iter().enumerate() {
            check_post(post).map_err(|error| {''')
