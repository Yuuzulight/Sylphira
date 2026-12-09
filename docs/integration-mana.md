# Using Sylphira from Mana

Mana starts the [`sylphira-embed`](embed-protocol.md) executable when it displays
a VRM, Live2D, or sprite avatar in chat or the companion. Sylphira opens the model and
returns transparent frames for Mana to display. Each view owns its renderer
process.

## Building the renderer

Pin Sylphira to a commit. On each target platform, run
`cargo build --locked --release -p sylphira-embed` from that checkout. Pass the
resulting `target/release/sylphira-embed` (`sylphira-embed.exe` on Windows) to
Mana's build as `MANA_SYLPHIRA_BINARY`, with its SHA-256 as
`MANA_SYLPHIRA_SHA256`. Use the same operating system and architecture as Mana.

For Live2D, Mana supplies the absolute path to a trusted Cubism Core through
`SYLPHIRA_CUBISM_CORE_PATH` when starting the renderer. The user selects a local
`.model3.json` manifest with its model assets. For VRM (`format: "vrm"`), no
external native runtime is needed—pass the local `.vrm` file path directly
without `cubismCorePath`. Keep any Cubism Core and model assets separate from
the renderer executable.

`sylphira-embed` renders Live2D and VRM via headless `wgpu` GPU acceleration when
an adapter is available, falling back seamlessly to CPU rendering when no GPU is
present or when `SYLPHIRA_EMBED_BACKEND=cpu` is set.

## Playback

| Mana input | Sylphira request |
| --- | --- |
| Avatar selection | `open` with `modelPath`, optional `framing` (`"full"`, `"waist"`, or `"bust"`), and optional `extremeLimits` |
| Companion state | `update` with `state` |
| Lip sync | `update` with the `open` and `form` values |
| Animation timer | Empty `update` after the suggested `nextFrameMs` delay (33 ms cadence) |
| View closes or avatar changes | `close` |

On a frame response, convert Sylphira's premultiplied BGRA to the display
surface's pixel format. A zero-byte frame response keeps the previous frame.

The older native launcher can still use `sylphira-ffi` through the C header in
`crates/sylphira-ffi/include/sylphira.h` for sprites.
