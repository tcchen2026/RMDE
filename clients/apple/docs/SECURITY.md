# Security and deployment boundaries

- Unknown SSH host keys stop before user authentication. The UI displays SHA-256 and requires explicit confirmation against a separately obtained fingerprint. Changed pins fail closed; no "accept every key" callback exists.
- Pins are scoped to host/port and kept in Keychain. Private keys are imported through the system picker and only persisted with explicit opt-in. Password and passphrase are not persisted. Swift Strings/Data cannot promise deterministic secure erasure; this is not a hardware-token client.
- No SSH agent, port forwarding, X forwarding, terminal allocation, keyboard-interactive/MFA, host certificates, OpenSSH config parsing or ProxyJump is implemented. These are feature boundaries, not reasons to weaken a server's policy.
- Remote exec accepts an absolute executable path, quotes it, and appends only `serve-stdio`. It does not execute arbitrary UI-provided shell argument fragments. Default is a subsystem.
- RDH frame, dimensions, epochs, cache, clipboard and decompression sizes are bounded. Scene validation precedes mutation. Cache exhaustion or unknown XOR bases fail the attachment; they are not repaired by ignoring errors.
- The protocol cache limit is NOT a total CPU/GPU/RSS limit. GPU allocation failure disconnects. Canonical storage, shared staging buffers, private textures, drawables, SSH and framework state all consume memory.
- Host diagnostics are drained but not persistently displayed by default. Test logs include temporary paths and public fingerprints, not private key bytes. Test keys are created in a temporary directory and removed.
- Losing input focus releases tracked keys/buttons. Cancellation closes the attachment; the existing server additionally releases old controller input on takeover. iOS background does not attempt unsupported continuous execution.
- Clipboard access is explicit; no clipboard polling. Paste replaces the remote text selection and is not an IME implementation. Remote clipboard text is limited to 64KiB.
- One I/O worker owns libssh2; application queues never invoke session methods concurrently. DNS resolution is currently blocking on that worker: OS resolver delays are not fully controlled by the connect timeout. A future NWConnection/resolver integration should preserve libssh2's ownership rules rather than split calls across queues.

## Dependency release gate

Linux tests used system libssh2 1.11.1 and its installed crypto backend. This is a compatibility observation, NOT a vulnerability-free endorsement. The builder takes local verified sources and does not ship a frozen crypto binary. Before release, review official advisories/current supported patches, verify source signatures/digests, record build provenance, and audit static licenses.

The provided privacy manifest covers project use of UserDefaults (CA92.1) and system uptime timing (35F9.1). It is NOT a completed App Store/privacy/dependency API audit. Inspect compiled third-party code and signing/export-compliance requirements before distribution. Release signing identities, provisioning profiles and encryption-export declarations are not included.

## Exact build/validation scope

Apple source syntax and generated project structure were checked without an Apple SDK. No Keychain/UIKit/AppKit/Metal runtime behavior, macOS sandbox networking, Apple crypto archive or production SSH server configuration was executed in this environment. Follow APPLE_ACCEPTANCE.md. Do not distribute a build as production-ready before those gates pass.
