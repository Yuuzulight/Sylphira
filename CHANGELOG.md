# Changelog

## Unreleased

- Avatar states, `{ open, form }` lip-sync and the state arbiter, matching
  Mana's state names and hold-time rules.
- `Avatar` trait with capability flags and redraw-on-change setters.
- `StaticAvatar` and `SpriteAvatar` (PNGTuber-style folders), CPU only.
- Benchmark (`cargo bench`), docs, ADRs 0001–0005, CI config.
- Fuzz target for the PNG decoder (`cargo +nightly fuzz run png_decode`), run in CI.
- Licensed under MIT OR Apache-2.0.
