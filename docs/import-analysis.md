# Import analysis

**Historical.** This describes the imported handoff as it arrived. Since job
H1b (2026-10-27), the Python host, the shim and the experimental X11 server
are deleted; the host is `rdehost`, in Rust (`server/docs/HOST.md`), and the
Python decoder survives only as a test reference in `server/tests/reference/`.
Paths below such as `/tmp/rdhost-<uid>` and `server/session/` are the old
ones.

Analysis date: 2026-10-26. The original ZIPs and extracted reference trees were
verified before their source was migrated into this repository. At the user's
request, `import/` was removed after confirming that the working project is
self-contained. Archive hashes and the analysis are retained below; the original
archives and historical evidence files are no longer stored here.

## Provenance and integrity

| Archive | Files | Uncompressed bytes | Manifest verification |
| --- | ---: | ---: | --- |
| `rdhost_client_composition_handoff.zip` | 372 | 18,514,256 | All 370 listed files match |
| `rdhost_apple_client_handoff.zip` | 86 | 4,639,718 | All 84 listed files match |

The two manifest/checksum files in each bundle are excluded from its content
manifest. Archive SHA-256 values:

```text
18d7b8dff78c99293ec70ef3ad1e7c3da26df2341585c71d2b2f11ead8465d8d  rdhost_client_composition_handoff.zip
c153f9f057c167d2566843956dac2071c6256d4298ced0dfbecb2fc5126a97ef  rdhost_apple_client_handoff.zip
```

The Apple bundle records hashes for five server files in its
`results/summary.json`. All five match the supplied server: `session/wire.py`,
`session/scene_wire.py`, `session/windows.py`, `session/daemon.py`, and
`tests/session/libssh_transport.py`. These are matching protocol handoffs.

## What the bundles implement

The Linux runtime is a Python host and viewer with compiled C libraries for the
Wayland client ABI shim, pixel conversion, and composition. Native GTK3 demo
applications use the shim and shared memory. The private local IPC is not the
standard Wayland wire protocol. Rust files contain a partial experimental port;
they are not the implementation launched by `rdhost`.

The host owns the session, window placement, focus, input, visibility, and source
pixels. Its default `windows-v1` stream sends complete scene descriptions and
per-window raster updates. The receiving client performs desktop composition.
`desktop-v1` remains an explicit compatibility mode.

The Apple bundle contains a Swift package and macOS/iOS Xcode targets:

| Component | Responsibility |
| --- | --- |
| `RDCore` | RDH1 framing, bounded LZ4 decode, canonical window caches, input mapping |
| `RDSSH` | One libssh2 worker, host-key pinning, authentication, channel transport |
| `RDMetal` | Window textures, bounded staging buffers, event-driven rendering |
| `RDAppleUI` | SwiftUI connection flow, native input, Keychain, lifecycle |
| `rdwire` | Headless protocol replay and SSH diagnostics |

The Apple app uses a single canvas. Canonical RGB332 or RGB332+A8 bytes remain
independent of composited output. Every accepted XOR update must be decoded in
order; only presentation uploads may coalesce. Geometry changes preserve pixel
bases, while epoch changes reset them.

## Findings that affect project setup

1. **The SCENE entry is 21 bytes.** The server's `!IIiiHHB` struct and the Apple
   implementation agree. The server's original `WINDOW_PROTOCOL.md` incorrectly
   says 25 bytes. Correct the working documentation, keeping the wire unchanged.
2. **An attachment is not an independent desktop.** The production launcher owns
   one desktop per real Linux UID under `/tmp/rdhost-<uid>`. A valid new controller
   displaces the old one; disconnecting preserves applications. `stop` ends them.
   Configuration comes from the passwd home directory, so changing `HOME` does
   not isolate a test session.
3. **There are suitable local integration tests.** The window tests construct a
   `Desktop` in a temporary runtime directory and exercise actual SHM, GTK input,
   occlusion, alpha, takeover, and legacy negotiation. These are the appropriate
   initial regression tests. The separate SSH suites have broader lifecycle
   effects, including temporary account creation in the server's full suite.
4. **Apple binaries are not included.** The XCFramework builder requires macOS,
   full Xcode, and separately verified libssh2/OpenSSL source trees. The app's
   Metal, Keychain, UIKit/AppKit, signing, and energy behavior need Apple testing.
5. **Historical results must stay identifiable.** The host includes 220 files
   under `results/`, 12 prebuilt files under `build/`, and historical ZIP inputs.
   None of these are necessary source inputs for the initial Linux build.
   Apple test fixtures are required inputs and must be retained.
6. **Protocol and resource limits remain part of the design.** Media messages
   share ordered sequencing; APPLIED acknowledges canonical storage, not display
   scanout. Cache limits are not process RSS limits, and bandwidth budgets count
   application bytes, not encrypted SSH/IP traffic.

## Validation evidence versus current environment

The supplied reports describe earlier execution: 24 host window unit tests,
host SHM/GTK and encrypted libssh-fixture checks, and 33 Swift XCTest methods
including 1,024 generated LZ4 cases. The Apple reports explicitly exclude Apple
SDK builds and device execution. Those reports are historical evidence, not tests
run in this workspace.

This workspace is Linux x86-64. Its current PATH provides Python, a C compiler,
make, Cargo, and the OpenSSH client. Python can locate Pillow, NumPy, tkinter,
and cryptography. The GTK3, GLib, Wayland client, LZ4, libssh, and libssh2 runtime
libraries are discoverable. Swift and `xcodebuild` are unavailable in PATH, and
no graphical display is configured. A Linux source build and headless demo are
the initial executable baseline; an Apple build cannot be claimed here.

The initial test run exposed a distinction between installed interpreters:
`/py/miniconda3/bin/python3` has the Python packages but lacks `os.memfd_create`.
The system `/usr/bin/python3` provides that binding and the packages. Root Linux
commands therefore default to the system interpreter, with a `PYTHON` override.

## Working project layout

- `server/`: current host, C libraries, demos, tests, theme, deployment templates,
  and experimental Rust sources, retaining their relative paths.
- `clients/apple/`: Swift package, Xcode project, app resources, tests and golden
  fixtures, Apple build tools, and relevant English specifications.
- `docs/`: English project documentation and this analysis.
- `build/`: local top-level logs and snapshots, ignored by Git.

Archive packaging scripts, handoff manifests, original archives, and historical
result directories are excluded from the maintained source. The temporary import
verification tool was removed with the archives. Original license and attribution
files and required test fixtures are retained with the working source. New
documentation and code comments are English.

## Initial sequence

1. Import current source and required test resources, excluding shipped binaries,
   old result directories, nested archives, and handoff packaging metadata.
2. Provide root build, test, start, status, snapshot, and stop commands.
3. Rebuild the C libraries and run the existing framing, window, compositor, and
   isolated SHM/GTK tests. Record fresh results separately from the imports.
4. Check for an existing same-UID session before starting the local desktop, then
   capture an actual decoded headless snapshot.
5. Continue Apple validation on a Mac with Xcode using its existing acceptance
   checklist. Defer protocol extensions and the Rust port until the baseline is
   reproducible.
