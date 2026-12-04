# Sylphira

**Any avatar. Any form. One engine.**

Sylphira is an avatar engine: one small library that can show a character in
whatever form it comes in, from a single PNG up to (eventually) Live2D, VRM and
friends, and react to what the character is doing and saying.

I'm building it for Mana, my desktop companion, but it doesn't depend on her.
Any app that wants an avatar should be able to use it.

> **Status: Phase 0.** Local only, not published yet.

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
