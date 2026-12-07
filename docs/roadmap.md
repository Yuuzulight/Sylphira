# Roadmap

Milestones, not dates.

## M0: Foundation (done, local)

States, lip-sync, the arbiter, the `Avatar` trait, static and PNGTuber-style
avatars on the CPU, a benchmark with real numbers, docs and CI config.

## M1: First release with VTube Studio–level Live2D playback

Sylphira's first release must run a full Live2D streaming session in its own
standalone Windows host. VTube Studio is the comparison app. Sylphira uses
its own renderer and playback code with a user-supplied Cubism Core. The
release also needs an approved distribution path for that integration.

| Area | Required for the first release |
| --- | --- |
| Model fidelity | Import existing model3.json projects. Render textures, draw order, opacity, tint, clipping and inverted masks, and the blend and offscreen features used by the supported Cubism versions. Validate a small model, a complex masked model, and a current Cubism model with offscreen effects. |
| Playback | Blend idle loops, motions, expressions and pose transitions with tracking and model physics. Trigger expressions and motions while tracking remains active, and verify that the model returns to its expected idle or tracked state. |
| Tracking | Drive head pose, gaze, blinking, brows and mouth using webcam or a supported phone tracking source. Include calibration, model parameter mapping and smoothing, audio lip sync, and predictable behavior when tracking is lost and regained. |
| Presentation | Show the model in a standalone host and capture it in OBS with transparency. Test a full session that includes model loading, tracking, motion and expression triggers, and reconnecting the tracking source. |
| Performance | Sustain 1080p60 with alpha on the published reference Windows system and model set. Target p95 frame work within 16.7 ms and fewer than 1% missed frame deadlines in a 10-minute run. Target p95 input-to-display latency within one 60 Hz frame of VTube Studio on the same setup. |

Use the same hardware, model, framing, render resolution, tracking settings,
and output path where possible. Replay the same inputs when supported.
Otherwise, feed both apps the same recorded camera and audio, and report the
method. Report rendering and end-to-end measurements separately, including
CPU, GPU and memory use, minor visual differences, and any model limitations.
Accept playback only after comparing moving sequences, including eyes, mouth,
occlusion, motion transitions, and physics, in addition to neutral frames.

The Windows preview has mipmapped GPU drawing with transparent output, all 18
Cubism 5 color blend modes, nested offscreen composition, parameter and part
motions, expressions, pose groups, fixed-step physics, and local presentation.
The full release checklist above remains open.

- Bring-your-own Cubism Core loader (never vendored).
- Bring over Mana's own logic (blinks, visemes, mip-mapped textures). Physics,
  motions and expressions come from Live2D's public file specs, not from the
  Cubism Framework or Mana's port of it: the framework's licence forbids
  porting it (see [live2d-design.md](live2d-design.md)).
- Apply to Live2D for the Expandable Application licence before any release.

Build in this order:

1. Add mipmapped GPU rendering with transparent output and qualify masks,
   blending, and offscreen composition against real models. Use the current
   CPU preview as an additional point of comparison.
2. Implement and verify motion, expression, pose, and physics playback.
3. Wire tracking and audio into a standalone host with transparent OBS output.
4. Run the release comparison against VTube Studio and record the results.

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
