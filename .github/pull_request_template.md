## What changes and why

<!-- One platform or one shared module per pull request where you can. -->

## Platform pages read

<!-- Links to the documentation this change follows, and the date you read them. -->

## Checklist

- [ ] Tests talk to a local fake only; fixtures hold no secrets
- [ ] No `Commit` request is ever repeated; an unknown outcome returns `OutcomeUnknown`
- [ ] `cargo fmt`, `cargo clippy -- -D warnings` and `cargo test` pass
- [ ] `CHANGELOG.md` updated (breaking changes under **Breaking changes**)
