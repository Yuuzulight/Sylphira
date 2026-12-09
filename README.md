# Sylphira

**Any avatar. Any form. One engine.**

Sylphira is an avatar engine: one small library that can show a character in
whatever form it comes in, from a single PNG through Live2D and eventually VRM and
friends, and react to what the character is doing and saying.

I'm building it for Mana, my desktop companion, but it doesn't depend on her.
Any app that wants an avatar should be able to use it.

> **Status (1.0.0):** Static, PNGTuber, animated sprite (GIF/APNG/WebP),
> direct Live2D, and pure-Rust VRM 0.x / 1.0 playback work today, including the
> standalone `sylphira-host` desktop/OBS presenter with live tracking and
> 1080p60 GPU rendering. See [roadmap](docs/roadmap.md) and
> [performance](docs/performance.md) for details.

## What works today

- **Static avatars:** one picture, no input, no redraws.
- **PNGTuber-style avatars:** a folder of PNGs that swap with the mouth and the
  avatar's state (`idle.png`, `talking.png`, `sad.png`, `sad-talking.png`, ...).
- **Animated avatars:** one GIF, APNG or animated WebP. The avatar reports when
  its next frame is due, so the host sleeps until then instead of ticking.
- **The state arbiter:** picks one state when several are true at once
  (talking beats working beats thinking, with minimum hold times so it doesn't
  flicker). Same rules as Mana's desktop app.
- **Lip-sync input** as `{ open, form }`, the same pair Mana already sends.

All of it runs on the CPU. No GPU device, no window, no timer: the engine hands
back a finished premultiplied BGRA frame and only says "redraw" when the
picture actually changed. When nothing moves, it costs nothing.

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
cargo run --release -p sylphira-host -- CORE MODEL.model3.json \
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
remain available for direct crate testing. Sylphira supports Cubism 3 through 5
(up to MOC3 v5.3), backface culling (`csmIsDoubleSided`), all 18 Cubism 5
color blend modes, nested offscreen composition, optional 4× MSAA (`GpuOptions`),
configurable `LoadLimits`, `.vtube.json` parameter/physics/hotkey compatibility,
`Model` curves (`Opacity`, `EyeBlink`, `LipSync`), `UserData` events, `.cdi3.json`
/ `.userdata3.json`, `HitAreas` triangle hit-testing, repeat parameter wrapping,
crossfaded + overlay expressions, priority motion playback, and PCM audio
lip-sync (`AudioLipSyncAnalyzer`).
See [performance](docs/performance.md) for 1080p60 GPU measurements.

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

## Building

```
cargo test
cargo clippy --all-targets -- -D warnings
cargo bench          # prints real timings, see docs/performance.md
```

Rust 1.88 or newer.

Desktop applications such as Mana can use [`sylphira-embed`](docs/embed-protocol.md)
to display Live2D and sprite avatars inline. The renderer runs as a local
child process and uses a separately installed Cubism Core for Live2D.

## Docs

- [Architecture](docs/architecture.md)
- [Format compatibility](docs/compatibility.md)
- [Performance](docs/performance.md)
- [Research notes](docs/research.md): engines, formats, licences, naming
- [Using Sylphira from Mana](docs/integration-mana.md)
- [Decisions (ADRs)](docs/adr/)
- [Roadmap](docs/roadmap.md) and [proposed backlog](docs/backlog.md)

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in Sylphira by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
