# Contributing to Relay

Thank you for helping. Relay is maintained by [Biwara Solution](https://biwarasolution.com); issues
and pull requests from anyone are welcome.

## Reporting a problem

Platforms change their APIs without notice, so reports from real use are the most useful thing you
can send. Open an [issue](https://github.com/Biwara-Solution/Relay/issues) with:

- the platform, the call, and the Relay commit you use;
- the `SdkError` you got (`platform`, `phase`, `class`, `status`, `code`, `message`); its message is
  already redacted, but check it before you paste it;
- what the platform's documentation says should happen, with a link.

Never paste an access token, an app password, a bot token, a webhook secret or an upload URL.
Security problems go to [SECURITY.md](SECURITY.md), not to an issue.

## Making a change

1. Fork the repository and branch from `main`.
2. Keep the change focused: one platform or one shared module per pull request where you can.
3. Add or update tests. Every test talks to a **local fake** of the platform (see `tests/`); a test
   must never reach a real service. Record answers as fixtures under `tests/fixtures/<platform>/`
   with every secret removed.
4. Run these checks (CI runs the first three on every pull request):

   ```bash
   cargo fmt --all --check
   cargo clippy --all-targets --locked -- -D warnings
   cargo test --locked
   RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
   ```

5. Add a line to [CHANGELOG.md](CHANGELOG.md). A breaking change goes under **Breaking changes**.
6. Open a pull request that says what changed and why, and which platform pages you read.

## House rules

These keep Relay safe to put in front of real accounts:

- **Never repeat a `Commit`.** A request that creates a post or sends a message is sent once. If its
  outcome cannot be known, return `OutcomeUnknown` with whatever id lets the caller find the post.
- **Cite the platform.** A new call names the documentation page it follows, and the date it was
  read, in its module docs. Where the documentation is silent, say so instead of guessing.
- **Check locally first.** A limit the platform documents belongs in the platform's `rules`, checked
  before any request.
- **No secrets in errors or logs.** Wrap tokens in `Secret`, register them on the `Call`, and let
  `redact` do its work.
- **Stay a leaf.** No database, queue, web-framework or cloud crate as a normal dependency
  (`tests/boundary.rs` enforces it). New dependencies are pinned to an exact version and must pass
  `cargo deny`.
- **No `unsafe`.** It is forbidden crate-wide.
- **The image converter id stays `social-img/1`.** It is stamped into converted output and pinned
  by a test, so changing it is a deliberate, versioned decision.

## License

By contributing you agree that your contribution is licensed under the [MIT License](LICENSE), the
license of the project.
