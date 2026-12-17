# Working on RMDE

- Use **RMDE** in product text. Write code, comments, documentation and commits in English. Use the user's language in conversation.
- Start with [Development](docs/development.md#continuing-work) and read `tmp/HANDOFF.md` if present for local paths and checks. See [Guide](docs/guide.md) and [Release](docs/release.md).
- Before a cross-component change, read [Host](server/docs/HOST.md), [Wire protocol](server/docs/WINDOW_PROTOCOL.md) and [Desktop client](clients/desktop/docs/ARCHITECTURE.md).
- The active clients are Rust in `clients/desktop/`, including AppKit and Metal. The macOS app hosts independent sessions in one process. The earlier Swift client is paused. Python is for tests and build tools. Keep one client/server generation. Increase protocol 1 only for incompatible changes.
- Keep `windows-v1` as the only production render mode. Improve it in place. The `windows-v2` design and its continuous Zstandard stream are archived experiments.

## Trust and ownership

- Treat the server as untrusted. The client must obtain explicit user confirmation for every server-requested effect on the local system, including file writes, launching programs and opening URLs. A server dialog cannot consent for the user.
- Only the client chooses local paths. Downloads require native Save As. Uploads require a client preview of the copied files and destination before file reads. Bind consent to one request and session. Cancel, disconnect and takeover revoke it.
- Enabled clipboard sharing covers plain text only. Remote copies update the client immediately. A local copy advertises availability and supplies text on a remote paste request. Never send file lists as text.
- Validate a new attachment before replacing a viewer. Preserve applications on disconnect. Never automatically reconnect after takeover.
- Preserve per-window delta bases and decode order. Release source buffers after the last read. Keep protocol stdout clean and drain SSH stderr.

## Verification

- Run `make build`, then the applicable checks in [Development](docs/development.md#tests). Full host tests require an isolated account and its lock. Never run a test desktop as the developer or attach to a live user's session.
- Use `tmp/` for scratch. Keep build output, test state, fonts and secrets out of Git. Preserve licenses and notices.
- Record behavior changes and the checks actually run. Distinguish cross-builds and Wine tests from native testing. Publish only on explicit instruction.
