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
| Live2D Cubism (`.moc3`) | **Works** | CPU and GPU (`wgpu`) | Supports Cubism 3–5 (up to MOC3 v5.3), `csmIsDoubleSided` backface culling, Cubism 5 extended color blend modes (all 18 modes) and nested offscreen composition, optional 4× MSAA (`GpuOptions`), configurable `LoadLimits` (`default` 32 textures / `extreme` 64 textures), VTube Studio `.vtube.json` auto-discovery & parameter/physics/hotkey support, priority motion playback, motion `Model` curves (`Opacity`, `EyeBlink`, `LipSync`), `UserData` events, `.cdi3.json` / `.userdata3.json`, `HitAreas` triangle hit-testing, repeat parameter wrapping, crossfaded + overlay expressions, pose groups, fixed-step physics, and `Live2dPlayer` / `Live2dAvatar` playback. Cubism Core is proprietary; users supply it, never vendored. [Design and open questions](live2d-design.md) |
| Inochi2D (`.inp` / `.inx`) | Research | likely GPU | BSD-2-Clause; the Rust runtime `inox2d` is at 0.2.0, last released 2024-02 |
| VRM 0.x / 1.0 (`.vrm` / glTF 2.0) | **Works** | CPU and GPU (`wgpu`) | Pure-Rust clean-room implementation (`sylphira-vrm`) from public glTF 2.0 / VRM 0.x / VRM 1.0 / MToon specs: GLB parser with `VrmLoadLimits` (`default` / `extreme`), PNG/WebP/JPEG (`zune-jpeg`, MIT/Apache-2.0/Zlib) texture decode, sparse/dense morph targets, linear blend skinning, MToon cel shading + rim + matcap + outlines, SpringBone Verlet physics, humanoid relaxed standing pose, smooth expression crossfades, and viseme lip-sync |
| Rive | Research | GPU | runtime is MIT, C++ |
| MMD (`.pmx`) | Research | GPU | engine-side fine; each model has its own usage terms |
| FBX | Research | GPU | `ufbx` is MIT/Unlicense |
| Spine | No | — | the Spine Runtimes License needs every end user to hold a Spine Editor licence |
| DragonBones | No | — | MIT, but upstream is barely active |

## Outputs and control (not render formats)

| Protocol / Input | Status | Notes |
|---|---|---|
| VMC protocol (OSC) | **Works** | Pure-Rust OSC/VMC UDP decoder (`parse_vmc_packet`) and `sylphira-host --vmc-udp PORT` listener (default receiver port `39539`) |
| iFacialMocap (UDP) | **Works** | Pure-Rust iFacialMocap UDP decoder (`parse_ifacialmocap_packet`) and `sylphira-host --ifacialmocap-udp PORT` listener |
| JSON tracking (UDP) | **Works** | Pure-Rust JSON tracking decoder (`parse_json_packet`) and `sylphira-host --json-udp PORT` listener |
| Mouse look-at tracking | **Works** | Cursor gaze and head-follow input via `LookAtController` and `sylphira-host --follow-cursor` |
| Audio lip-sync | **Works** | Pure-Rust PCM `f32`/`i16` analyzer (`AudioLipSyncAnalyzer`) producing `{ open, form }` `LipSync` inputs |
| VTube Studio `.vtube.json` | **Works** | Pure-Rust `.vtube.json` parser & auto-discovery (`VtubeConfig`), parameter remapping (`TrackingController::set_vtube_mappings`), physics strength/wind scaling, idle fallback, and expression/motion hotkeys (`Live2dPlayer::trigger_vtube_hotkey`); `sylphira-host --vtube-config FILE` |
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
