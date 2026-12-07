# Contributing

## Setup

Clone the repository and run Cargo commands from the workspace root. Use
current stable Rust for development, with the `rustfmt` and `clippy`
components. On Windows, use the MSVC toolchain and C++ build tools. The
minimum supported compiler for the library and CLI is Rust 1.85. CI checks
that toolchain separately because some test dependencies require newer Rust.

Install FFmpeg and ffprobe as described in the [README](README.md#ffmpeg--ffprobe).
Use a build with `libx264`, `libvpx-vp9`, `libopus` and AAC support for the
media tests. On Linux, the terminal progress test also uses `script` from
util-linux.

## Project layout

| Path | Contents |
| --- | --- |
| `crates/jumpcut/src` | CLI arguments, dispatch and terminal output |
| `crates/jumpcut/tests` | CLI behaviour and executable README examples |
| `crates/jumpcut-core/src` | Media probing and decode, analysis, render and export |
| `crates/jumpcut-core/tests` | Synthetic media, timeline schema and repository checks |
| `crates/jumpcut-core/benches` | Criterion benchmarks |
| `ci/` and `.github/workflows/ci.yml` | Independent export checks and the CI matrix |

## Ground rules

- No stubs, `todo!()`, `unimplemented!()`, placeholder or ignored tests.
- Tests must assert real behaviour with known-valid and known-invalid vectors.
- Never weaken or delete a failing test to make a build pass: fix the root
  cause.
- Keep fixtures synthetic and use installed, local tools. Run tests without
  opening a GUI or making network requests.

## Development loop

```sh
cargo build --workspace --locked
cargo check --workspace --all-targets --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --release --locked
```

The CI matrix runs these on Ubuntu, Windows and macOS with FFmpeg installed.
`clippy::pedantic` is enabled for all workspace targets. Use `cargo test
--workspace --locked` to run the same tests in the debug profile.

Criterion covers short and two-hour frame measurement, the analysis pipeline,
NTSC frame snapping and drop-frame timecode. Run the benchmarks locally with
`cargo bench --locked -p jumpcut-core --bench analysis`. The Ubuntu CI smoke
test runs each case once:

```sh
cargo bench --locked -p jumpcut-core --bench analysis -- --test
```

The two-hour PCM test always checks correctness. Set
`JUMPCUT_CHECK_PERFORMANCE=1` in your shell before the release test run to also
check its wall-clock bound.

### Render performance

Concat renders encode each kept span with an input-side seek
(`-ss START -i INPUT -t DURATION`), up to four spans at a time. The cost
grows with the output length. `crates/jumpcut-core/tests/render_accuracy.rs`
checks that a 60 s 29.97 fps clip with B-frames and 30 spans keeps the
planned frame count and uniform timestamps.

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

The `nle-oracle` job generates 29.97 drop-frame and 25 fps fixtures with source
timecodes. The OpenTimelineIO adapters read OTIO, xmeml and FCPXML, and the
oracle compares these exports and JSON, EDL and FFconcat with independently
calculated frame ranges. The DTD check verifies the vendored FCPXML 1.10
fixture against a pinned SHA-256 offline.

To repeat the job on Linux, use Bash, GNU `timeout` and `sha256sum`, and
Python 3.12. Install `opentimelineio==0.18.1`, `otio-fcp-adapter==1.0.0` and
`otio-fcpx-xml-adapter==1.0.0` into a Python virtual environment first. Once
the tools and adapters are installed, both checks run offline.

```sh
bash ci/check_dtd.sh
cargo build --release --locked -p jumpcut
bash ci/nle_oracle.sh target/release/jumpcut
```

## Tests that need ffmpeg

The README tests run both languages' commands against generated media. Have
both tools on `PATH` before running the full suite. Some standalone media
tests report unavailable tools and return early. Core timing, planning and
schema tests run without FFmpeg.

## Commits

Use Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`, `test:`, `refactor:`).
