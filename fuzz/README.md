# Fuzz targets

Fuzzing runs on a developer PC only. It is bounded in time and is not part of `cargo test` or CI.

| Target | What it feeds | What must hold |
|---|---|---|
| `facets` | arbitrary UTF-8 to the Bluesky facet scanners and `PostRecord` | ranges on character boundaries, ordered, no overlap, link URIs ASCII, tags 1 to 64 characters |
| `image_decode` | arbitrary bytes to `convert`, `convert_clean` and `decode_rgb` | no panic, the decoder stays under its limits |
| `image_icc` | arbitrary bytes as the ICC profile of a small valid JPEG | no panic on a malformed profile |
| `error_json` | arbitrary status and body to every platform's error reader | no panic, a code is never empty, the message is bounded and holds no secret |
| `redaction` | arbitrary text and secrets to `redact` | no panic, at most 300 characters, a long secret never survives |

## Run

Needs a nightly toolchain and `cargo-fuzz`:

```bash
rustup toolchain install nightly --profile minimal
cargo install --locked cargo-fuzz
cd fuzz
cargo +nightly fuzz run facets -- -max_total_time=180
```

Every run is bounded by `-max_total_time` (3 to 5 minutes each is enough to be useful). A crash
is saved under `fuzz/artifacts/<target>/`; keep the file, add a regression test with its bytes in
`tests/`, and fix the code. `fuzz/corpus` and `fuzz/artifacts` are not committed.
