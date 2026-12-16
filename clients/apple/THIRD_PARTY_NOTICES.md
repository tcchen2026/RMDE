# Third-party notices

Project-authored Swift, Metal, Python build/test scripts and module definitions: Apache-2.0; see LICENSE.

The client links libssh2 (BSD-3-Clause) and an OpenSSL cryptographic backend (Apache-2.0 for 3.x). Apple framework use remains subject to the Apple SDK agreements. Exact upstream copyright and license notices are copied by tools/build_xcframework.sh into Frameworks/licenses and included by the Xcode app resource phase. Do not remove them.

This source handoff contains no libssh2 or OpenSSL binary/source distribution. The Linux tests used system libraries, not an Apple XCFramework. The source-built XCFramework combines libssh2 and libcrypto, not libssl. LZ4 decoding is project-authored Swift; tests contain compressed bytes generated using system C liblz4, not third-party implementation source.

Synthetic fixtures and the reference-desktop PNG are test data. No font files, SSH private keys, Microsoft theme assets, or Objective-C implementation files are included. This client does not redistribute the earlier server bundle.

Compatibility observations, not a production dependency approval:
- Tested system libssh2: 1.11.1 (Linux).
- Source-build configuration checked against libssh2 1.11.1 and OpenSSL 3.5 target definitions; it has NOT been run with Apple SDKs.
- Before release, choose security-maintained sources, apply required upstream fixes, verify release signatures/hashes and audit the full static dependency chain. Do not interpret successful tests of an installed library as proof that its release is currently vulnerability-free.
