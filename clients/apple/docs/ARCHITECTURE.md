# Architecture and invariants

## Execution lanes

1. One `RDSSH` serial worker owns every libssh2 session/channel call. It waits in `poll` on the TCP socket plus a wake socket, follows `libssh2_session_block_directions` after EAGAIN, and drains stdout/stderr separately. No periodic 10 ms read polling. The RDH heartbeat is 10 seconds to satisfy the existing server's idle controller timeout.
2. One protocol queue decodes RDH1 and updates canonical windows. The I/O worker synchronously invokes it, bounding the number of outstanding network deliveries rather than building an unbounded DispatchQueue backlog.
3. The main actor owns SwiftUI/MTKView and Metal resource state. A coalesced main wake requests drawing only after data/geometry/lifecycle changes. Maximum redraw cadence is 30 Hz (15 under low power); this does not manufacture source frames above server cadence.
4. One Metal command queue executes staged blits before draws. GPU completions return ownership of staging slots. No CPU `waitUntilCompleted` in the rendering hot path.

## Canonical storage is not presentation

`SceneStore` owns exact RGB332 or interleaved RGB332+A8 bytes. It validates the full scene snapshot, epochs, edge-cell dimensions and capacity before applying changes. The renderer cannot mutate these arrays. Every accepted XOR executes in media-sequence order, even when multiple updates will be represented by one GPU upload.

A set of dirty cell identifiers stores GPU work. It coalesces 1,000 updates to the same cell into one latest upload, not 1,000 decoded frames. `drain` copies only latest changed cells; it does not copy a full framebuffer or snapshot every window on every update.

SCENE moves preserve canonical contents. Epoch changes remove the old base. First XOR without a base, mismatched epochs and unexpected media sequences terminate the attachment rather than continuing from corrupted state. The cache is never silently evicted; a reconnect renegotiates it.

APPLIED is emitted after successful decode into bounded canonical storage. It is NOT proof that a drawable was presented. This preserves the server's flow-control contract while allowing GPU upload coalescing. Background disconnects the attachment instead of pretending to keep an unseen renderer current indefinitely.

## Metal resources

- Window pixels: private `rg8Uint` (R=RGB332, G=A8; opaque windows upload A=255).
- Validity: private `r8Uint`, one texel per 64x32 wire cell. Newly created windows initialize it to zero. The shader shows an opaque gray placeholder until a cell has been uploaded, without reading uninitialized pixel texels.
- Output: `bgra8Unorm`, not sRGB. RGB332 expansion uses the same integer divisions as the server. Premultiplied RGB is clamped to A, then source-over blending occurs in byte-domain normalized color. GPU blend rounding still needs device comparison; canonical XOR correctness does not depend on framebuffer rounding.
- Uploads: three reusable shared `MTLBuffer` slots; CPU writes only an idle slot. Rows/offsets use 256-byte alignment. Each staging slot is capped at 8 MiB. Resources use tracked hazards and an ordered command queue.
- A batch drains at most roughly 1 MiB of tight RG cell data. Geometry changes upload no window pixel data. A frame may still redraw the full drawable; this version does NOT implement persistent dirty-rectangle render targets.
- Known fully opaque covering rectangles permit skipping guaranteed-hidden draw calls. Partial occlusion is left to rendering; source-side culling remains the server's job.

The display uses a single native view with a letterboxed remote canvas, not one native OS window per remote surface. Pixel coordinates and input inverse transforms share the same fit calculation. Texture reads use nearest sampling. No fonts are rendered or redistributed by this client.

## Memory accounting

The negotiated cache uses the server's conservative `sum(width*height*(5+alpha))` rule, default 96 MiB. Actual canonical bytes are 1 or 2 per pixel, while private textures are 2 per pixel plus a validity map. CPU RG upload data, reusable staging buffers, drawables, SSH and OS resources are additional; the negotiated cache is not a process RSS hard cap.

For one 1920x1080 opaque window, canonical storage is 2,073,600 bytes and its RG texture is 4,147,200 bytes, before maps/alignment/driver overhead. No per-update 8.29 MB CPU BGRA expansion is required. The CPU reference compositor exists only in diagnostics/tests.

## SSH ownership and security

An EAGAIN write preserves the active allocation, pointer and remaining length. Only an unstarted queue tail with the same coalescing tag can be replaced. Key/button transitions are never deliberately discarded. The queue cap is 256 KiB plus at most one active RDH frame (<=128 KiB payload plus header).

Host key SHA-256 is checked before userauth. Unknown keys prompt explicit verification; changed keys fail. No PTY, compression, forwarding, SFTP, agent forwarding or automatic reconnection. There is one private SSH connection per attachment rather than multiplexing desktop and file transfer.

## Application boundaries

macOS uses AppKit input via Swift; iOS/iPadOS use UIKit via Swift. There are no Objective-C implementation files or bridging headers. `CLibSSH2` is a Clang module importing a third-party C library. Main app logic and protocol code are not split between Swift and Objective-C.

Mobile background cancels SSH, releases local held state and pauses rendering. Foreground permits rendering but does not reconnect, preserving last-login-wins. Text composition/paste is not a full remote IME protocol. No wheel command exists in the current server, so the UI exposes Page Up/Down rather than claiming unsupported smooth scrolling.
