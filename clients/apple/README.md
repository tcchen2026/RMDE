# RDHost Apple client

Swift, Metal, and libssh2 client sources for macOS, iOS, and iPadOS. The portable
core supports the Linux host's `windows-v1` protocol. Native UI and Metal behavior
still require Apple SDK and device validation; the original Linux test evidence
does not establish that the Apple app builds or runs.

## Portable checks

On Linux with Swift and libssh2 development headers/libraries, from this directory:

```sh
swift test
swift build -c release
.build/release/rdwire --fixture Tests/RDCoreTests/Fixtures/golden.rdh --ppm /tmp/golden.ppm
```

The repository root provides `make apple-test` and `make apple-build` as shortcuts.
The included golden fixtures were generated from the matching server protocol.
Regenerate them when intentionally updating that contract:

```sh
python3 tools/make_fixtures.py --server ../../server
```

## Apple build

Use a Mac with full Xcode, CMake, Perl, and verified upstream libssh2/OpenSSL source
trees. The build script compiles separate macOS, iOS device, and simulator slices.

```sh
export LIBSSH2_SRC=/absolute/path/to/verified-libssh2
export OPENSSL_SRC=/absolute/path/to/verified-openssl
./tools/build_xcframework.sh
python3 tools/generate_xcode_project.py
./tools/check_apple.sh
```

Open `RDHostApple.xcodeproj`, choose `RDHost-macOS` or `RDHost-iOS`, and configure
the bundle identifier and development team for device deployment. Deployment
targets are macOS 13 and iOS 16. Follow [APPLE_ACCEPTANCE.md](docs/APPLE_ACCEPTANCE.md)
for GPU correctness, input, lifecycle, host pins, signing, and energy checks.

## Source map

- `Sources/RDCore/`: framing, LZ4, canonical window state, input mapping.
- `Sources/RDSSH/`: libssh2 transport and host-key verification.
- `Sources/RDMetal/`: event-driven rendering and Metal shaders.
- `Sources/RDAppleUI/`: UI, native input, Keychain, and lifecycle.
- `Sources/rdwire/`: headless diagnostic client.
- `Tests/`: protocol, storage, transport helper tests and fixtures.

Read [ARCHITECTURE.md](docs/ARCHITECTURE.md), [PROTOCOL.md](docs/PROTOCOL.md), and
[SECURITY.md](docs/SECURITY.md) before modifying the client. The explicit SSH
integration runner starts and stops the real UID's server session; use it only
in a disposable environment. Historical evidence is summarized in the
[import analysis](../../docs/import-analysis.md). Fresh results belong in the
ignored local `results/` directory.
