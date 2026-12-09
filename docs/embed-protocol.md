# Embedding Sylphira

`sylphira-embed` is the local renderer for desktop apps. Start the executable
with no arguments and connect standard input and output to pipes. Each child
holds one avatar and opens no window. Send one request, consume the complete
reply, then send the next request. Close the child when its view is unmounted
or the avatar changes. The process also exits on end of input. The host should
apply its own spawn limits and request deadlines and terminate a stuck child.

## Protocol v1

Every request starts with a four-byte little-endian unsigned integer containing
the JSON byte count, followed by UTF-8 JSON (1 through 8192 bytes). Each response
starts with the same length-prefixed JSON header, followed by exactly the number
of bytes in its `bytes` field. Standard output carries this protocol exclusively.

| Request | Purpose |
| --- | --- |
| `{"type":"hello","version":1}` | First request. Returns `formats` containing `sprite` and `live2d`. |
| `{"type":"open","version":1,"format":"live2d","modelPath":"/local/avatar/avatar.model3.json","width":240,"height":320}` | Loads the local avatar and returns its first frame. Width and height are each 1 through 640. Live2D uses model canvas layout. Sprites are fitted into the requested dimensions. |
| `{"type":"update","state":"talking","open":0.65,"form":0.1}` | Applies state and lip sync. Omitted fields keep their value. An empty update advances timed animation. Render work and frame delivery are limited to at most one update per 50 ms. Timing uses the child process clock. |
| `{"type":"close"}` | Acknowledges the request and exits. |

Successful headers contain `version:1`, `ok:true`, and `bytes`.
A nonempty frame also includes `width` and `height`; pixel bytes are
top-to-bottom, tightly packed premultiplied BGRA with a four-byte pixel stride.
If a host displays straight-alpha RGBA, it must swap red and blue and unpremultiply.
`bytes:0` carries no pixels; keep the last displayed frame. When `nextFrameMs`
is present, wait at least that many milliseconds before polling again for an
animation or a pending change. With no `nextFrameMs`, wait for a new input signal.
Failed requests return `version:1`, `ok:false`, `bytes:0`, and a stable
`error` code without a local path. An invalid length or truncated packet closes
the connection.

The host supplies absolute local paths to approved model assets. For `sprite`,
pass a PNG or a Sylphira sprite directory containing `idle.png`. For `live2d`,
pass a `.model3.json` manifest. The native host may set
`SYLPHIRA_CUBISM_CORE_PATH` when launching the child to a trusted Cubism Core
library installed separately. A request's optional `cubismCorePath` must resolve
to that same configured path. Core executes native code and parses the MOC3
within the child process. Import approval and trust for SDK binaries and model
assets belong to the native host.

Build the sidecar using `cargo build --locked --release -p sylphira-embed` for
the same operating system and architecture as the host. Package the resulting
executable with the host and spawn that specific installed binary. Cubism Core
and models are supplied separately. Review the [Cubism licensing terms](compatibility.md#live2d-licensing-in-short)
before distributing an application that loads user-supplied Live2D models.

To smoke-test a local SDK and model, set `SYLPHIRA_CUBISM_CORE_PATH` and
`SYLPHIRA_TEST_LIVE2D_MODEL` to their absolute paths and run:

```sh
cargo test --locked -p sylphira-embed --test protocol renders_user_supplied_live2d_model_through_stdio -- --ignored
```
