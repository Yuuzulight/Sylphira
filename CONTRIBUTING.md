# Contributing

Sylphira isn't open for contributions yet: the licence isn't chosen, and
until it is, I can't accept code under clear terms. This file is here so the
rules are ready when it opens.

## Before sending a change

```
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
```

If it touches anything in the hot path (setters, `frame()`, loading), run
`cargo bench` before and after and put both numbers in the PR.

## Rules

- **No proprietary binaries.** Never commit Cubism Core, Spine runtimes or
  other SDK binaries. See [ADR 0005](docs/adr/0005-proprietary-runtimes-stay-out.md).
- **No avatar art without a licence.** Tests generate their own pictures.
- **No new dependency for a few lines of code.** Each one needs a reason.
- **Real numbers only.** Performance claims come from a run you can repeat.
- **Treat every avatar file as hostile.** Size limits, no paths taken from
  inside files, no panics on bad input.
