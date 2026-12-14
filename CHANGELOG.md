# Changelog

## [Unreleased]

### VRM 0.x & 1.0 Support (`sylphira-vrm`, `sylphira-embed`, `sylphira-host`)

- **New pure-Rust `sylphira-vrm` crate**: Clean-room GLB / glTF 2.0 / VRM 0.x &
  VRM 1.0 parser (`VrmModel`, `VrmLoadLimits::default` / `extreme`), embedded
  PNG / WebP / JPEG (`zune-jpeg`) texture decoding, sparse & dense morph
  targets, linear blend skinning, humanoid relaxed standing pose, Verlet
  SpringBone physics with sphere/capsule colliders, smooth expression
  crossfades + viseme `{ open, form }` lip-sync + natural blink/breath/gaze
  (`VrmPlayer`, `VrmAvatar`), CPU software fallback rasterizer (`raster`), and
  transparent `wgpu` MToon GPU renderer (`GpuVrmAvatar`, `vrm_mtoon.wgsl`)
  with cel shading, rim lighting, matcap, emission, alpha modes, culling,
  outlines, and 1×/4× MSAA.
- **`sylphira-embed` integration**: Added `format: "vrm"` (`hello` reports
  `["sprite", "live2d", "vrm"]`), framing (`full`/`waist`/`bust`), `extremeLimits`,
  headless `wgpu` rendering with automatic CPU fallback, and protocol tests.
- **`sylphira-host` integration**: Added `--model <PATH>` (and single-arg
  `.vrm`) support without requiring Cubism Core, plus windowed transparent OBS
  presentation, `--msaa <1|4>`, `--headless-benchmark`, and `--dump-sequence`.

### Compatibility Polish (`sylphira-live2d`, `sylphira-host`)

- **Backface culling (`csmIsDoubleSided`)**: Added `DOUBLE_SIDED_FLAG` /
  `Mesh::is_double_sided()` and matching CPU rasterizer + GPU (`FrontFace::Ccw`
  + `Face::Back`) culling for single-sided meshes across color and mask passes.
- **VTube Studio `.vtube.json` compatibility**: Added `vtube` module
  (`VtubeConfig`, `VtubeHotkey`, `VtubeHotkeyAction`, `VtubeParameterMapping`,
  `VtubePhysicsSettings`, safe bounded `resolve_vtube_asset`), auto-discovery on
  `Live2dModel`, physics strength & deterministic wind modulation (`Physics`),
  remapped inputs in `TrackingController`, hotkey/idle playback in
  `Live2dPlayer`, and `--vtube-config` in `sylphira-host`.
- **Configurable `LoadLimits`**: Added `LoadLimits::default()` (4 MiB manifest,
  128 MiB MOC3, 32 textures, 1024 MiB decoded atlases, 16 MiB animations),
  `LoadLimits::extreme()` (8 MiB / 256 MiB / 64 / 2048 MiB / 32 MiB),
  `Live2dModel::open_with_limits`, and `--extreme-limits`, `--max-textures`,
  `--max-texture-mb` in `sylphira-host`.
- **Optional 4× MSAA & blend audit**: Added `GpuOptions { msaa_samples }`
  (`1` or `4`), `GpuAvatar::new_with_options`, `Renderer::new_with_options`,
  `--msaa <1|4>` in `sylphira-host`, and edge-case clamping/divide-by-zero
  hardening across all 18 blend modes in `raster.rs` and `live2d.wgsl`.

## [1.0.1] - 2026-12-14

- Use the Sylphira mascot for the desktop host icon on Windows, Linux X11, and
  the macOS Dock. The Windows executable also embeds a multi-size icon for Explorer.
- Publish a Windows x64 ZIP of the standalone host on GitHub Releases.

## [1.0.0] - 2026-12-08

### Core Engine (`sylphira`, `sylphira-ffi`)

- Avatar states, `{ open, form }` lip-sync, and `Arbiter` state resolution with
  `Arbiter::next_deadline()` for event-driven scheduling without polling.
- `Avatar` trait with capability flags and redraw-on-change setters.
- `StaticAvatar`, cropped `SpriteAvatar` (PNGTuber folders), and
  `AnimatedAvatar` (GIF, APNG, animated WebP) on the CPU.
- `sylphira-ffi`: C ABI (`cdylib`) with generated `sylphira.h` header.
- Fuzz target (`png_decode`), `cargo deny` advisory/licence checks, and
  `cargo bench` suite.

### Live2D Renderer & Playback (`sylphira-live2d`)

- Bring-your-own Cubism Core loader supporting Cubism 3 through 5 (up to MOC3
  v5.3) with CPU reference rasterizer and `wgpu` mipmapped transparent GPU
  renderer (`gpu` feature).
- Classic and extended Cubism 5 color blend modes (all 18 `csmColorBlendType_*`
  modes) and nested offscreen composition with clipping/inverted masks.
- `Live2dPlayer` and `Live2dAvatar` (`Avatar` trait integration) implementing the
  10-step Cubism evaluation pipeline: priority motion playback (`Idle`,
  `Normal`, `Force`) with idle shuffling/sequencing, motion `Model` curves
  (`Opacity`, `EyeBlink`, `LipSync`), `UserData` timeline events, crossfaded +
  overlay expressions, procedural blinking/breathing/look-at, pose groups,
  repeat parameter wrapping, and fixed-step physics.
- Model metadata & interaction: `.cdi3.json` (`DisplayInfo`), `.userdata3.json`
  (`ModelUserData`), and `HitAreas` triangle hit-testing (`hit_test`,
  `hit_test_frame`, `hit_test_drawable`).

### Live Tracking & Audio Lip-Sync (`sylphira-live2d`)

- `TrackingController` with per-channel configuration, exponential smoothing,
  neutral-pose calibration, and graceful tracking loss recovery.
- Pure-Rust UDP packet decoders for OSC/VMC (`parse_vmc_packet`),
  iFacialMocap (`parse_ifacialmocap_packet`), and JSON (`parse_json_packet`).
- Pure-Rust PCM `f32`/`i16` audio lip-sync analyzer (`AudioLipSyncAnalyzer`)
  producing smoothed `{ open, form }` `LipSync` frames.

### Standalone Host (`sylphira-host`)

- Windows/desktop GPU presenter with transparent borderless always-on-top OBS
  capture mode (`--transparent`, `--borderless`, `--always-on-top`),
  `--chroma-key`, hit-tested click/drag interactions, and hotkeys.
- Live tracking integration via `--vmc-udp`, `--ifacialmocap-udp`,
  `--json-udp`, and `--follow-cursor`.
- Qualification tooling: `--headless-benchmark` (verified 1080p60 GPU with
  `0 / 600` frames over `16.7 ms` across 5 reference rigs) and
  `--dump-sequence` (7-stage pose PNG export).
