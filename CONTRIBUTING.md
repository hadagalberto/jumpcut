# Contributing

## Ground rules

- No stubs, `todo!()`, `unimplemented!()`, placeholder or ignored tests.
- Tests must assert real behaviour with known-valid and known-invalid vectors.
- Never weaken or delete a failing test to make a build pass: fix the root
  cause.
- Never push, publish, run `cargo publish`, `gh` or create releases from local
  work. Commit locally only.

## Development loop

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
RUSTFLAGS=-Dwarnings cargo build --workspace --all-targets
cargo test --workspace --release
```

All four must pass before committing. The CI matrix repeats them on Ubuntu,
Windows and macOS with ffmpeg installed.

Benchmarks live in `crates/jumpcut-core/benches/analysis.rs` and use criterion.
Run them locally to check performance-sensitive changes:

```sh
cargo bench -p jumpcut-core --bench analysis
```

New analysis logic should keep the two-hour streaming benchmark and the
release-mode performance bound test representative; do not delete or weaken
either to make a build pass.

The minimum supported Rust is 1.85 (`rust-version` in `Cargo.toml`). CI
checks the library and binary with `cargo +1.85 check --workspace`; the test
dependencies need a newer toolchain. `clippy::pedantic` is enabled for every
target through `[workspace.lints]`.

### Render performance

Concat renders encode each kept span with an input-side seek
(`-ss START -i INPUT -t DURATION`), up to four spans at a time, so the cost
grows with the output length, not with the square of the span count.
`tests/render_accuracy.rs` checks that a 60 s 29.97 fps clip with B-frames
and 30 spans keeps exactly the planned frame count and uniform timestamps.

Measured on the maintainer's Windows machine (ffmpeg 9.0.2), with a 10-minute
1280x720 30 fps clip that yields 300 kept spans (generated as in the review:
`testsrc2` video plus a tone that is on for 1.3 s of every 2 s):

| Command | Wall time |
| --- | --- |
| `jumpcut long.mp4 -o long-cut.mp4` | 35.6 s |
| `ffmpeg -i long.mp4 -c:v libx264 -crf 18 -c:a aac -b:a 192k base.mp4` (no cuts) | 39.6 s |

The output held 13497 frames, the sum of the planned spans. Before the
change, the review measured 16 min 38 s for the same kind of clip (against
1 min 9 s for a plain re-encode on that machine).

## Releases

Nothing is published from local work or automatically. `release.yml` builds
the four archives and `SHA256SUMS` on every run; the publish job runs only
for a manual `workflow_dispatch` from a `v*` tag with `publish` checked. A
run from a branch is a dry run that uploads workflow artifacts only.

## NLE oracle

The `nle-oracle` CI job (`ci/nle_oracle.sh`) exports a 29.97 drop-frame clip
and a 25 fps clip with start timecodes, then `ci/oracle_nle.py` reads the
OTIO, xmeml and FCPXML files with the OpenTimelineIO adapters and compares
every clip with the JSON export. `ci/check_dtd.sh` compares the vendored
FCPXML 1.10 DTD with upstream. To run it locally (Python 3.12):

```sh
python -m pip install opentimelineio==0.18.1 otio-fcp-adapter==1.0.0 otio-fcpx-xml-adapter==1.0.0
cargo build --release -p jumpcut
bash ci/nle_oracle.sh target/release/jumpcut
```

## Tests that need ffmpeg

Tests which generate audio with ffmpeg skip themselves with a printed reason
when ffmpeg/ffprobe are unavailable. CI always has them, so regressions cannot
hide behind a skip there. Core timing tests are pure Rust and always run.

## Commits

Use Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`, `test:`, `refactor:`).
