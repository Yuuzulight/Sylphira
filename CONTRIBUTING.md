# Contributing

Sylphira isn't public yet, so it isn't taking contributions. This file is
here so the rules are ready when it opens.

Sylphira is licensed under MIT OR Apache-2.0. Unless you explicitly say
otherwise, anything you send for inclusion is dual licensed the same way, with
no extra terms.

## Before sending a change

```
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
cargo deny check
```

If you change `crates/sylphira-ffi`, regenerate its C header and commit it
(CI fails if it's stale):

```
cargo install cbindgen --locked --version 0.29.4
cbindgen --config crates/sylphira-ffi/cbindgen.toml --crate sylphira-ffi --output crates/sylphira-ffi/include/sylphira.h
```

If it touches anything in the hot path (setters, `frame()`, loading), run
`cargo bench` before and after and put both numbers in the PR.

## Fuzzing

The PNG decoder has a [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html)
target. It needs nightly:

```
cargo install cargo-fuzz
cargo +nightly fuzz run png_decode -- -max_total_time=60
```

Every new importer (animated sprites, Live2D zips, VRM) gets its own target
in `fuzz/fuzz_targets/`, with a seed or two you generated yourself in
`fuzz/corpus/<target>/seed-*`. A crash file goes in as a unit test next to
the fix.

On Windows, put the folder holding `clang_rt.asan_dynamic-x86_64.dll` (under
the Visual Studio MSVC `bin\Hostx64\x64`) on `PATH` first, or the target
won't start.

## Rules

- **No proprietary binaries.** Never commit Cubism Core, Spine runtimes or
  other SDK binaries. See [ADR 0005](docs/adr/0005-proprietary-runtimes-stay-out.md).
- **No avatar art without a licence.** Tests generate their own pictures.
- **No new dependency for a few lines of code.** Each one needs a reason.
- **Real numbers only.** Performance claims come from a run you can repeat.
- **Treat every avatar file as hostile.** Size limits, no paths taken from
  inside files, no panics on bad input.
