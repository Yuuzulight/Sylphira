# PNGTuber-Plus project files

Research for [#8](https://github.com/Yuuzulight/Sylphira/issues/8). I read the
source, not docs or memory. Everything below is pinned to commit
[`3173b21`](https://github.com/kaiakairos/PNGTuber-Plus/tree/3173b213681152eb7fca55c63e757cfc42d2eb44)
of `kaiakairos/PNGTuber-Plus` (`master`, "1.4.5", 2024-03-26). Licence: The
Unlicense (`LICENSE` in the repo, and the GitHub licence field). The last
commit on `master` is from 2024-03-26 (GitHub shows a later push, 2024-08-02, to a branch I did not look at), so the format is stable but the project is quiet.

## What the format is

A plain **JSON** file with the extension **`.save`**. No version field, no
header, no compression. It is read with `JSON.parse_string` and written with
`JSON.stringify` ([`autoload/saving.gd` L75-L101](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/autoload/saving.gd#L75-L101));
the file dialogs filter on `*.save`
([`main_scenes/main.tscn` L14660](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/main_scenes/main.tscn#L14660)).
A real sample is `autoload/defaultAvatar.save` (226 KB, 9 layers, checked by
parsing it).

The top level is an object whose keys are the strings `"0"`, `"1"`, ... Each
value is one layer. The only `type` the code writes or reads is `"sprite"`
([`main.gd` L372-L425](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/main_scenes/main.gd#L372-L425)
for save, [L301-L370](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/main_scenes/main.gd#L301-L370) for load).

Avatar-wide settings (window size, blink rate, costume hotkeys) are **not** in
the avatar file. They live in `user://settings.pngtp`, also JSON
([`saving.gd` L43-L62](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/autoload/saving.gd#L43-L62)).
Blink speed and chance are therefore app settings, not part of a model.

## Layer fields (exact names)

Required on load (indexing a missing key errors in GDScript): `path`,
`identification`, `parentId`, `offset`, `zindex`, `drag`, `xFrq`, `xAmp`,
`yFrq`, `yAmp`, `rotDrag`, `showTalk`, `showBlink`, `pos`. Optional, guarded
with `has()`: `rLimitMin`, `rLimitMax`, `costumeLayers`, `stretchAmount`,
`ignoreBounce`, `frames`, `animSpeed`, `imageData`, `clipped`, `toggle`
(`main.gd` L314-L361).

| Field | Encoding | Meaning (from the code) | Sylphira today |
|---|---|---|---|
| `imageData` | base64 of a PNG (`Marshalls.raw_to_base64(...save_png_to_buffer())`, `main.gd` L382) | the embedded picture | decodable with `load_png` after base64 |
| `path` | string, often `user://...` or an absolute path on the author's PC (`main.gd` L381; the sample uses `user://defaultAvatar/body.png`) | where the picture came from | **ignore** (see risks) |
| `identification` / `parentId` | int / int or `null` | layer id and parent layer id; a child is re-parented under its parent's sprite, so it inherits the parent's wobble, drag, rotation and scale ([`spriteObject.gd` L153-L158](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/ui_scenes/selectedSprite/spriteObject.gd#L153-L158)) | needs a layer tree |
| `pos` | string `"Vector2(x, y)"` (`var_to_str`, `main.gd` L386) | position, relative to the parent once re-parented | needs a layer type |
| `offset` | string `"Vector2(x, y)"` | shifts the texture inside the sprite; the sprite is centred (`Sprite2D` default, `centered` is only set on the editor marker, [`spriteObject.tscn` L16-L24](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/ui_scenes/selectedSprite/spriteObject.tscn#L16-L24)) | needs a layer type |
| `zindex` | int | draw order, absolute (`z_as_relative = false`, same `.tscn`) | needs a layer type |
| `showTalk` | 0, 1, 2 | 0 always shown; 1 shown only while *not* speaking; 2 shown only while speaking | maps to `idle` / `talking` |
| `showBlink` | 0, 1, 2 | 0 always; 1 only while eyes open; 2 only while blinking | no blink state yet (M2 "optional blink") |
| `costumeLayers` | string `"[1, 1, ...]"` (`var_to_str`), 10 ints; a list shorter than 8 gets five 1s appended | which of 10 costumes show this layer | costume 1 is the minimum; others map to states if ever wanted |
| `drag`, `rotDrag`, `rLimitMin`, `rLimitMax`, `stretchAmount`, `ignoreBounce` | numbers / bool | follow-the-bounce physics: lag, rotation and squash from vertical movement | out of scope (needs a clock and a bounce source) |
| `xFrq`, `xAmp`, `yFrq`, `yAmp` | floats | idle wobble: `position = sin(tick * frq) * amp` per frame, tick-based, not time-based ([`spriteObject.gd` L326-L328](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/ui_scenes/selectedSprite/spriteObject.gd#L326-L328)) | out of scope until the animation clock exists |
| `frames`, `animSpeed` | int, int | horizontal sprite sheet (`hframes`) and its speed (`spriteObject.gd` L245-L255, L349-L351) | would come with animated sprites (M2) |
| `clipped` | bool | clips linked children to this layer's alpha (`CLIP_CHILDREN_AND_DRAW`, L377-L388) | out of scope (masking) |
| `toggle` | string key name or `"null"` | hotkey that toggles the layer | out of scope (host owns input) |

Speaking and blinking are not stored. Speaking is a single boolean,
`volumeSensitivity > senseLimit`
([`global.gd` L97-L98](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/autoload/global.gd#L97-L98)),
so PNGTuber-Plus has **no visemes**, only open and closed, which is exactly
what `SpriteAvatar` models. Visibility is decided by a lookup table in
`talkBlink()` ([L260-L264](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/ui_scenes/selectedSprite/spriteObject.gd#L260-L264));
I decoded the 9 `showTalk` x `showBlink` cases from it, they match the table
above.

## How it maps onto Sylphira

`SpriteAvatar` is a folder of same-sized flat PNGs swapped by state and mouth
(`crates/sylphira/src/sprite.rs`). A PNGTuber-Plus file is a **layer tree with
transforms**, so it does not fit as-is.

- **Maps today, via a flattening import:** for costume 1, composite the layers
  at rest (wobble oscillates around the stored `pos`, so the rest pose is `pos`) for each talk x blink combination,
  and write `idle.png` (silent, eyes open) and `talking.png` (speaking). Needs
  only layer order, `pos`/`offset`/parent accumulation, the two visibility
  fields and `costumeLayers[0]`. Output is the existing folder format, so no
  new avatar type and no change to the `Avatar` trait.
- **Needs a layered sprite type:** live layers with parent transforms, `blink`
  as a state, per-costume visibility, `frames`/`animSpeed`. This belongs with
  the animation clock described in `docs/architecture.md`, not before it.
- **Out of scope:** drag, rotation limits, stretch, wobble physics driven by
  the app's own bounce, `clipped`, `toggle`, `settings.pngtp`.
- Open point I have not verified: whether the parent's own `offset` shifts its
  children. The children hang off the parent's `Sprite2D`, which carries the
  offset (L153-L158), so I expect yes; I would confirm it by rendering the
  sample avatar in Godot before trusting the compositor.

## Risks when importing

Treat a `.save` as untrusted input, like any download.

- **`path` is tried first, `imageData` only as a fallback.** The game calls
  `img.load(path)` and only decodes `imageData` if that fails
  ([`spriteObject.gd` L88-L102](https://github.com/kaiakairos/PNGTuber-Plus/blob/3173b213681152eb7fca55c63e757cfc42d2eb44/ui_scenes/selectedSprite/spriteObject.gd#L88-L102)).
  Sylphira must do the opposite: **never open `path`**. Honouring it is a
  local-file probe and path traversal (`../`, absolute paths, UNC paths on
  Windows). Use `imageData` only; if it is missing, skip the layer or ask the
  user for a folder and look up the file by basename inside it.
- **Embedded format.** `imageData` is decoded with `load_png_from_buffer`
  (L99-L100), so it is PNG only; the existing `png` decoder covers it.
- **Embedded size.** `imageData` is unbounded base64 (the 9-layer sample is
  226 KB; I did not measure real models). Cap the file size and the decoded
  PNG before allocating; reuse `MAX_SIDE` and the PNG decoder checks in
  `load_png`, and cap the layer count and total decoded pixels.
- **Godot string encodings.** `pos`, `offset` and `costumeLayers` are Godot
  `var_to_str` text, not JSON values. Parse them with a strict hand-written
  parser for exactly `Vector2(f, f)` and a list of ints; do not try to
  implement general Godot variant parsing. Reject NaN, infinities and huge
  coordinates before they reach the compositor (compositor canvas size is a
  decoded-pixel allocation too).
- **Layer graph.** `parentId` can point at a missing id or form a cycle. The
  original just takes `nodes[0]` (L153-L158), which fails on a missing
  parent. Validate: ids unique, parents exist, depth capped, no cycles.
- **Missing keys and drift.** There is no version field, and the sample
  already lacks `toggle`. Report a clear error naming a missing required key
  (don't crash like the original), tolerate absent optional keys, ignore
  unknown ones.

## Recommendation

**Yes to import, later, and in two steps.**

1. **Minimum version (M2, no new avatar type):** a one-shot converter that
   reads a `.save`, uses `imageData` only, flattens costume 1 into
   `idle.png` / `talking.png` (blink layers resolved to "eyes open"), and
   writes a normal PNGTuber folder. It fits the architecture as a format
   adapter feeding the existing `SpriteAvatar`. ADR 0001 says picture-only
   hosts link one crate with one dependency (`png`), so the JSON parser and
   base64 decoder go behind an off-by-default Cargo feature (no new crate,
   since ADR 0001 reserves those for GPU, foreign code or a C ABI). It needs
   the strict validation listed above. Ship it with
   tests built from `defaultAvatar.save` (Unlicense, safe to vendor as a
   fixture) and a hostile-input set (missing parent, cycle, huge base64,
   traversal `path`, NaN offsets).
2. **Full import (after the animation clock):** a layered sprite type with
   blink, costumes and wobble, only if the flattening version proves people
   want their PNGTuber-Plus models moving. Not before the clock, per
   `docs/architecture.md`.

I would not build the live-layer path now: the physics fields depend on a
bounce source Sylphira does not have, and the flatten step already gives the
mouth-open/closed behaviour these models mostly use.

## veadotube

I could not find a published file format. The official page
(<https://olmewe.itch.io/veadotube-mini>) describes the app as a "lightweight,
easy-to-use pngtuber app" and says nothing about its file format; the main
site `veadotube.com` did not respond from my machine, so I could not check it
for docs (unverified, not "confirmed absent"). The only public technical
material I found is third-party: unofficial libraries for its WebSocket
control API (for example `DissonantAU/bleatkan`), which cover remote control,
not the model file. I did not look at the binaries. Status stays Research;
revisit if the author publishes a spec.
