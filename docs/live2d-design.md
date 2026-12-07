# Live2D: design and decisions (spike for #10)

Everything below was checked on 2026-12-04. Anything I couldn't verify is
marked **unverified**. This is a design, not an implementation: nothing in
`crates/` changes with it. I am not a lawyer; the licence notes are my reading
of Live2D's public pages, and the real answers have to come from Live2D.

**Sources.** Mana's code means `origin/main` of my Mana repo, under
`windows-native-launcher/Live2D/` (written `M:File.cs`) unless another path is
given. Live2D pages:

- `[API]` Cubism Core API Reference, page and r15 PDF:
  <https://docs.live2d.com/en/cubism-sdk-manual/cubism-core-api-reference/>,
  <https://cubism.live2d.com/sdk-doc/reference/NativeCoreAPIReference_en_r15.pdf>
- `[CONS]` Verify model integrity: <https://docs.live2d.com/en/cubism-sdk-manual/moc3-consistency/>
- `[PSL]` Proprietary Software License (Core): <https://www.live2d.com/eula/live2d-proprietary-software-license-agreement_en.html>
- `[OSL]` Open Software License (Framework): <https://www.live2d.com/eula/live2d-open-software-license-agreement_en.html>
- `[EXP]` Expandable Applications: <https://www.live2d.com/en/sdk/license/expandable/>
- `[LIC]` SDK Release License overview: <https://www.live2d.com/en/sdk/license/>
- `[SPEC]` File format specs: <https://github.com/Live2D/CubismSpecs/tree/master/FileFormats>

## Decisions in one place

| Question | Decision |
|---|---|
| Where it lives | A new crate, `sylphira-live2d`, as ADR 0001 prescribes for a Cubism Core loader (foreign code, `unsafe`, `libloading`). Picture-only hosts never link it. |
| Load Core how | At runtime from a path the host passes in, with `libloading`. Never bundled, never searched for. |
| Minimum Core | 4.2.03 (the first with `csmHasMocConsistency`), checked at load. |
| Hostile `.moc3` | Consistency check is mandatory and not skippable; Core is treated as memory-unsafe on bad input, so size caps come first. |
| moc3 versions in v1 | Up to `csmMocVersion_42`. Version 5 is refused with a clear message until I support what it adds. |
| First renderer | **CPU, no GPU.** |
| Rasterizer | My own small triangle rasterizer in the crate; no new dependency. |
| Porting Mana's code | Format logic yes, but physics is clean-room from the spec, not a port (licence, see below). |
| Release | No public release that loads `.moc3` until Live2D answers the request in section 5. |

## 1. Loading a user-supplied Core from Rust

### Crate

`libloading` 0.9.1: ISC licence (permissive, compatible with MIT OR Apache-2.0),
Rust 1.88 minimum, which is exactly Sylphira's own (crates.io, checked
2026-12-04). It has Windows-specific `load_with_flags` for restricting the DLL
search path (docs.rs, `os::windows::Library`). Its own docs say loading runs the
library's initialisation code and is `unsafe` for that reason
(<https://docs.rs/libloading/0.9.1/libloading/struct.Library.html>). That is
the unavoidable risk of this design, covered under "Hostile Core" below.

### Symbols needed: 35 (plus 1 optional)

Take Mana's 34 bindings (`M:CubismCoreNative.cs`, every `DllImport`), drop
`csmGetDrawableDrawOrders` (Mana's renderer sorts by `RenderOrder` only:
`M:CubismRenderer.cs`, `Draw`), add `csmGetMocVersion` and
`csmGetLatestMocVersion`. Types are C; `int`/`unsigned int` are 32-bit,
pointers are 64-bit (x64 only, see below). "Since" is from `[API]` only where I
read it; blank means unverified.

| # | Symbol | Signature (C types) | Since |
|---|---|---|---|
| 1 | `csmGetVersion` | `() -> unsigned int` (major, minor, patch packed 1+1+2 bytes) | 3.0.00 |
| 2 | `csmGetLatestMocVersion` | `() -> unsigned int` | 3.3.01 |
| 3 | `csmGetMocVersion` | `(const void* addr, unsigned size) -> unsigned int`, 0 = not a moc3 | 3.3.01 |
| 4 | `csmHasMocConsistency` | `(void* addr, unsigned size) -> int`, 1 = valid | 4.2.03 |
| 5 | `csmReviveMocInPlace` | `(void* addr, unsigned size) -> csmMoc*`, NULL on failure | 3.0.00 |
| 6 | `csmGetSizeofModel` | `(const csmMoc*) -> unsigned int` | 3.0.00 |
| 7 | `csmInitializeModelInPlace` | `(const csmMoc*, void* addr, unsigned size) -> csmModel*` | |
| 8 | `csmUpdateModel` | `(csmModel*)` | |
| 9 | `csmResetDrawableDynamicFlags` | `(csmModel*)` | |
| 10 | `csmReadCanvasInfo` | `(const csmModel*, csmVector2* size, csmVector2* origin, float* pixelsPerUnit)` | |
| 11-16 | `csmGetParameter` `Count` / `Ids` / `MinimumValues` / `MaximumValues` / `DefaultValues` / `Values` | count is `int`; ids are `const char**`; the rest `const float*`, `Values` is `float*` and writable | |
| 17-19 | `csmGetPart` `Count` / `Ids` / `Opacities` | `Opacities` is writable | |
| 20-35 | `csmGetDrawable` `Count`, `Ids`, `ConstantFlags`, `DynamicFlags`, `TextureIndices`, `Opacities`, `VertexCounts`, `VertexPositions`, `VertexUvs`, `IndexCounts`, `Indices`, `MaskCounts`, `Masks`, `MultiplyColors`, `ScreenColors`, plus `csmGetRenderOrders` | per-drawable arrays; positions, UVs, indices and masks are arrays of pointers (`const csmVector2**`, `const unsigned short**`, `const int**`); flags are `unsigned char` bits (blend add = bit 0, multiply = bit 1, double-sided = bit 2, inverted mask = bit 3; dynamic visible = bit 0) | `MultiplyColors`, `ScreenColors`: 4.2.00 |

Signatures for 7-35 are from Mana's transcription, which says it was copied
from the real header, not memory (`M:CubismCoreNative.cs`, file comment). The
flag bits are in `M:CubismModel.cs` (`GetDrawables`) and match `[API]`'s flag
list (inverted mask added in 4.0.0). Optional: `csmSetLogFunction(void
(*)(const char*))` (3.0.00, `[API]`), to surface Core's own error text; it is
process-global and called from inside Core, so it's off unless the host asks, and the Rust callback must never unwind.

Two cautions. `[API]` r14 notes `csmGetDrawableRenderOrders` was renamed
`csmGetRenderOrders`; Mana binds the new name. Which name a given Core exports
is **unverified**, so I'll check the export table of a real 4.2.03 DLL when I
write the loader. Second, the calling convention: Mana's file comment
says `__stdcall` only applies on 32-bit Windows and the x64 DLL exports plain
names (`M:CubismCoreNative.cs`, comment above the class). Sylphira supports
x64/aarch64 only and uses plain `extern "C"`; 32-bit Windows is not supported.

### Versions

1. `csmGetVersion() >= 0x04020003` (4.2.03). Older Cores have no consistency
   check, which is the one thing that stands between me and a hostile moc3.
   Refuse them with a message that says which version was found.
2. `csmGetMocVersion(buf)` must be non-zero, `<= csmGetLatestMocVersion()`
   (`[API]` has this exact check in its snippet), and `<= csmMocVersion_42`
   (4) for v1. The enum is: 1 = 3.0, 2 = 3.3, 3 = 4.0-4.1, 4 = 4.2, 5 = 5.0+
   (`[API]`). `[API]` r14 added offscreen (per-part offscreen rendering and
   blend) functions; I infer moc 5 models may use them and my renderer
   wouldn't draw them, so a wrong picture is worse than a refusal.
   Inference, **unverified** against a real moc 5.
3. An old Core given a newer moc returns NULL from `csmReviveMocInPlace`
   (`[API]`); treat NULL as an error like any other.

### Memory: alignment and ownership

Core allocates nothing itself; the caller allocates and hands it memory
(`[API]`, "What is Core?"). Required alignment: **64 bytes for the moc buffer,
16 for the model buffer** (`csmAlignofMoc = 64`, `csmAlignofModel = 16`; `[API]`
PDF, the "csmModel object" section and `csmReviveMocInPlace`, and
`M:CubismCoreNative.cs`, `AlignofMoc`/`AlignofModel`). Design:

- Allocate with `std::alloc::Layout::from_size_align` and a small owner type
  that frees on `Drop`. Copy the moc bytes in; never point Core at a `Vec<u8>`.
- Moc must outlive every model made from it (`[API]`, `csmReviveMocInPlace`).
  In Rust: `Model` holds an `Arc<Moc>`, and `Moc` holds an `Arc<Core>`.
- Never unload the library while anything lives. Simplest: keep the `Library`
  for the process lifetime (`ponytail`: leak it; unloading buys nothing).
- Sizes are `unsigned int` in the API, so reject any file over `u32::MAX`
  before the cast (in practice the cap in section 2 is far lower).
- Loading is the same sequence as Mana's: copy, consistency check, revive,
  `csmGetSizeofModel` (0 is an error), allocate, initialise
  (`M:CubismModel.cs`, `Load`). Mana's single `finally` that frees both buffers
  on any failure is the shape to copy.
- Core is not documented as thread-safe anywhere I read, so `Model` is
  `!Sync` and a host drives it from one thread (Mana does the same:
  `M:LipSyncDriver.cs` header comment). **Unverified** beyond that.

### Validating the binary before loading

Mana's checks, as they are today:

- Desktop app (`mana-desktop/src-tauri/src/live2d/importer.rs`,
  `validate_native_binary_header`, `import_cubism_core`): at least 64 bytes;
  `MZ` for `.dll`, Mach-O 64-bit/fat magic for `.dylib`, `\x7FELF` for `.so`;
  a 32 MiB cap (`MAX_CUBISM_CORE_BYTES`) on a Core entry inside a zip. A file
  picked directly is read whole with no cap.
- Launcher (`M:Live2DZipImporter.cs`, `ImportCubismCore`, `HasPeHeader`): `MZ`
  and 64 bytes only; same 32 MiB cap on a zip entry, none on a direct `.dll`.

Those catch "this is a PNG renamed to .dll" and nothing more. Sylphira's loader
will check, before `LoadLibrary`/`dlopen`:

1. Regular file (not a symlink to elsewhere, not a directory), size 64 KiB to
   32 MiB. (Mana's 32 MiB is an arbitrary generous cap; I don't know the real
   size of Core and will measure when I have one.)
2. Header parses: PE (`MZ`, `e_lfanew` in range, `PE\0\0`, machine matches
   this process, DLL characteristic set), ELF (class and machine match), or
   Mach-O (cputype matches). A wrong-architecture library fails here with a
   readable message instead of a loader error.
3. Absolute path only. On Windows load with `load_with_flags` and a
   restricted search (`LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
   LOAD_LIBRARY_SEARCH_SYSTEM32`) so a dependency can't be hijacked from the
   current directory.
4. After load, resolve all 35 symbols; a missing one is an error naming it.
   Then the version gate above.

### Hostile Core

None of that makes an untrusted DLL safe: a loaded library runs its own code
with my process's rights. The design doesn't try to prove otherwise. The line
is: **the user chose that file, and Sylphira never fetches, auto-detects or
searches for one.** A file in a per-user directory someone else can already
write to means they can already run code as that user, so that directory adds
no new exposure; shared or world-writable directories are refused where the platform lets me tell (file mode, ACL). The check-then-load gap (the file changing between
validation and load) needs the same local write access, so it adds nothing beyond the above; I load from the validated path immediately. The host
shows the path (and, nice to have, a SHA-256) when it asks for the Core.
Sylphira ships no hashes of known Cores.

### Where the user puts it

The host passes `CubismCore::load(path)`. Sylphira never decides a location.
Mana's existing convention is `%LOCALAPPDATA%\native\cubism-core\Live2DCubismCore.dll`
(`ManaPaths.UserCubismCorePath`, `windows-native-launcher/ManaPaths.cs`), with
`libLive2DCubismCore.dylib` / `.so` on the other platforms
(`find_native_cubism_core`, `importer.rs`). Sylphira's docs will recommend a
per-user data directory with those file names. Getting the file: the user
downloads Cubism SDK for Native from Live2D themselves and accepts Live2D's
licence (`[CORE]` says Core is not published on GitHub for that reason).
`.gitignore` already blocks the usual file names (ADR 0005).

## 2. Reading and validating `.moc3`

What validates the moc3's internals is Core, not me. `csmHasMocConsistency`
"checks the consistency of the .moc3 file" so that it is "not malformed" and
returns 1 only if valid; Live2D recommends it whenever the file isn't known
in advance, and warns it may cost performance (`[CONS]`, `[API]`). It exists
from Core **4.2.03** (`[API]` PDF, `csmHasMocConsistency`, "Available
version"). Live2D's own loaders call it before creating the model
(`[CONS]` snippets), and so does Mana (`M:CubismModel.cs`, `Load`, throws
`InvalidDataException` on 0). Sylphira runs it always.

What the docs don't say, so I don't claim it: that the check is a security
guarantee (the pages talk about tampering and malformed data, not exploits) or
how it works. So the rest is defence in depth, done by me before and after
Core:

- **Before:** size caps. moc3 at most 64 MiB (my number; Mana has no moc cap,
  `File.ReadAllBytes` in `Load`), read with a bounded reader, not `fs::read`
  then check. `model3.json`, `physics3.json`, motion and expression files:
  at most 4 MiB each (my number). Texture files: read the PNG header first and
  refuse more than 8192 px on a side or more than about 1 GiB decoded
  total per model before decoding anything (SECURITY.md's 4096 px limit is for
  sprite pictures; Live2D atlases are legitimately bigger); at most 32 textures. Mana's
  evidence for the scale: DeepSeek-chan's 8192 px atlases took about 0.9 GB at
  full size, and Mana now cuts atlases to 4096 px (`M:CubismRenderer.cs`,
  `MaxTextureSide`, comment citing #1518). All numbers are starting points to
  tune against real models.
- **Paths:** SECURITY.md says today that nothing inside a file can make the
  engine open another path. A `model3.json` does name other files, so Live2D
  is a deliberate exception and SECURITY.md gets updated with it: every file
  named must stay inside the model folder: join, canonicalise, check the prefix. Reject absolute paths, `..`
  and `:` segments (Mana's archive check, `M:Live2DZipImporter.cs`,
  `HasTraversalSegment`, is the template, and covers zips only).
- **After:** copy everything out of Core through checked reads. Counts are
  `int` (can be negative); reject negatives and null pointers. For each
  drawable, every index must be `< vertex count`, every mask index
  `< drawable count`, every texture index `< texture count` or `-1`.
  (Mana already bounds the mask index, `M:CubismRenderer.cs`, `Draw`, "maskIndex
  >= 0 && maskIndex < drawables.Count"; the others are new.) A rasterizer that
  indexes with an unchecked value would turn a bad model into a panic.
- **Limits on work:** cap total vertices and indices per model so one frame
  can't take seconds (number to be set by the benchmark).
- Zip import, if Sylphira ever does it: Mana's rules (512 MiB uncompressed
  total, traversal rejection, `M:Live2DZipImporter.cs` `ImportAvatarZip`) are
  the minimum. That is host work in Mana today (section 3).

Remaining risk, stated plainly: if Core has a parsing bug that the consistency
check misses, a crafted moc3 can corrupt my process. v1 accepts that, tells
users to treat unknown models like unknown programs, and keeps Core isolation
(Core in a helper process, frames over shared memory) as a later option, not a
first-version cost.

## 3. Port list from Mana's launcher

Line counts are from `origin/main`. "Format logic" = depends on Live2D's file
formats or Core's output, so it belongs in Sylphira. "Host logic" = depends on
Mana's behaviour, UI or audio, so it stays in Mana (ADR 0002, and
architecture.md: "Mana does her own lip-sync analysis and sends the result").

| Feature | Mana source (function / class) | What it does | Lines | Where |
|---|---|---|---|---|
| Core wrapper | `CubismCoreNative.cs`, `CubismModel.cs` (`Load`, `GetDrawables`) | Bindings, aligned buffers, per-frame copy of drawable data | 160 + 366 | Port (section 1; rewritten safely, not translated) |
| `model3.json` | `CubismModelSettings.cs` (`Load`) | Moc, textures, expressions, motion groups, pose, physics, EyeBlink group ids | 135 | Port; format is in `[SPEC]` `model3.json.md` |
| Physics | `CubismPhysics.cs` (`Parse`, `Evaluate`) | Pendulum chains driven by head/body parameters, writes hair/cloth parameters; fixed 1/60 s steps with blending | 322 | Port **clean-room only**, see legal note |
| Blinks | `EyeBlink.cs` (`Openness`, `Trigger`) | Human-like blink schedule and shape; a 0-1 factor multiplied into eye-open parameters | 135 | Port the mechanism; the timing constants are Mana's persona tuning, so make them settings |
| Idle motion | `ProceduralIdleMotion.cs` (`ApplyTo`) | Random eased drift of every parameter when a model has no idle clip | 110 | Port (small, fully mine) |
| Gaze | `AvatarGaze.cs` (`Update`) | Saccades, head follow, listening/thinking poses | 275 | **Host** for targets and moods; Sylphira only exposes "look at (x, y)" and the parameter mapping |
| Lip-sync analysis | `LipSyncAnalyzer.cs`, `LipSyncDriver.cs`, `SimpleFft.cs` | Audio samples to mouth open/form | 246 + 111 + 95 | **Host** (Sylphira's input is `{ open, form }`) |
| Lip-sync smoothing | `LipSyncAnalyzer.cs` (`SmoothMouthValue`, 40 ms attack, 140 ms decay), `VisemeToMouthForm` | Smooths and maps `{open, form}` to `ParamMouthOpenY`-style parameters | ~20 | Port the smoothing and parameter mapping |
| Neural visemes | `NeuralVisemeProvider.cs` | Optional ONNX model for visemes | 70 | **Host**; pulls in ONNX Runtime, which Sylphira must not |
| Motions | `CubismMotionFile.cs` (`Load`, `ApplyTo`) | Parses `.motion3.json` curves (linear, bezier, stepped, inverse-stepped), applies them | 239 | Port; `[SPEC]` `motion3.json.md` |
| Motion player | `AvatarMotionPlayer.cs` (`SetState`, `Update`, `Apply`) | State to motion group, crossfades over FadeInTime, random ambient clips | 218 | Port the scheduler; the state-to-group mapping becomes a Sylphira config file (Mana's is `mana-avatar.json`, `AvatarConfig.cs`, host) |
| Expressions | `CubismExpressionFile.cs` (`ApplyTo`) | `.exp3.json` Add / Multiply / Overwrite against defaults; no fade | 68 | Port, and add the fade Mana skips on purpose (its comment cites #514) |
| Expression choice | `AvatarExpressionSelector.cs`, `ReplyEmotionDetector.cs` | Keyword match from mood or reply text to expression names | 85 + 229 | **Host** |
| Pose | `CubismPoseFile.cs` (`ApplyInitialPose`) | `.pose3.json`: first part of each group shown, rest hidden. Runtime switching is out of scope in Mana | 79 | Port the same scope |
| Mip-mapped textures | `CubismRenderer.cs` (constructor mip chain, `MipLevel`) | Halves each atlas down to about 64 px; picks a level per drawable from how much the UV region shrinks (stops stray dark texels showing as specks) | ~60 | Port the idea; the level choice is plain maths |
| Clipping masks | `CubismRenderer.cs` (`Draw`, `SharesMasks`) | Draws masked meshes into a layer, then keeps them where the mask meshes' texture alpha is (outside it, for inverted); consecutive meshes with the same masks share a layer | ~100 | Port the behaviour, which is Live2D's rendering semantics |
| Blend and tint | `CubismRenderer.cs` (`BlendOf`, `TintMatrix`) | Add / multiply / normal, plus 4.2 multiply-then-screen colour | ~30 | Port |
| Draw order | `CubismRenderer.cs` (`Draw`) | Sort by `csmGetRenderOrders`, not draw order (a real missing-iris bug otherwise) | ~5 | Port |
| Render thread, GL | `AvatarRenderWorker.cs` | Own thread, optional GPU Skia, drops frames while busy | 249 | **Host** (Sylphira has no thread, ADR 0004) |
| Import UI and install | `Live2DZipImporter.cs`, `CubismModelLocator.cs`, importer.rs | Zip extract, Core install, model discovery | 336 + 74 | **Host**, except the validation rules in section 2, which Sylphira re-implements for folders |

Total format logic to port is roughly 2,000 lines of C# (about 2,050 summing the rows marked Port) (excluding the host
rows), which in Rust I'd expect to be in the same range. That is an estimate,
not a measurement.

**Legal note on physics (and on "port" in general).** Mana's `CubismPhysics.cs`
says it is "a direct port of the Cubism Framework's CubismPhysics as bundled in
pixi-live2d-display". The Framework is under Live2D's Open Software License,
which is not an open-source licence: `[OSL]` section 5.1 says the customer may
not "modify, port, adapt, or translate the Software" except as the licence
permits, and 5.6 bars altering or distributing it so that a licence applies
under which code is published as source or others may alter it. Read plainly,
that may conflict with copying Framework-derived code into an MIT OR Apache-2.0
repo, so, until Live2D says otherwise, Sylphira will not copy from Mana's physics port. `[SPEC]` documents
the `physics3.json` file format but, as far as I can tell, not the solver
(the schema describes fields, not the algorithm; **unverified** that no other
doc covers it). Physics therefore needs either a clean-room design from the
file format and observed behaviour, or Live2D's written OK, and it is the first
thing I'll ask about. The same worry applies, less sharply, to motion, expression
and pose evaluation: I'll write those from the `[SPEC]` format descriptions and
the Core API reference rather than from Framework source. This corrects the
line in `docs/compatibility.md` that said the Framework "can be studied and
ported".

## 4. CPU or GPU for the first version

**Decision: CPU, no GPU, in v1.**

Mana's measured numbers (the same ones in performance.md): for DeepSeek-chan,
about 50 ms per frame drawing on the CPU with Skia, about 14 ms with GPU-backed
Skia (`M:AvatarRenderWorker.cs`, header comment). That model is the heaviest I
have: 123 masked meshes (`M:CubismRenderer.cs`, comment in `Draw`) and 8192 px
atlases. Reasons to still start on the CPU:

- **ADR 0002 / 0003.** The engine hands back a finished premultiplied BGRA
  `Frame`, and opens no GPU device. ADR 0003 already says "Live2D may well stay
  on the CPU, as Mana's launcher shows it can". A GPU path means a device, a
  driver working set and a host target API that doesn't exist yet
  (architecture.md: "added with the first format that needs one").
- **ADR 0004.** Frames are produced on demand. A talking avatar animates
  continuously, an idle one barely: at 50 ms a frame the worst case is 20 fps
  while she is speaking, and zero cost while nothing moves. 20 fps with physics
  and blinks is acceptable for a first version; if it isn't, that's measured,
  not guessed.
- **The 50 ms is Skia's software path, not a prediction for mine.** Skia
  pays for a layer per mask group. A rasterizer written for this one job could
  be faster or slower; **unverified** until I benchmark it on the same model.

The gate: when the Live2D avatar exists, I'll benchmark my CPU rasterizer on
the heaviest model and write the numbers into performance.md. If it can't hold
about 30 ms a frame on that model, a GPU path (its own crate, per
architecture.md) gets an issue.

What each route needs:

| Option | Needed | Licence |
|---|---|---|
| Own CPU triangle rasterizer (chosen) | Textured triangles, bilinear plus mips, three blend modes, tint, mask layer, premultiplied BGRA. A few hundred lines. | Mine, MIT OR Apache-2.0, no new dependency |
| `tiny-skia` 0.12 | Draws paths and pattern fills, masks, premultiplied RGBA. I don't believe it has a textured-mesh call, so it would mean one affine-pattern path per triangle. **Unverified**, and the cost is unknown. | BSD-3-Clause (crates.io, 2026-12-04) |
| `wgpu` 30 | A device, a render target the host can take, readback or shared texture, shaders for masks and blend modes. | MIT OR Apache-2.0 (crates.io: 30.0.2, Rust 1.87) |

The rasterizer consumes the checked, copied-out drawable data from section 2,
so its tests run on hand-made meshes with no Core present.

## 5. Expandable Application request to Live2D

What Live2D says, so the draft is honest:

- Any work that "uses and generates any indefinite number of models by adding
  or combining files or data (e.g. avatars)" is an Expandable Application
  (`[PSL]` 1.5; `[EXP]`).
- It needs review and approval plus a special Publication License Agreement
  **before release**, and this applies to General Users and Small-Scale
  Enterprises too, who are otherwise exempt (`[EXP]`; `[PSL]` 2.2 says the
  exemption "is not applicable" to Expandable Applications). The Proprietary
  licence also says approval is at Live2D's sole discretion (2.1).
- `[EXP]` says as a general rule "fully free of charge is not eligible for
  approval", with a line that fully free ones "may" be approved in some cases
  under conditions that are separately specified. Other conditions listed
  there: revenue share reporting, the Expandable Application logo and Showcase
  listing, and a required statement in the EULA for streaming applications.
  Fee table on the same page: General Users and Small-Scale Enterprises
  (sales under ¥10 million) pay no initial or annual fee, but a revenue share
  of ¥300 per sale or 20 percent, whichever is higher.
- The request is a form on that page; I haven't submitted anything.

Open questions this raises, which I can't answer from the public pages:

1. **Who is the applicant and what is the Derivative Work?** `[PSL]` defines a
   Derivative Work as anything "developed through using all or any part of" Core.
   Sylphira is a free library that never contains Core; the apps that load a
   user's Core and model (Mana, or anyone else) are what end users run. Do I
   apply for the library, for each app, or both? Mana already loads
   user-supplied models, so the same question applies to it today.
2. **Is bring-your-own-Core acceptable?** `[PSL]` 6.2 forbids bundling Core with
   a Derivative Work, and 3.1 limits who may install the Software. The user
   downloads Core and accepts the licence themselves, but does Live2D regard
   the user as the licensee and the app as covered?
3. **Can a free, open-source engine be approved at all**, given the "generally
   not eligible" wording?

### DRAFT: not sent

> **DRAFT. NOT SENT. Fill the brackets, re-read the current form and terms, and
> only then submit through Live2D's own request form (linked from
> <https://www.live2d.com/en/sdk/license/expandable/>).**
>
> Subject: Expandable Application review: Sylphira, an open-source avatar engine
>
> Hello,
>
> I'd like to ask for review of an application that falls under "Expandable
> Applications" before I release anything.
>
> **What it is.** Sylphira is a small Rust library that shows an animated
> avatar in whatever format the user has, from a single PNG up to Live2D
> (`.moc3`). It is a library for desktop apps, such as my own companion app
> Mana. The Live2D part is not built yet; I'm asking first so I design it to
> fit your terms. Publisher: [my name / Mashiron Labs], [country], estimated
> annual sales: [amount, under ¥10 million?].
>
> **What it does with Cubism Core.** Sylphira never contains, ships,
> downloads or redistributes Cubism Core or any other Live2D code. Each user
> downloads Cubism SDK for Native themselves from your site and accepts your
> licence. The application points Sylphira at that file; Sylphira checks the
> Core version and the model with `csmHasMocConsistency` before use, and
> refuses older versions. Users load their own models, so I understand this is
> an Expandable Application.
>
> **Status.** Source code is public under MIT OR Apache-2.0 [once published; it
> is private today]. There is no revenue model: it's free and I don't intend
> to charge. I understand that makes approval uncertain, and I'd like to know
> what conditions would apply to a free, non-commercial, open-source project.
>
> **Questions.**
> 1. Should the library, the apps using it, or both be covered by the request?
> 2. Is the bring-your-own-Core design above acceptable?
> 3. What do I need to display (logo, Showcase listing, EULA statement)?
> 4. May I port the logic of motion, expression and physics from your
>    published file format descriptions into my own code under MIT OR
>    Apache-2.0, without using Framework source?
>
> Thank you,
> [name] <[contact email]>

## 6. Proposed follow-up issues (not opened)

Titles and one line each. Mine to open, in this order.

1. **`sylphira-live2d` crate with the Cubism Core loader (`libloading`, version gate, checked symbols)**:
   the 35 symbols, 4.2.03 gate, header validation, restricted DLL search.
2. **Safe Moc and Model wrappers with aligned buffers**: the section 1
   ownership design, and consistency check on every load.
3. **Fake Core for tests**: a tiny test library exporting the 35 symbols, so
   loader and wrapper tests run with no Live2D file in the repo; real-Core
   tests only when I point an environment variable at mine.
4. **Model folder validation**: size caps, path scoping, PNG header checks,
   index and count checks (section 2).
5. **`model3.json`, `motion3.json`, `exp3.json`, `pose3.json` parsers from the
   published specs**: clean-room, with fuzz targets (extends #9).
6. **CPU mesh rasterizer**: textured triangles, mips, blend modes, tint, in
   the crate.
7. **Clipping masks and render order** on that rasterizer.
8. **Live2D avatar implementing `Avatar`**: parameters, blink, mouth mapping,
   motion player, expressions, and the `next_frame_due` method ADR 0004
   anticipates.
9. **Physics decision**: ask Live2D (section 5, question 4), then clean-room
   or skip.
10. **Live2D benchmark on the heaviest model**: CPU numbers into performance.md
    and the CPU/GPU gate from section 4.
11. **moc 5.0 and offscreen support**: when Core reports it and I have a model.
12. **Core isolation in a helper process**: only if the in-process risk in
    section 2 stops being acceptable.
13. **Fix `docs/compatibility.md` Framework wording after Live2D answers**
    (small).

Not an issue, a to-do for me: submit the section 5 request after I've edited
it, and do it before any public release that loads `.moc3`.
