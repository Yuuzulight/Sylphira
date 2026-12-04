# Architecture

## The shape of it

```
 host app (Mana, a stream overlay, a game...)
   │  states, lip-sync           ▲ "redraw?" + &Frame
   ▼                             │
 ┌──────────────── sylphira ─────────────────┐
 │ Arbiter: many true states → one shown     │
 │ Avatar trait: capabilities / set_* / frame│
 │   ├─ StaticAvatar   (one PNG)             │
 │   ├─ SpriteAvatar   (PNG folder)          │
 │   └─ later: Live2D, Inochi2D, VRM, ...    │
 └───────────────────────────────────────────┘
```

Three rules hold everything up:

1. **The host owns the screen.** Sylphira never opens a window, a swapchain or
   a GPU device for a 2D picture avatar. It returns a [`Frame`]: premultiplied
   BGRA, 8 bits per channel, tightly packed. That's what Windows layered
   windows (`UpdateLayeredWindow`) and most compositors take as-is, so the host
   blits it without converting. ([ADR 0002](adr/0002-host-owns-presentation.md))
2. **Nothing moves, nothing runs.** There's no engine timer. `set_state` and
   `set_lip_sync` return `true` only when the visible picture changed; a host
   that redraws on `true` does zero work while the avatar is still.
   ([ADR 0004](adr/0004-event-driven-redraw.md))
3. **Formats are adapters behind one trait.** Each format implements
   [`Avatar`]. A host asks `capabilities()` and skips work the avatar can't use,
   such as analysing speech audio for an avatar with no moving mouth.

## Pieces

| Piece | File | Notes |
|---|---|---|
| `AvatarState`, `LipSync` | `src/state.rs` | 12 state names and the `{open, form}` pair, exactly as Mana sends them |
| `Arbiter` | `src/state.rs` | Port of Mana's native arbiter: priorities + minimum hold times; speech always wins |
| `Frame`, `Capabilities`, `Avatar` | `src/lib.rs` | The whole public contract |
| `StaticAvatar`, `SpriteAvatar` | `src/sprite.rs` | CPU only; pictures decoded once, then every change is an index swap |

## What's deliberately not here yet

- **An animation clock.** Sprites only change on input. When an animated
  format arrives (blinking, idle motion, Live2D), the trait gains one method,
  something like `next_frame_due() -> Option<Duration>`, so the host can sleep
  until the avatar actually needs a frame. Not before.
- **A GPU path.** Added with the first format that needs one (VRM, maybe
  Inochi2D), behind its own crate so picture-only hosts never link wgpu.
- **More crates.** One crate until a format brings heavy dependencies or
  foreign code. ([ADR 0001](adr/0001-rust-single-crate-first.md))
- **Windowing, audio analysis, tracking.** Hosts already have these. Mana does
  her own lip-sync analysis and sends the result.

[`Frame`]: ../crates/sylphira/src/lib.rs
[`Avatar`]: ../crates/sylphira/src/lib.rs
