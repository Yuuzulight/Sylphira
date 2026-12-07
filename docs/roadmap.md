# Roadmap

Milestones, not dates.

## M0: Foundation (done, local)

States, lip-sync, the arbiter, the `Avatar` trait, static and PNGTuber-style
avatars on the CPU, a benchmark with real numbers, docs and CI config.

## M1: First release with VTube Studio–level Live2D playback (1.0.0 engine & host complete; external checks pending)

Sylphira 1.0.0 runs a full Live2D streaming session in its own standalone
Windows host (`sylphira-host`) using Sylphira's own renderer and playback code
with a user-supplied Cubism Core.

| Area | Status in 1.0.0 | Notes |
| --- | --- | --- |
| Model fidelity | **Done** | Imports `.model3.json` projects up to Cubism 5 (MOC3 v5.3), with mipmapped GPU textures, draw order, opacity, tint, clipping/inverted masks, all 18 Cubism 5 color blend modes, nested offscreen composition, `.cdi3.json`, `.userdata3.json`, `HitAreas` triangle hit-testing, and repeat parameter wrapping. |
| Playback | **Done** | `Live2dPlayer` / `Live2dAvatar` blend priority motions, idle loops, crossfaded + overlay expressions, `Model` curves (`Opacity`, `EyeBlink`, `LipSync`), `UserData` events, pose transitions, procedural breathing/blinking/look-at, tracking inputs, and fixed-step physics. |
| Tracking & audio | **Done** | `TrackingController` (filtering, calibration, loss recovery) + pure-Rust UDP decoders for OSC/VMC, iFacialMocap, and JSON, cursor look-at (`--follow-cursor`), and `AudioLipSyncAnalyzer` for PCM `f32`/`i16` lip-sync. |
| Presentation | **Done** | `sylphira-host` standalone Windows presenter with transparent OBS window mode (`--transparent --borderless --always-on-top`), chroma-key option, hit-testing, UDP listeners, `--dump-sequence`, and `--headless-benchmark`. |
| Performance (1080p60) | **Done (GPU)** | Verified on Windows 11 + RTX 5080 (Vulkan) across 5 models (`0 / 600` frames over `16.7 ms`; `p95` `0.344 ms` to `3.941 ms`), plus 7-stage `1280x720` visual sequence qualification; see [performance](performance.md). |

External manual steps remaining before public packaged distribution:

- Run the side-by-side live OBS recording and input-to-display comparison
  against VTube Studio using the same recorded webcam/audio stream.
- Apply to Live2D for the Expandable Application licence / publication approval
  before any public release that loads `.moc3` files (Cubism Core is never
  vendored).
- Complete the non-US trademark check and set up `SECURITY.md`.

- Bring-your-own Cubism Core loader (never vendored).
- Bring over Mana's own logic (blinks, visemes, mip-mapped textures). Physics,
  motions and expressions come from Live2D's public file specs, not from the
  Cubism Framework or Mana's port of it: the framework's licence forbids
  porting it (see [live2d-design.md](live2d-design.md)).

Completed build sequence for 1.0.0:

1. Added mipmapped GPU rendering with transparent output and qualified masks,
   blending, and offscreen composition against real models (and CPU reference).
2. Implemented and verified priority motion, expression, pose, and physics
   playback in `Live2dPlayer`.
3. Wired UDP tracking (VMC/OSC, iFacialMocap, JSON), cursor follow, and PCM
   audio lip-sync into `sylphira-host` with transparent OBS presentation.
4. Recorded 1080p60 GPU benchmark numbers and 7-stage visual qualification;
   manual recorded VTube Studio A/B comparison remains an external check.

## M2: Embedded hosts and more integrations

- Finish the C ABI and use it to qualify the PNG fallback in Mana. Measure
  its memory and CPU use in the launcher.
- Embed direct Live2D playback in Mana.
- Expose shared state, expression and tracking inputs to embedded and remote
  hosts. Add VMC/OSC input and output when validated with a tracker.

## M3: More avatar formats

- Animated GIF, APNG and WebP sprites, blink and idle motion, and import of
  compatible PNGTuber projects.
- Native Inochi2D and VRM renderers with the same host interfaces.

## Before a packaged release

- Trademark check beyond the US register.
- Set up a private way to report security problems (SECURITY.md).
