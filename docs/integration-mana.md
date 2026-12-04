# Using Sylphira from Mana

Nothing in Mana has changed yet. This is the plan.

## Pinning

The same way Mana pins Folio and Arcana: by commit, never by branch.

- **Desktop app (Tauri, Rust):** a git dependency with a `rev`:
  `sylphira = { git = "https://github.com/Yuuzulight/Sylphira", rev = "<sha>" }`.
  Needs the repo to exist on GitHub first, or a path dependency for local work.
- **Native launcher (C#):** uses the `sylphira-ffi` crate (`cdylib`, header in
  `crates/sylphira-ffi/include/sylphira.h`). Only worth it if the native
  launcher stays the main avatar host.

## Signals

| Mana today | Sylphira |
|---|---|
| `companion-state` payload (12 state names) | `AvatarState::from_name`, then `Arbiter::set` / `set_speech` |
| `lip-sync { open, form }` | `LipSync::new(open, form)` → `Avatar::set_lip_sync` |
| Done pulse at end of turn | `Arbiter::pulse_done(now)` |
| Polling `Resolve` every 100 ms | Still needed for hold expiry: call `resolve(now)` on a slow timer, or schedule one call at the next hold deadline |

## Frames

`Frame` is premultiplied BGRA with `stride = width * 4`, which is what
`UpdateLayeredWindow` takes. The launcher can hand `frame().pixels` straight to
its existing layered-window path, and only when a setter returned `true`.

## First real step

Replace the launcher's `idle.png` / `talking.png` fallback with
`SpriteAvatar`, through a minimal C ABI (open, set state, set lip-sync, get a
frame pointer). It's the smallest real change, it exercises the whole contract,
and it gives a before/after measurement in Mana.
