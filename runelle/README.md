# Sylphira (Runelle 1.1.0 Rewrite)

Standalone native Runelle `1.1.0` + portable C11 rewrite of the Sylphira avatar
renderer and Embed Protocol v1 stdio sidecar (`sylphira-embed` drop-in).

> **Note:** Built cleanly on branch `draft/runelle-1.1-rewrite` strictly inside
> `runelle/`. No existing Rust, C, docs, or lock files on `main` were modified.

## Architecture

| Layer | File | Responsibility |
| --- | --- | --- |
| Build & Manifest | [`build.sh`](build.sh), [`runelle.pkg`](runelle.pkg) | Single-pass module concatenation (`rc4opt_3`, `rc4-win64`, `rc4-arm64`), `--check`, `--test`, `--cross-check` across 4 targets |
| C11 Host Bridge | [`runtime/sylphira_host_bridge.c`](runtime/sylphira_host_bridge.c) | Binary stdin/stdout frame I/O (zero stray bytes), monotonic clock, canonical local path & FS ops, non-blocking UDP receiver, RFC 2083 PNG encoder/decoder (full RFC 1951 DEFLATE inflate: stored/fixed/dynamic Huffman), IEEE-754 float/Mat4/Quat/Verlet math, MToon premultiplied-BGRA software triangle rasterizer with Z-buffer & outline pass, Live2D 2D layered mesh renderer |
| Utilities & JSON | [`src/util.runelle`](src/util.runelle), [`src/json_raw.runelle`](src/json_raw.runelle) | C11 bridge `extern fn` declarations, zero-leak string/buffer/byte helpers, zero-dep RFC 8259 JSON parser/DOM |
| Audio & State | [`src/lipsync.runelle`](src/lipsync.runelle), [`src/avatar.runelle`](src/avatar.runelle) | `LipSync` PCM RMS & FFT formant viseme estimator (`aa`/`ih`/`ou`/`ee`/`oh`) built on Runelle stdlib `audio_dsp.runelle`; exact 12 `AvatarState` values, priority/hold `Arbiter`, single-PNG & multi-state PNGTuber sprite loader with `full`/`waist`/`bust` framing |
| VRM 3D Pipeline | [`src/springbone.runelle`](src/springbone.runelle), [`src/mtoon.runelle`](src/mtoon.runelle), [`src/vrm.runelle`](src/vrm.runelle) | Binary GLB (`glTF` magic `0x46546C67`) VRM 0.x & 1.0 parser, humanoid bone roles, morph targets & expression overrides (`isBinary`, `overrideBlink`/`overrideMouth`/`overrideLookAt`), MToon material descriptor parsing, Verlet SpringBone & sphere collider solver, `extremeLimits` caps |
| Live2D Pipeline | [`src/live2d.runelle`](src/live2d.runelle) | `.model3.json` & `.vtube.json` loader, strict `SYLPHIRA_CUBISM_CORE_PATH` vs `cubismCorePath` contract enforcement, parameter/blink/lip-sync player & safe 2D layered mesh rendering (does not `dlopen` arbitrary untrusted Core binaries) |
| Tracking | [`src/tracking.runelle`](src/tracking.runelle) | VMC/OSC binary message/`#bundle` parser, iFacialMocap UDP text parser, and JSON UDP tracking parser |
| Protocol & CLI | [`src/embed.runelle`](src/embed.runelle), [`src/main.runelle`](src/main.runelle) | Exact Embed Protocol v1 state machine (4-byte LE uint32 length prefix, `1..=8192` JSON cap, `1..=640` dimensions, `33 ms` pacing, `nextFrameMs`, premultiplied BGRA output, stable error codes without local path leaks) + headless CLI |

## Usage

### Build, Check, Test & Cross-Compile

```sh
cd runelle
./build.sh --check          # runelle check + runelle-pkg resolve
./build.sh                  # builds target/sylphira (176,368 bytes)
./build.sh --test           # builds & runs target/sylphira_unit_test
./build.sh --cross-check    # linux-x64, win64, linux-arm64, darwin-arm64
node --test --test-timeout=30000 tests/embed_e2e.test.mjs
node tests/bench.mjs
```

### Embed Protocol v1 Sidecar (No Arguments)

```sh
./target/sylphira
```

Speaks the exact binary length-prefixed JSON + premultiplied BGRA protocol
documented in [`../docs/embed-protocol.md`](../docs/embed-protocol.md):
`hello` -> `open` (`sprite` | `live2d` | `vrm`, optional `framing`: `"full"` |
`"waist"` | `"bust"`, optional `extremeLimits`) -> `update` (`state`, `open`,
`form`) -> `close` (or clean EOF exit `0`; invalid length or truncated packet
exits non-zero).

### Headless CLI Modes

```sh
./target/sylphira --headless-benchmark 600 --size 640x640 [--out-json FILE] [--model FILE]
./target/sylphira --dump-sequence DIR [--model FILE] [--size 320x320]
./target/sylphira --version
./target/sylphira --help
```

`--dump-sequence` writes 7 showcase pose PNGs (`01_neutral.png`, `02_idle.png`,
`03_excited.png`, `04_expression.png`, `05_blink.png`, `06_lipsync.png`,
`07_head_turn_physics.png`).

## Verification Matrix

| Check | Result | Notes |
| --- | --- | --- |
| `./build.sh --check` | PASS | All 12 `.runelle` files + `runelle-pkg resolve` clean |
| `./build.sh` | PASS | `target/sylphira` = `176,368` bytes (`172.2 KiB`), C11 `-std=c11 -O2 -Wall -Wextra -Werror` |
| `./build.sh --test` | PASS | `AvatarState`/Arbiter, `LipSync` RMS/FFT visemes, synthetic binary VRM GLB + MToon BGRA, Verlet SpringBone 120-step stability, sprite framing (`full`/`waist`/`bust`), Live2D `.vtube.json` + layered render, VMC/OSC + iFacialMocap + JSON UDP, 1,200-iteration zero-leak stress loop (`syl_live_allocs() == 0`) |
| `./build.sh --cross-check` | PASS (4/4) | `linux-x64` (`130K`), `win64` (`209K`), `linux-arm64` (`225K`), `darwin-arm64` (`195K`) |
| `node --test tests/embed_e2e.test.mjs` | PASS (3/3) | Static PNG + multi-state sprite dir + banded bust framing, binary VRM 1.0 GLB (`full`/`waist`/`bust` + update + `--dump-sequence` 7 PNGs), Live2D manifest + `cubismCorePath` error safety (no leaked paths) + oversized packet non-zero exit |

## 7-Trial Benchmark

Measured with `node tests/bench.mjs` (`7` trials, Linux x64 VM, pure-CPU MToon
software rasterizer with outlines & Verlet SpringBone solver):

| Metric | Median | Notes / Samples |
| --- | ---: | --- |
| Native binary size | `176,368` bytes | `172.2 KiB` (`target/sylphira`) |
| Cold `hello` handshake | `3.45 ms` | `[7.54, 4.16, 3.63, 3.36, 3.34, 3.34, 3.45]` |
| Sprite `update` round-trip (stdio) | `1.07 ms` | `[1.52, 1.33, 1.02, 1.09, 1.07, 1.02, 1.05]` |
| VRM `640×640` (600 frames) | `124.2 FPS` | `8.05 ms` mean, `9.182 ms` p95, `4,736 KiB` max RSS |
| VRM `1920×1080` (600 frames) | `41.7 FPS` | `23.969 ms` mean, `27.002 ms` p95, `17,736 KiB` max RSS |
