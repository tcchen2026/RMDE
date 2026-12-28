# Working on RMDE

- Use **RMDE** in product text. Write code, comments, documentation and commits in English. Use the user's language in conversation.
- Start with [Development](docs/development.md#continuing-work) and read `tmp/HANDOFF.md` if present for local paths and checks. See [Guide](docs/guide.md) and [Release](docs/release.md).
- Before a cross-component change, read [Host](server/docs/HOST.md), [Wire protocol](server/docs/WINDOW_PROTOCOL.md) and [Desktop client](clients/desktop/docs/ARCHITECTURE.md).
- The active clients are Rust in `clients/desktop/`, including AppKit and Metal. The macOS app hosts independent sessions in one process. The earlier Swift client is paused. Python is for tests and build tools. Keep one client/server generation. Increase protocol 1 only for incompatible changes.
- Keep `windows-v1` as the only production render mode. Improve it in place. The `windows-v2` design and its continuous Zstandard stream are archived experiments.
- Bundle matching static Linux x64, ARMv6 hard-float and ARM64 servers in every desktop client. Detect the remote architecture before installation and transfer only the approved image.

## VP8 roadmap

- Use software VP8 as an optional `windows-v1` extension only for animation and video playback. Keep text and ordinary desktop updates on the existing lossless paths.
- Give the desktop client a VP8 toggle **enabled by default**. Explain that smoother animation and video use more server CPU and that users can turn VP8 off for office work.
- Offer VP8 in HELLO only when enabled and require confirmation in WELCOME. If disabled or unsupported, continue with `windows-v1` without running the VP8 encoder.
- RMDE may split video frames across packets. Removing RMDE framing and reassembling frames in decode order must yield a valid [RFC 6386](https://www.rfc-editor.org/rfc/rfc6386.html) VP8 video stream starting with a keyframe. Test the extracted stream with an independent, unmodified VP8 decoder, without transcoding or private decoding rules.
- Keep VP8 reference frames separate from per-window delta bases. Restore sharp pixels through the lossless path when motion stops.

## Trust and ownership

- Treat the server as untrusted. The client must obtain explicit user confirmation for every server-requested effect on the local system, including file writes, launching programs and opening URLs. A server dialog cannot consent for the user.
- Only the client chooses local paths. Downloads require native Save As. Uploads require a client preview of the copied files and destination before file reads. Bind consent to one request and session. Cancel, disconnect and takeover revoke it.
- Enabled clipboard sharing covers plain text only. Remote copies update the client immediately. A local copy advertises availability and supplies text on a remote paste request. Never send file lists as text.
- Validate a new attachment before replacing a viewer. Preserve applications on disconnect. Never automatically reconnect after takeover.
- Preserve per-window delta bases and decode order. Release source buffers after the last read. Keep protocol stdout clean and drain SSH stderr.

## Verification

- Keep one manual [Release workflow](.github/workflows/release.yml) for all three clients. Its macOS runner builds and verifies the universal Mac app. Skip local macOS cross-builds, Apple target checks and packaging on Linux.
- Run `make build`, then the applicable checks in [Development](docs/development.md#tests). Full host tests require an isolated account and its lock. Never run a test desktop as the developer or attach to a live user's session.
- Use `tmp/` for scratch. Keep build output, test state, fonts and secrets out of Git. Preserve licenses and notices.
- Record behavior changes and the checks actually run. Distinguish cross-builds and Wine tests from native testing. Publish only on explicit instruction.
