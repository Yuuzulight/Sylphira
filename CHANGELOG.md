# Changelog

## Unreleased

- Avatar states, `{ open, form }` lip-sync and the state arbiter, matching
  Mana's state names and hold-time rules.
- `Arbiter::next_deadline()` gives the time a held state or the Done beat next
  expires, so hosts can schedule one `resolve` call instead of polling.
- `Avatar` trait with capability flags and redraw-on-change setters.
- `StaticAvatar` and `SpriteAvatar` (PNGTuber-style folders), CPU only.
- `sylphira-ffi`: C ABI (`cdylib`) with a generated header for non-Rust hosts.
- Benchmark (`cargo bench`), docs, ADRs 0001–0005, CI config.
- Licensed under MIT OR Apache-2.0.
- CI runs `cargo deny check` (licence allow-list and advisories).
- Research: PNGTuber-Plus `.save` format documented in
  `docs/formats/pngtuber-plus.md`, with an import recommendation (#8).
