# Releasing RMDE

Run [Release](../.github/workflows/release.yml) manually on the reviewed
commit. **Build** is the default and stops at verified packages. Start
with that mode for a new release environment. The other modes publish
all three clients together after the macOS job succeeds.

| Job | Runner | Output |
| --- | --- | --- |
| Linux | Ubuntu x86-64 | `rmde-client-linux-x86_64.AppImage` and the shared Linux build inputs |
| Windows | Ubuntu x86-64 with MinGW | `rmde-client-windows-x64.zip` |
| macOS | Apple silicon with Xcode | `rmde-client-macos-universal.dmg` for Intel and Apple silicon |
| Publish | Ubuntu x86-64 | GitHub prerelease or release, only when selected |

All three packages embed the same set of Linux x64, ARMv6 and ARM64
servers and notices. The SSH installer selects one image using the remote
architecture. Only the publish job gets repository
write access. The update button opens the [latest stable release](https://github.com/tcchen2026/RMDE/releases/latest).

## Shared Linux build inputs

On Linux, follow [First build](development.md#first-build) and run
the following commands with `curl`, `squashfs-tools`, `openssh-client`,
`xvfb`, `xauth`, `xdotool`, `qemu-user` and `ffmpeg` installed.

```sh
make appimage client-test kit-test vp8-test
python3 -B clients/desktop/tests/check_package.py linux --smoke-servers
xvfb-run -a python3 -B clients/desktop/tests/appimage_smoke.py
```

The AppImage carries the client, the shared payload, the desktop entry,
the icon and the [runtime notices](../clients/desktop/app/linux/appimage-runtime.txt).
The build verifies the pinned upstream runtime before use. The Linux job
launches the image without FUSE and passes its digest to the publish job.
The publisher checks the downloaded bytes before creating a draft.

Only the AppImage goes into Linux releases. For local APT installation,
`make deb` uses the same executable. Verify it with
`python3 -B clients/desktop/tests/check_package.py deb`.
Running `make appimage deb` builds that executable once.

To build Windows locally on Linux, install `gcc-mingw-w64-x86-64`, `nasm` and the Rust `x86_64-pc-windows-gnu` target.
For a Mac, install Xcode and the `aarch64-apple-darwin` and
`x86_64-apple-darwin` Rust targets.

Linux and Windows builds use NASM. Each job verifies the same pinned
libvpx source archive and statically links the software VP8 decoder.
Each static Linux host includes its encoder. Keep libvpx's license and
patent notices in `server/rdehost/THIRD_PARTY_NOTICES` and check the
packaged NOTICE after changing the dependency.

The workflow uploads `build/payload/` and
`build/fonts/rmde-mono-14.rdf` as the intermediate artifact
`linux-inputs`. Restore it under `build/` in a checkout of **the same
commit**. Keep the shared `NOTICE` and `version` under `build/payload/`,
plus `rmde-server.gz` and `cksum` in each of its `x64/`, `armv6/` and
`arm64/` subdirectories. Then use the command for the destination.

```sh
make RMDE_PREBUILT=1 client-windows
make RMDE_PREBUILT=1 client-macos
```

Before building another client the prebuilt path checks the commit, build
timestamp, ELF architecture, embedded font and checksum of each server.
The Linux job runs all three builds with `--version`, using QEMU for ARM.
Run `python3 -B clients/desktop/tests/check_package.py`
with `linux`, `windows` or `macos` as its argument to verify all three
embedded servers, the font strike, notices and revision. The development Mac ZIP is ad
hoc signed. Only the release job produces the distribution DMG.

The strike contains Unicode width ranges as well as glyph pixels. Python
versions can generate different ranges from identical font sources.
Reuse the Linux job's strike for every platform. When testing a package
against `rdcore-fake-ssh`, build the fixture from the same checkout and
strike. A mismatched HELLO font can fail before the first frame.

## Apple credentials

Configure a GitHub Actions environment named **release**. Restrict it to
reviewed refs and keep the following secrets there. Even build-only runs
sign and notarize the Mac package.

| Secret | Value |
| --- | --- |
| `MACOS_DEVELOPER_ID_P12` | Base64-encoded PKCS#12 file containing one Developer ID Application identity and its private key |
| `MACOS_DEVELOPER_ID_PASSWORD` | Export password for that PKCS#12 file |
| `ASC_KEY_ID` | App Store Connect team API key ID |
| `ASC_ISSUER_ID` | Issuer ID for that team key |
| `ASC_KEY_P8` | Complete plain-text contents of the matching .p8 file, including its header and footer |

Only the signing step receives these secrets. The [signing script](../clients/desktop/app/macos/release.sh)
uses a temporary keychain. It signs the universal app with Hardened Runtime,
signs the DMG, waits for Apple's acceptance, staples and verifies the
ticket, and runs Gatekeeper assessment. It restores the keychain search
list and removes temporary key material on exit. Never commit credentials
or upload the temporary directory.

For certificate import see [GitHub's signing guide](https://docs.github.com/en/actions/how-tos/deploy/deploy-to-third-party-platforms/sign-xcode-applications).
For notarization and tickets see [Apple's workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow).

## Before publication

1. Run the [test matrix](development.md#tests) on the intended commit.
   The hosted workflow does not have the dedicated SSH test accounts.
2. Open the AppImage on a clean Linux desktop. Check normal FUSE startup,
   `--appimage-extract-and-run` and the hints for missing libraries and SSH.
   Launch the Windows ZIP with the system OpenSSH Client. Check initial server installation
   and the missing-SSH dialog on Windows. Exercise Experience with a
   blank address and two users on the same port. Check a different port
   and a blank Remote command.
3. Download the signed DMG on a clean Mac. Check Gatekeeper, drag RMDE
   to Applications, open it and connect. Verify AppKit input, Metal drawing,
   resizing, clipboard and file dialogs on both architectures. Check Auto
   on Retina, a fixed resolution, 1:1 window scrolling and full-screen
   scaling on an external display.
   Open two accounts with **Command+N**. Switch between them from the
   Dock, restore a minimized window and cancel a transfer in one while
   typing in the other. Close both, reopen Connection Center from the
   Dock and verify that **Command+Q** disconnects without logging off.
4. Check that `rmde-client --version` and
   `~/.rmde/rmde-server --version` show the same version, revision,
   build time and protocol. Exercise a newer server, a declined takeover,
   disconnect, reconnect and logoff. Verify a binary round trip over SFTP.

Choose **prerelease** for testing or **release** to update Latest.
The [publisher](../server/deploy/publish.sh) uses a tag such as
`v2026.12.16-abcdef` based on the commit's UTC date and short ID.
It creates a draft, checks the target commit and all three asset sizes,
then makes the release public. It refuses to overwrite an existing tag or
release. Inspect any partial draft before retrying. Promote an existing
prerelease through GitHub if releasing the same commit.

If notarization fails, inspect the Apple submission log in the signing
step. If a payload check fails, rebuild from the Linux job at the same
commit. Never replace a failed signed build with the developer ZIP.
