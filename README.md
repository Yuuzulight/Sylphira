<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/sylphira-logo-racing-dark.png">
    <img src="docs/brand/sylphira-logo-racing.png" alt="Sylphira" width="520">
  </picture>
</h1>

**Any avatar. Any form. One engine.**

[Download the Windows x64 host](https://github.com/Yuuzulight/Sylphira/releases/download/v1.0.1/sylphira-host-v1.0.1-windows-x64.zip) · [Release notes](https://github.com/Yuuzulight/Sylphira/releases/tag/v1.0.1)

Sylphira is an avatar engine: one small library that can show a character in
whatever form it comes in, from a single PNG through Live2D and VRM 0.x / 1.0,
and react to what the character is doing and saying.

I'm building it for Mana, my desktop companion, but it doesn't depend on her.
Any app that wants an avatar should be able to use it.

> **Status (`v1.0.1` released):** Static PNGs, PNGTuber folders, animated
> sprites (GIF/APNG/WebP), direct Live2D (Cubism 3–5.3+), and pure-Rust VRM
> 0.x / 1.0 playback are production-ready across Windows (DirectX 12 / Vulkan),
> Linux (Vulkan), and macOS / Apple Silicon (Metal), alongside the standalone
> `sylphira-host` presenter and the `sylphira-embed` stdio sidecar. See
> [roadmap](docs/roadmap.md) and [performance](docs/performance.md) for details.

## What works today

- **Picture & sprite avatars (`sylphira`):** Static PNGs, PNGTuber folders
  (`idle.png`, `talking.png`, `sad.png`, `sad-talking.png`, ...), and animated
  GIF / APNG / WebP files. Runs purely on the CPU with the shared state arbiter
  (talking beats working beats thinking, with minimum hold times to avoid
  flicker), `{ open, form }` lip-sync, and event-driven redraws so idle frames
  cost nothing.
- **Live2D (`sylphira-live2d`):** Cubism 3 through 5.3+ with a caller-supplied
  Cubism Core library, all 18 color blend modes, nested offscreen composition,
  backface culling (`csmIsDoubleSided`), optional 4× MSAA (`GpuOptions`),
  configurable `LoadLimits` and `max_texture_dimension` downsampling,
  `.vtube.json` parameter/physics/hotkey mappings, `Model` curves (`Opacity`,
  `EyeBlink`, `LipSync`), `UserData` events, `.cdi3.json` / `.userdata3.json`,
  `HitAreas` triangle hit-testing, repeat parameter wrapping, crossfaded +
  overlay expressions, priority motions, PCM audio lip-sync
  (`AudioLipSyncAnalyzer`), and a matching CPU fallback rasterizer.
- **Pure-Rust VRM 0.x & 1.0 (`sylphira-vrm`):** Zero-dependency GLB parser and
  validator with MToon GPU (`wgpu`) and CPU fallback renderers (green-channel
  `outlineWidthMultiplyTexture` modulation, aspect-corrected screen-space
  outlines, rim lighting, matcap, emissive, 9-mode wrap samplers,
  `KHR_texture_transform`, normalized `u8`/`u16` `TEXCOORD_0` accessors),
  Verlet SpringBone chain/collider physics with descendant propagation, humanoid
  posing, `isBinary` & `overrideBlink` / `overrideMouth` / `overrideLookAt`
  expressions, and viseme lip-sync.
- **Embeddable stdio sidecar (`sylphira-embed`):** Length-prefixed JSON +
  premultiplied BGRA child process for desktop apps (such as Mana) supporting
  **sprite, Live2D, and VRM** avatars with `full` / `waist` / `bust` framing,
  `extremeLimits`, headless GPU rendering + CPU fallback, and viewport-scaled
  GPU texture capping (`max_texture_dimension`). See
  [embed protocol](docs/embed-protocol.md).
- **Standalone desktop / OBS host (`sylphira-host`):** Transparent or
  chroma-keyed native window with live UDP / cursor tracking, headless GPU
  benchmarking, and 7-stage visual pose sequence dumps.
- **C ABI (`sylphira-ffi`):** C-compatible bindings with generated
  [sylphira.h](crates/sylphira-ffi/include/sylphira.h).

## Workspace Crates

| Crate | Purpose |
|---|---|
| `sylphira` | Core `Avatar` trait, `AvatarState` arbiter, `LipSync`, static/PNGTuber/GIF/APNG/WebP avatars |
| `sylphira-live2d` | Live2D Cubism 3–5.3+ loader, animation/physics/tracking player, `wgpu` & CPU renderers |
| `sylphira-vrm` | Pure-Rust VRM 0.x & 1.0 GLB loader, MToon `wgpu` & CPU renderers, SpringBone solver, `VrmPlayer` |
| `sylphira-embed` | Length-prefixed stdio child process serving sprite, Live2D, and VRM frames (`full`/`waist`/`bust`) |
| `sylphira-host` | Standalone native/OBS presenter window, UDP tracking (`VMC`/`iFacialMocap`/JSON), bench & dump CLI |
| `sylphira-ffi` | C ABI wrapper crate (`sylphira.h`) for picture/sprite playback |

## Standalone Live2D & VRM host (`sylphira-host`)

`sylphira-host` presents Live2D and VRM 0.x/1.0 models directly on Sylphira's
`wgpu` GPU renderer with transparent OBS capture, live UDP/cursor tracking,
expressions, priority motions, pose groups, and fixed-step physics. Supply paths
to a trusted local Cubism Core and `.model3.json` (for Live2D) or `--model`
with a `.vrm` file (pure-Rust, no external runtime required):

```sh
# Transparent frameless desktop/OBS window at 1080p (VRM or Live2D)
cargo run --release -p sylphira-host -- --model MODEL.vrm \
  --transparent --borderless --always-on-top --size 1920x1080
cargo run --release -p sylphira-host -- CORE MODEL.model3.json \
  --transparent --borderless --always-on-top --size 1920x1080

# Live tracking via VMC/OSC, iFacialMocap, JSON UDP, or cursor follow
cargo run --release -p sylphira-host -- CORE MODEL.model3.json --vmc-udp 39539
cargo run --release -p sylphira-host -- CORE MODEL.model3.json --ifacialmocap-udp 49983
cargo run --release -p sylphira-host -- CORE MODEL.model3.json --json-udp 49990
cargo run --release -p sylphira-host -- CORE MODEL.model3.json --follow-cursor

# Headless 1080p60 GPU benchmark and 7-stage visual pose sequence dump
cargo run --release -p sylphira-host -- --model MODEL.vrm \
  --headless-benchmark 600 --size 1920x1080 --msaa 4 --out-json bench.json
cargo run --release -p sylphira-host -- CORE MODEL.model3.json \
  --dump-sequence out_dir --size 1280x720 --vtube-config model.vtube.json
```

In windowed mode, `Space` pauses/resumes, `R` resets playback, `Enter` plays
the `--trigger-motion` group, `E` toggles `--expression`, and `Escape` exits.
For chroma-key capture instead of window transparency, pass
`--chroma-key 0,255,0`. Pass `--extreme-limits` (or `--max-textures N` /
`--max-texture-mb N`) for large rigs, `--msaa 4` for 4× GPU antialiasing, and
`--vtube-config FILE` to override auto-discovered `.vtube.json` settings.

The lower-level `sylphira-live2d` examples (`viewer`, `render_gpu`, `render`)
remain available for direct crate testing. See [performance](docs/performance.md)
for 1080p60 GPU measurements.

## Using it

### Sprite / picture avatars (`sylphira`)

```rust
use sylphira::{Avatar, AvatarState, LipSync, SpriteAvatar};

let mut avatar = SpriteAvatar::open("my-avatar/")?;

if !avatar.capabilities().lip_sync {
    // No open-mouth pictures: skip speech analysis entirely.
}
if avatar.set_lip_sync(LipSync::new(0.6, 0.0)) {
    present(avatar.frame()); // premultiplied BGRA, width * 4 bytes per row
}
if avatar.set_state(AvatarState::Thinking) {
    present(avatar.frame());
}
```

### Live2D playback (`sylphira-live2d`)

```rust
use std::path::Path;
use sylphira::LipSync;
use sylphira_live2d::{Live2dModel, Live2dPlayer, MotionPriority};

// SAFETY: caller supplies a trusted local Cubism Core library and model manifest.
let mut model = unsafe {
    Live2dModel::open(Path::new("CubismCore.dll"), Path::new("model.model3.json"))?
};
let mut player = Live2dPlayer::from_model(&model)?;
player.set_expression("Happy");
player.start_motion("Tap", 0, MotionPriority::Normal);
player.set_lip_sync(LipSync::new(0.6, 0.0));
player.set_look_at(0.25, -0.1);

let (changed, events) = player.apply_to_model(&mut model, 1.0 / 60.0)?;
```

### VRM 0.x / 1.0 playback (`sylphira-vrm`)

```rust
use std::path::Path;
use std::time::Duration;
use sylphira::{Avatar, AvatarState, LipSync};
use sylphira_vrm::{VrmAvatar, VrmFraming, VrmModel};

let model = VrmModel::open(Path::new("avatar.vrm"))?;
let mut avatar = VrmAvatar::open(model, 400, 560, VrmFraming::Bust);
avatar.set_state(AvatarState::Talking);
avatar.set_lip_sync(LipSync::new(0.7, 0.2));
if avatar.advance(Duration::from_millis(33)) {
    present(avatar.frame()); // premultiplied BGRA, 400x560
}
```

## Building

```sh
cargo test --locked --workspace --all-features
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo bench          # prints real timings, see docs/performance.md
```

- **MSRV:** Rust 1.88 or newer.
- **GPU Backends:** `wgpu` targeting **Vulkan** (Windows/Linux), **DirectX 12** (Windows), and **Metal** (macOS / Apple Silicon), plus CPU rasterizer fallbacks for both Live2D and VRM.

Desktop applications such as Mana can use [`sylphira-embed`](docs/embed-protocol.md)
to display Live2D, VRM 0.x/1.0, and sprite avatars inline. The renderer runs as
a local child process (and uses a separately installed Cubism Core only for Live2D).

## Docs

- [Architecture](docs/architecture.md)
- [Format compatibility](docs/compatibility.md)
- [Performance](docs/performance.md)
- [Embed stdio protocol](docs/embed-protocol.md)
- [Research notes](docs/research.md): engines, formats, licences, naming
- [Using Sylphira from Mana](docs/integration-mana.md)
- [Decisions (ADRs)](docs/adr/)
- [Roadmap](docs/roadmap.md), [proposed backlog](docs/backlog.md), and [changelog](CHANGELOG.md)

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in Sylphira by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
