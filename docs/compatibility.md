# Format compatibility

**Status key:** *Works* = implemented and tested here. *Planned* = on the
roadmap. *Research* = looked at, no decision. *No* = not planned, with the
reason.

| Format | Status | Render path | Licence / legal notes |
|---|---|---|---|
| Single PNG | **Works** | CPU | none |
| PNGTuber folder (`idle`/`talking` + per-state PNGs) | **Works** | CPU | none |
| Animated GIF / APNG / WebP sprites | **Works** | CPU | decoder crates (`png`, `gif`, `image-webp`) are MIT/Apache-2.0 |
| PNGTuber-Plus project files (`.save`) | Planned (flattening import, M2) | CPU | Unlicense; plain JSON with embedded base64 PNGs, no version field; see [the format notes](formats/pngtuber-plus.md) |
| veadotube project files | Research | CPU | no published format found; the official page doesn't document one and `veadotube.com` didn't respond when I checked |
| Live2D Cubism (`.moc3`) | **Works (preview)** | CPU and GPU (`wgpu`) | Supports Cubism 3–5.3+, all 18 color blend modes, and nested offscreen composition. Cubism Core is proprietary; users supply it, never vendored. [Design and open questions](live2d-design.md) |
| Inochi2D (`.inp` / `.inx`) | Research | likely GPU | BSD-2-Clause; the Rust runtime `inox2d` is at 0.2.0, last released 2024-02 |
| VRM 0.x / 1.0 (glTF) | Planned | GPU (wgpu) | `gltf` crate is MIT/Apache-2.0; check the VRM spec's own licence terms before shipping |
| Rive | Research | GPU | runtime is MIT, C++ |
| MMD (`.pmx`) | Research | GPU | engine-side fine; each model has its own usage terms |
| FBX | Research | GPU | `ufbx` is MIT/Unlicense |
| Spine | No | — | the Spine Runtimes License needs every end user to hold a Spine Editor licence |
| DragonBones | No | — | MIT, but upstream is barely active |

## Outputs and control (not render formats)

| Protocol | Status | Notes |
|---|---|---|
| VMC protocol (OSC) | Research | open protocol; receivers usually listen on 39539, performers on 39540 |
| VTube Studio plugin API | Research | WebSocket API with a token handshake; docs are MIT. Mana already drives VTS hotkeys in Node |

## Live2D licensing, in short

From the Live2D Proprietary Software License (Cubism Core):

- No reverse engineering, and no publishing without a Publication License,
  except the small-business exemption (under ¥10M yearly sales; tell Live2D if
  you grow past it). That exemption does not cover Expandable Applications.
- **"Expandable Applications"**, where end users load their own models (avatar
  systems are the textbook case), need prior application and approval plus a
  special Publication License. Sylphira is exactly that kind of app.

So: Sylphira will never ship Cubism Core. The plan is a bring-your-own-Core
loader, and an approval request to Live2D before any public release that can
load `.moc3` files. The Cubism Native Framework is under Live2D's Open Software
License, which restricts modifying and porting it and combining it with
open-source-licensed code, so I'm not copying Framework-derived code (including
Mana's physics port) into this repo until Live2D says that's fine. File
formats are described in Live2D's public specs. Details in
[live2d-design.md](live2d-design.md).
