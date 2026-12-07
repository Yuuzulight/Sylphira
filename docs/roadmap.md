# Roadmap

Milestones, not dates.

## M0: Foundation (done, local)

States, lip-sync, the arbiter, the `Avatar` trait, static and PNGTuber-style
avatars on the CPU, a benchmark with real numbers, docs and CI config.

## M1: First real host

- Minimal C ABI so Mana's native launcher can use `SpriteAvatar`.
- Replace the launcher's `idle.png` / `talking.png` fallback; measure before
  and after in Mana.
- Expose the arbiter's next hold deadline so hosts stop polling.
- Crop pictures to their content; measure the memory saved.

## M2: Moving pictures

- Animated GIF / APNG / WebP sprites, with a "next frame due" query.
- Optional blink and idle bob for picture avatars.
- Import PNGTuber-Plus projects if the format holds up.

## M3: Live2D

- Bring-your-own Cubism Core loader (never vendored).
- Bring over Mana's own logic (blinks, visemes, mip-mapped textures). Physics,
  motions and expressions come from Live2D's public file specs, not from the
  Cubism Framework or Mana's port of it: the framework's licence forbids
  porting it (see [live2d-design.md](live2d-design.md)).
- Apply to Live2D for the Expandable Application licence before any release.

## M4: 3D and outputs

- VRM through wgpu, in its own crate.
- VMC protocol output and VTube Studio control as bridges.
- Inochi2D if `inox2d` or upstream makes it practical.

## Before going public

- Trademark check beyond the US register.
- Set up a private way to report security problems (SECURITY.md).
- Make the repo public.
