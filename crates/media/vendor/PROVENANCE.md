# libmpv2 7.0.1 local fixes

Source: https://crates.io/crates/libmpv2/7.0.1
Upstream: https://github.com/kohsine/libmpv-rs at `4ee741cac482f4b5db0dfa388dc3d9f65800c9cc`.
Original `.crate` SHA-256: `f5e0af058d13863e58383df4a2b4f5242815afada24506cba24ea049683b9c80`.
License: LGPL-2.1; original LICENSE, README, build script and source retained.
`libmpv2-sys = 4.0.1` remains a registry dependency locked in the workspace.
The local manifest omits upstream development-only dependencies/workspace and pins sys.

Local changes, limited to the media integration's ownership and rendering path:

- Primary/client ownership is explicit. A shared handle count ensures only the last handle joins shutdown, including root-before-child destruction; callback data is retained by that shared core owner. Wakeup callback data remains alive until handle destruction. Initializer errors destroy the acquired handle. Client names are temporary CStrings; null client allocation is checked.
- `register_owned_protocol` stores callback data in the shared core owner until the final handle synchronously terminates. Stream open allocates a cookie only after a successful callback, so an open panic leaves no uninitialized allocation. Open userdata is Mutex-protected across concurrent stream opens; poison is contained by the existing panic boundary. Existing read/seek/size/close panic boundaries remain.
- `create_owned_render_context` constructs directly from the native handle and an Arc of its Mpv. Its boxed GL resolver userdata and the Arc outlive native render-context destruction.
- FBO uses the four-int C ABI (internal_format=0). Render arrays remain Vec-owned with their real allocation layout. Failed render construction does not drop a null context. GL resolver panic becomes a null address. Render callback storage is freed after context destruction.
- Async command/property methods expose the official render-thread-safe API. Rendering requires PRESENT metadata and disables target-time blocking; frame_target_time lets media defer presentation using mpv's clock, and report_swap follows the host's actual present.

Evidence and commands: `.cache/rewrite/p2-media-mpv/`. These are local patches, not upstream fixes or a general audit of every libmpv2 API. Tests exercise the media-used API surface, FBO layout, primary/secondary lifetime, and stream panic containment. The unused upstream borrowed Protocol API still requires caller-managed lifetime and is not used by media.

Fixed-engine timing discrepancy: mpv 0.41.0 render.h describes target_time in microseconds, but [vo_libmpv.c](https://github.com/mpv-player/mpv/blob/v0.41.0/video/out/vo_libmpv.c#L440) returns vo_frame.pts directly and [vo.h](https://github.com/mpv-player/mpv/blob/v0.41.0/video/out/vo.h#L214) defines that value in nanoseconds. media checks the fixed engine version and compares get_time_ns; the real 10fps fixture produced three playing frames in 350ms after this correction. This does not establish perceptual A/V synchronization.

The media shutdown worker owns the final Arc and performs final native termination off the rendering thread. Rendering-context destruction remains on the host GL thread. Fixed mpv client.h explicitly marks each added async operation safe on rendering threads (lines 984, 1100, 1162).
