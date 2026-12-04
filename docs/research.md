# Research notes (Phase 0)

Everything here was checked on 2026-12-04 unless it says otherwise. Things I
assumed rather than checked are marked **assumed**.

## What Mana does today (the starting point)

Checked against Mana's `main` branch.

- **Two avatar paths.** The native Windows launcher renders Live2D itself in
  C# (SkiaSharp, CPU or GPU-backed Skia), with ported Cubism physics, eye
  blinks, MFCC-based visemes and an optional ONNX viseme model. The newer
  desktop app (Tauri) renders Live2D in a webview with pixi-live2d-display.
- **Shared signals.** The desktop app's backend emits `companion-state` and
  `lip-sync { open, form }` to the companion window. Twelve state names:
  idle, talking, excited, sad, angry, disgusted, thinking, working, waiting,
  done, dreaming, listening. Sylphira uses exactly these.
- **Two arbiters that disagree.** The C# arbiter has minimum hold times
  (Working 1.0 s, Waiting 1.5 s, Thinking 0.8 s, Dreaming 2.0 s, Done 1.2 s).
  The TypeScript port has none, ranks the moods as activities, and uses a
  2.2 s Done beat. Sylphira follows the C# rules; the desktop app should move
  to Sylphira's arbiter rather than keep a third copy.
- **PNG fallback.** With no Live2D model, the launcher swaps `idle.png` and
  `talking.png`. Sylphira's `SpriteAvatar` is a superset of that.
- **Redraw cost.** The launcher's render timer runs every 15 ms (speaking),
  31 ms (normal) or 46 ms (a game is running) while the avatar is visible.
- **VRM** existed only in the old Electron launcher (three-vrm), never
  verified on screen, and was dropped with Electron.
- **Import safety** in the desktop app: zip size caps (512 MB uncompressed,
  32 MB for a Core binary), path traversal checks, native-binary header
  checks. Sylphira will need the same when it imports model archives.

## Rendering backends

| Option | Verdict |
|---|---|
| CPU, direct pixels (what's built) | Best for picture avatars: no device, no driver, nothing running when idle |
| `softbuffer` + `tiny-skia` | Good for a standalone CPU viewer later; not needed by the library itself |
| `wgpu` 30 (MIT/Apache) | The GPU choice for 3D and mesh-heavy 2D. Vulkan/DX12/Metal/GL, no CUDA |
| Skia via bindings | What Mana's C# path uses; heavy native dependency, not needed in Rust |
| Game engines (Godot/Unity/Unreal) | Ruled out by design: too heavy to embed for one avatar |

**Assumed:** creating a wgpu device costs tens of MB of driver memory even
when idle. That's why picture avatars never touch one. Measure before quoting it.

## Dependency licences checked

All on crates.io, 2026-12-04: `png` 0.18 (MIT/Apache-2.0, the only dependency
today), `wgpu` 30.0 (MIT/Apache-2.0), `glam` 0.34 (MIT/Apache-2.0),
`gltf` 1.4 (MIT/Apache-2.0, last release 2024-05), `ktx2` 0.5 (Apache-2.0),
`image` 0.25 (MIT/Apache-2.0), `resvg` 0.50 (Apache-2.0/MIT), `tiny-skia`
0.12 (BSD-3-Clause), `softbuffer` 0.4 (MIT/Apache-2.0), `winit` 0.30
(Apache-2.0), `ufbx` 0.11 (MIT/Unlicense), `inox2d` 0.2 (BSD-2-Clause).

All of these work with Sylphira's MIT OR Apache-2.0 licence. Cubism Core and the Spine
runtimes are the only proprietary pieces in the whole space.

## Name

"Eidolon" (the working name) was dropped: US trademark filings for EIDOLON
cover software and "an artificial intelligence companion", and the crates,
npm and PyPI names are all taken.

"Sylphira" on 2026-12-04: free on crates.io, npm and PyPI; no live or pending
US trademark (nearest is SYLPHRA, a pharmaceutical mark); four tiny GitHub
repos use it. Not checked: Japanese, EU or other trademark registers, and no
lawyer has looked at it. Do that before a public launch.
