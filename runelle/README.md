# Sylphira (Runelle 1.2 Rewrite)

Standalone native Runelle `1.2` + portable C11 rewrite of the Sylphira avatar
renderer, Embed Protocol v1 stdio sidecar (`sylphira-embed` drop-in), exact
`sylphira.h` C ABI static library (`libsylphira.a`), standalone desktop/OBS
presenter (`sylphira host`), and `@gpu` MToon shader module (`src/gpu_mtoon.runelle`).

> **Note:** Built cleanly on branch `draft/runelle-1.1-rewrite` strictly inside
> `runelle/`. No existing Rust, C, docs, or lock files on `main` were modified.

## Architecture

| Layer | File | Responsibility |
| --- | --- | --- |
| Build & Manifest | [`build.sh`](build.sh), [`runelle.pkg`](runelle.pkg) | Single-pass module concatenation (`rc4opt_3`, `rc4-win64`, `rc4-arm64`), links `gui.runelle`/`runtime-stage4-gui.c` and `gpu.runelle`/`runtime-stage4-cuda.c`, `--check`, `--test`, `--cross-check` (4/4), `--ffi-test` (`target/libsylphira.a`), `--gpu-check` (PTX `sm_80`/`sm_120` + SPIR-V `spirv-val`) |
| C11 Host Bridge & C ABI | [`runtime/sylphira_host_bridge.c`](runtime/sylphira_host_bridge.c), [`tests/ffi_smoke.c`](tests/ffi_smoke.c) | Binary stdin/stdout frame I/O, monotonic clock, canonical local paths & FS ops, non-blocking UDP receiver, zero-dep RFC 2083 PNG + **APNG** (`acTL`/`fcTL`/`fdAT`) + **GIF87a/89a** (LZW, GCE transparency/delays, disposal 0..3, interlacing) + **WebP VP8L** (lossless, rejects lossy VP8) decoders, IEEE-754 float/Mat4/Quat/Verlet math, MToon premultiplied-BGRA software rasterizer, Live2D 2D layered mesh renderer, opt-in `SYLPHIRA_CUBISM_CORE_PATH`-gated `dlopen`/`LoadLibraryA` probe (`csmGetVersion`/`csmGetLatestMocVersion`), and `-DSYLPHIRA_FFI_STANDALONE` export block implementing verbatim `sylphira.h` (`target/libsylphira.a`, zero `main`, zero `r4_*`) |
| Utilities & JSON | [`src/util.runelle`](src/util.runelle), [`src/json_raw.runelle`](src/json_raw.runelle) | C11 bridge `extern fn` declarations, zero-leak string/buffer/byte helpers, zero-dep RFC 8259 JSON parser/DOM |
| Audio & State | [`src/lipsync.runelle`](src/lipsync.runelle), [`src/avatar.runelle`](src/avatar.runelle) | `LipSync` PCM RMS & FFT formant viseme estimator (`aa`/`ih`/`ou`/`ee`/`oh`) on `audio_dsp.runelle`; exact 12 `AvatarState` values, priority/hold `Arbiter`, single-image (PNG/APNG/GIF/WebP VP8L) & multi-state sprite loader with `full`/`waist`/`bust` framing, wall-clock animation playback & `nextFrameMs` |
| VRM 3D Pipeline | [`src/springbone.runelle`](src/springbone.runelle), [`src/mtoon.runelle`](src/mtoon.runelle), [`src/vrm.runelle`](src/vrm.runelle) | Binary GLB (`glTF` magic `0x46546C67`) VRM 0.x & 1.0 parser, humanoid bone roles, morph targets & expression overrides, MToon material descriptor parsing, Verlet SpringBone & sphere collider solver, `extremeLimits` caps |
| GPU MToon Shaders | [`src/gpu_mtoon.runelle`](src/gpu_mtoon.runelle) | Standalone Runelle `1.2` `@gpu` kernel module (`syl_mtoon_shade`, `syl_outline_extrude`) compiling to PTX `sm_80`/`sm_120` and validated SPIR-V 1.0 |
| Live2D Pipeline | [`src/live2d.runelle`](src/live2d.runelle) | `.model3.json` & `.vtube.json` loader, strict `SYLPHIRA_CUBISM_CORE_PATH` vs `cubismCorePath` contract enforcement, opt-in dynamic `syl_cubism_probe` (`csmGetVersion`/`csmGetLatestMocVersion`), safe layered 2D renderer fallback |
| Tracking | [`src/tracking.runelle`](src/tracking.runelle) | VMC/OSC binary message/`#bundle` parser, iFacialMocap UDP text parser, and JSON UDP tracking parser |
| Protocol, Presenter & CLI | [`src/embed.runelle`](src/embed.runelle), [`src/host.runelle`](src/host.runelle), [`src/main.runelle`](src/main.runelle) | Exact Embed Protocol v1 sidecar (stdio BGRA or optional zero-copy `shmName` `R4SH` BGRA8), standalone `sylphira host` desktop/OBS presenter (`gui.runelle` + UDP tracking + chroma key + cursor follow + opt-in `r4_cuda_ipc_export` probe), and headless CLI |

## Usage

### Build, Check, Test, FFI, GPU & Cross-Compile

```sh
cd runelle
./build.sh --check          # runelle check (13 files) + runelle-pkg resolve
./build.sh                  # builds target/sylphira (263,936 bytes)
./build.sh --test           # builds & runs target/sylphira_unit_test
./build.sh --cross-check    # linux-x64, win64, linux-arm64, darwin-arm64
./build.sh --ffi-test       # builds target/libsylphira.a (46,662 bytes) & runs tests/ffi_smoke.c
./build.sh --gpu-check      # runellec-ptx (sm_80, sm_120) + runellec-spirv + spirv-val
node --test --test-timeout=30000 tests/embed_e2e.test.mjs
node tests/bench.mjs
```

### Exact `sylphira.h` C ABI Static Library (`target/libsylphira.a`)

Exports the 8 verbatim C ABI symbols from `crates/sylphira-ffi/include/sylphira.h`
with zero `main` and zero `r4_*` references:
`sylphira_last_error`, `sylphira_static_open` (PNG/APNG/GIF/WebP VP8L),
`sylphira_sprite_open` (`idle.png`, `talking.png`, `<state>.png`, `<state>-talking.png`),
`sylphira_free`, `sylphira_capabilities` (`SYLPHIRA_CAP_STATES` | `SYLPHIRA_CAP_LIP_SYNC`),
`sylphira_set_state` (`0..11`, redraw `1`/`0`, `SYLPHIRA_ERR_STATE`),
`sylphira_set_lip_sync` (clamping out-of-range/NaN/Inf), and `sylphira_frame`
(premultiplied BGRA, `stride = width * 4`).

### Standalone Desktop / OBS Presenter (`sylphira host`)

```sh
./target/sylphira host \
  [--model FILE] [--sprite PATH] \
  [--transparent] [--borderless] [--always-on-top] \
  [--chroma-key R,G,B] [--size WxH] \
  [--vmc-udp PORT] [--ifacialmocap-udp PORT] [--json-udp PORT] \
  [--follow-cursor] [--cuda-ipc] \
  [--headless-frames N] [--out-ppm FILE]
```

Drives real headless frames via `GUI_FLAG_HEADLESS` + `r4_gui_set_pixel` +
`r4_gui_save_ppm` and validates non-zero `r4_gui_frame_hash`. `--cuda-ipc` probes
`r4_cuda_ipc_export` for optional VRAM frame handoff and returns `-1` cleanly on
CPU-only hosts.

### Embed Protocol v1 Sidecar (No Arguments)

```sh
./target/sylphira
```

Supports `hello` -> `open` (`sprite` | `live2d` | `vrm`, optional `framing`,
`extremeLimits`, `shmName`) -> `update` (`state`, `open`, `form`) -> `close`.
Animated GIF89a/APNG sprites advance by wall clock and emit `nextFrameMs > 0`;
static 1-frame PNG/WebP VP8L images omit `nextFrameMs`.

## Verification Matrix

| Check | Result | Notes |
| --- | --- | --- |
| `./build.sh --check` | PASS | All 13 `.runelle` files + `runelle-pkg resolve` clean |
| `./build.sh` | PASS | `target/sylphira` = `263,936` bytes (`257.8 KiB`), C11 `-std=c11 -O2 -Wall -Wextra -Werror` |
| `./build.sh --test` | PASS | Arbiter, LipSync, VRM GLB, SpringBone, sprite framing, Live2D, tracking, 1,200-iter zero-leak loop (`syl_live_allocs() == 0`), CUDA IPC probe (`-1` safe on CPU-only host), headless GUI non-zero frame hash |
| `./build.sh --cross-check` | PASS (4/4) | `linux-x64` (`157K`), `win64` (`252K`), `linux-arm64` (`271K`), `darwin-arm64` (`236K`) |
| `./build.sh --ffi-test` | PASS | `target/libsylphira.a` = `46,662` bytes (`45.6 KiB`), zero `main`, zero `r4_*`, `tests/ffi_smoke.c` PASS |
| `./build.sh --gpu-check` | PASS | `src/gpu_mtoon.runelle` -> `sm_80` PTX (`19K`), `sm_120` PTX (`19K`), SPIR-V (`37K`) validated via `spirv-val` |
| `node --test tests/embed_e2e.test.mjs` | PASS (7/7) | Static/multi-state sprite, VRM GLB + `--dump-sequence`, Live2D manifest + error safety, `/dev/shm` `shm_ring` byte-exact delivery + 7-trial paired latency, animated GIF89a + APNG + WebP VP8L + lossy VP8 rejection, `sylphira host` chroma-key/GIF headless PPM output, real `dlopen`/`dlsym` Cubism Core probe (`liblive2dcubismcore.so`) |

## 7-Trial Benchmark

Measured with `node tests/bench.mjs` (`7` trials, Linux x64 VM, pure-CPU MToon
software rasterizer):

| Metric | Median | Notes / Samples |
| --- | ---: | --- |
| Native binary size | `263,936` bytes | `257.8 KiB` (`target/sylphira`, incl. GUI + CUDA runtimes + animated decoders) |
| Standalone C ABI archive | `46,662` bytes | `45.6 KiB` (`target/libsylphira.a`) |
| Cold `hello` handshake | `3.94 ms` | `[10.86, 6.82, 3.76, 3.9, 3.94, 3.78, 4.02]` |
| Sprite `update` round-trip (`128×128`, stdio) | `1.26 ms` | `[1.42, 1.26, 1.07, 1.28, 1.19, 1.1, 1.26]` |
| VRM `640×640` (600 frames) | `127.4 FPS` | `7.848 ms` mean, `8.753 ms` p95, `4,816 KiB` max RSS |
| VRM `1920×1080` (600 frames) | `45.2 FPS` | `22.09 ms` mean, `24.291 ms` p95, `17,816 KiB` max RSS |

### Paired `shm_ring` Update Latency (7 Trials, `640×640` Sprite, `1,638,400 B` BGRA)

Measured in `node --test tests/embed_e2e.test.mjs` against a real POSIX `/dev/shm` `R4SH` segment:

| Transport | Median Latency | Speedup vs `shm_ring` |
| --- | ---: | ---: |
| `stdio` binary BGRA | `22.86 ms` | `1.75×` slower |
| **`shm_ring` BGRA (`shm_write_bgra`)** | **`13.10 ms`** | baseline |
