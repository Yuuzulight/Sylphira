# Changelog

## Unreleased

- Avatar states, `{ open, form }` lip-sync and the state arbiter, matching
  Mana's state names and hold-time rules.
- `Arbiter::next_deadline()` gives the time a held state or the Done beat next
  expires, so hosts can schedule one `resolve` call instead of polling.
- `Avatar` trait with capability flags and redraw-on-change setters.
- `AnimatedAvatar` (GIF, APNG, animated WebP) and the `Avatar` animation clock,
  `next_frame_due` and `advance`.
- `StaticAvatar` and `SpriteAvatar` (PNGTuber-style folders), CPU only.
- `SpriteAvatar` keeps only the visible box of each picture: 60.0 to 34.8 MiB
  of pixels for ten pictures that are 48% visible, at about 0.18 ms per
  picture change (was an index swap).
- `sylphira-ffi`: C ABI (`cdylib`) with a generated header for non-Rust hosts.
- Benchmark (`cargo bench`), docs, ADRs 0001–0005, CI config.
- Fuzz target for the PNG decoder (`cargo +nightly fuzz run png_decode`), run in CI.
- Licensed under MIT OR Apache-2.0.
- CI runs `cargo deny check` (licence allow-list and advisories).
- Research: PNGTuber-Plus `.save` format documented in
  `docs/formats/pngtuber-plus.md`, with an import recommendation (#8).
- Live2D design doc (bring-your-own Cubism Core, CPU first, port list, draft
  Expandable Application request).
- `sylphira-live2d`: direct Cubism Core preview crate with CPU reference
  rasterizer, `wgpu` transparent GPU renderer (`gpu` feature), `winit` desktop
  viewer (`viewer` feature), Cubism 5.3+ extended color blending (all 18
  `csmColorBlendType_*` modes) and nested offscreen composition, pose groups,
  authored motions/expressions, and fixed-step physics.
