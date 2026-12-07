# Sylphira

**Any avatar. Any form. One engine.**

Sylphira is an avatar engine: one small library that can show a character in
whatever form it comes in, from a single PNG through Live2D and eventually VRM and
friends, and react to what the character is doing and saying.

I'm building it for Mana, my desktop companion, but it doesn't depend on her.
Any app that wants an avatar should be able to use it.

> **Status:** Static and PNGTuber avatars work today. Direct Live2D is a local preview.
> The [first-release target](docs/roadmap.md#m1-first-release-with-vtube-studiolevel-live2d-playback)
> is VTube Studio–level Live2D playback.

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

## Direct Live2D preview

The viewer runs Live2D models directly with Sylphira's GPU renderer. Supply
paths to a trusted local Cubism Core and a trusted model:

```sh
cargo run --release -p sylphira-live2d --features viewer --example viewer -- CORE MODEL.model3.json
```

The viewer uses the model's first Idle motion and any declared pose and
physics files. Pass `--motion FILE` for another idle clip, `--trigger-motion
GROUP` to bind a model motion group, or `--model-expression NAME` to select an
expression. Space pauses or resumes, R restarts, Enter plays the bound
motion, E toggles the expression, and Escape exits. Use `--no-physics` for
a side-by-side check with physics disabled.

To render a transparent PNG and measure the GPU submission through completion:

```sh
cargo run --release -p sylphira-live2d --features gpu --example render_gpu -- CORE MODEL.model3.json OUTPUT.png 1920 1080 300
```

Add `--motion FILE --physics` after the sample count to time playback with
the model's physics. The CPU reference is available through the `render`
example. The preview supports Cubism 3 through 5.3+ models, classic and
extended Cubism 5 color blend modes, nested offscreen composition (with opacity,
multiply/screen tint, and clipping masks), parameter and part-opacity motions,
expressions, pose groups, and fixed-step physics. Model-level motion effects,
live tracking and OBS capture remain open.
See [performance](docs/performance.md) for measurements.

## Using it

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

## Building

```
cargo test
cargo clippy --all-targets -- -D warnings
cargo bench          # prints real timings, see docs/performance.md
```

Rust 1.88 or newer.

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
