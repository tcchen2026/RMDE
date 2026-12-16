# Primary source notes (checked 2026-09-19)

The local server source and generated fixtures are the authority for RDH1 details. External references clarify APIs, not measured performance.

- MTKView drawing modes, explicit draw (`isPaused=true`, `enableSetNeedsDisplay=false`): https://developer.apple.com/documentation/metalkit/mtkview
- CPU/GPU buffer ownership and synchronization: https://developer.apple.com/documentation/metal/synchronizing-cpu-and-gpu-work
- Binary Swift package / local XCFramework: https://developer.apple.com/documentation/xcode/distributing-binary-frameworks-as-swift-packages
- XCFramework architecture/platform packaging: https://developer.apple.com/documentation/xcode/creating-a-multi-platform-binary-framework-bundle
- libssh2 write EAGAIN buffer/length contract: https://libssh2.org/libssh2_channel_write_ex.html
- libssh2 nonblocking direction: https://libssh2.org/libssh2_session_block_directions.html
- libssh2 in-memory public-key auth: https://libssh2.org/libssh2_userauth_publickey_frommemory.html
- libssh2 read/stderr behavior: https://libssh2.org/libssh2_channel_read_ex.html
- libssh2 build configuration / license: https://github.com/libssh2/libssh2
- OpenSSL iOS target configuration: https://github.com/openssl/openssl/blob/openssl-3.5/Configurations/15-ios.conf
- OpenSSL supported releases: https://openssl-library.org/source/
- Required-reason API categories, uptime 35F9.1: https://developer.apple.com/documentation/bundleresources/app-privacy-configuration/nsprivacyaccessedapitypes/nsprivacyaccessedapitype

Not fully retrieved: the attempted libssh2 `security.html` endpoint returned 404; an OpenSSL 3.5.7 checksum download redirected to an expired/blocked release endpoint. No automatic download, claimed checksum verification, or complete vulnerability audit resulted from these attempts. Verify security-maintained source releases independently before building/distributing Apple binaries. The source builder deliberately accepts locally verified trees instead of silently downloading unverified archives.

Apple documentation and source-build configuration were read; actual Apple SDK compilation and device behavior were NOT validated by reading documentation.
