# Developing RMDE

Start from the repository root. This is a source tree for one Linux host
and one Rust desktop client with three native interfaces. The host renders
ordinary Wayland applications, X11 through Xwayland and built-in apps.
The desktop, including its shell, survives a viewer disconnect.

## Continuing work

Start in this checkout and inspect `git status --short --branch` and
`git log -3 --oneline`. The source, release workflow and test fixtures
are self-contained. The original development history is unnecessary.
Use the [guide](guide.md) for the current behavior and the
[release checklist](release.md#before-publication) for outstanding native
checks. A local `build/verification.md`, when present, applies only to
the revision printed in that report.

Keep one generation across the client and all three bundled Linux servers.
Check their version strings after packaging. The RDH1 protocol version stays at 1 unless
an incompatible wire change requires a bump.

### Graphics protocol

RMDE maintains [`windows-v1`](../server/docs/WINDOW_PROTOCOL.md) as its
only render mode. Keep the Rust client and host on the same mode and
negotiate optional features through HELLO and WELCOME. Preserve native
TEXT commands, per-window delta bases and the rules that keep the packets of
a slot in order.
Optional [VP8 motion regions](../server/docs/WINDOW_PROTOCOL.md#vp8_data-22-and-vp8_end-23)
keep their own reference history and finish with lossless replacements.
The [`windows-v2` design](../server/docs/WINDOW_PROTOCOL_V2.md) and its
continuous Zstandard stream are archived experiments.

Evaluate changes against the [interaction targets](guide.md#goal).
Include first paints, unfamiliar web content and motion alongside
repeated text. Measure input latency under load and count any final
sharp refresh in the traffic total. The November codec lab's `v1`
baseline predates scroll copies, palettes and pattern reuse.

## First build

Use a recent Debian or Ubuntu x86-64 build machine with stable Rust and
rustup. The following packages cover the normal build and GTK fixtures.

```sh
sudo apt install git make build-essential pkg-config curl ca-certificates \
  clang lld llvm nasm ninja-build bison xz-utils gzip python3-venv libfreetype6 \
  libgtk-4-dev libgtk-3-dev libwayland-dev libwayland-bin wayland-protocols \
  libxkbcommon-dev xkb-data openssh-client liblz4-1 python3-pil python3-numpy
rustup target add x86_64-unknown-linux-musl arm-unknown-linux-musleabihf aarch64-unknown-linux-musl
make build
```

The Wayland fixtures need the cursor-shape protocol XML. On distributions
without it, use a newer build machine. Building a client with
`make client-build` does not require those fixtures. The first build
downloads pinned font sources, musl, libxkbcommon, Meson and libvpx.
`vp8/build.sh` verifies the source archive under `tmp/libvpx/`. The Rust
`rdvp8` crate statically links only the requested codec direction for each
production executable. Linux and Windows x86-64 builds need NASM.
`make host-static` builds x64, ARMv6 hard-float and ARM64 Linux hosts.
To build just one for local testing, run `server/rdehost/build-static.sh`
with `amd64`, `armv6` or `arm64` after `make fonts`.

`make fonts` builds [RMDE Mono](NATIVE.md#the-font) from the source
archives cached in `tmp/fonts/`. Keep the archives and the generated
files in `build/fonts/` out of Git. Both binaries and the fake SSH
fixture must use the same `rmde-mono-14.rdf`. Different Python Unicode
databases can change the width ranges. See
[shared Linux build inputs](release.md#shared-linux-build-inputs).

`make build` creates the native test host, the Linux client with its
three embedded static Linux servers, and the C test tools. It starts no desktop.
For the Linux release install `curl` and `squashfs-tools` and run
`make appimage`. The optional `make deb` builds a local package from
the same executable. For packaging and release checks on all three
platforms, see [Release](release.md).

## Code map

| Change | Start here |
| --- | --- |
| SSH login, first installation, upgrade | `clients/desktop/app/src/{login,connections,secrets}.rs`, `clients/desktop/core/src/{transport,install}.rs` and `install.sh` |
| AppImage and local Debian package | `server/deploy/build-linux.sh` links the common client. `build-appimage.sh` and `build-deb.sh` package it. The launcher is `clients/desktop/app/linux/AppRun`. |
| Experience, history and SSH config | `clients/desktop/app/src/login.rs` resolves addresses, users and ports. `connections.rs` saves successful logins. Each native `connection_dialog.rs` binds those rules. |
| Session lifetime, viewer validation, logoff | `server/rdehost/src/{lifecycle,daemon}.rs`, `clients/desktop/core/src/session.rs` |
| Wayland, X11, input, clipboard | `server/rdehost/src/compositor.rs`, `compositor/x11.rs`, `clients/desktop/core/src/clipboard.rs` |
| Dialogs, task switching, window placement | `server/rdehost/src/compositor/{family,shell,decoration}.rs`, `server/rdehost/tests/support/h6.rs` |
| Wire format, delivery, codec | `proto/src/`, `server/rdehost/src/{delivery,pacing}.rs`, `clients/desktop/core/src/model.rs` |
| Software VP8 | `vp8/`, `proto/src/video.rs`, `server/rdehost/src/delivery/video.rs`, `clients/desktop/core/src/model/video.rs` |
| Shell, Files, Terminal, Notepad | `server/rdapps/src/`, `server/rdui/src/`, [Native UI](NATIVE.md), [Shell](DESKTOP.md). `cargo run --example preview` in `server/rdapps/` paints them. |
| Font, icons, drawing commands | `fonts/build.py`, `draw/src/`, `proto/src/draw.rs` |
| Wallpaper, shadows, corners, glass | `clients/desktop/core/src/compose.rs`, [The look](../clients/desktop/docs/ARCHITECTURE.md#the-look) |
| Mac session lifetime and Dock | `clients/desktop/app/src/macos/application.rs` owns the process. Each `view.rs` instance belongs to one window. |
| Virtual resolution and DPI | `clients/desktop/app/src/display.rs` and the three native connection dialogs |
| Native windows and settings | `clients/desktop/app/src/{gtk,win32,macos}/` and `connections.rs` |
| File approval, SFTP | `proto/src/files.rs`, `server/rdehost/src/daemon/files.rs`, the client `file_transfer.rs` files and `core/src/{session/files,sftp}.rs` |

Use [Host](../server/docs/HOST.md), [Wire protocol](../server/docs/WINDOW_PROTOCOL.md)
and [Desktop client](../clients/desktop/docs/ARCHITECTURE.md) for cross-component
changes. The renderer negotiates `draw-v1` and optional extensions. SCENE
entries are 21 bytes. The Rust macOS client lives beside GTK and Win32.
`clients/apple/` contains an earlier Swift implementation and fixtures still
used by the tests.

## Tests

| Command | Requirements and coverage |
| --- | --- |
| `make client-test kit-test` | Local core, fake SSH, control API, protocol, rendering and built-in app tests. No remote desktop. |
| `python3 -B clients/desktop/tests/check_package.py payload --smoke-servers` | After `make build`, check all three server images and run each with `--version`. Requires qemu-user on Linux x86-64. |
| `make vp8-test` | Requires FFmpeg. Reassemble RDH1 fragments, decode with the native FFmpeg VP8 decoder and compare every YUV plane against libvpx. |
| `make reference-test netsim-test` | Local reference decoder, painter, composition and network simulator checks. |
| `xvfb-run -a python3 -B clients/desktop/tests/appimage_smoke.py` | Run after `make appimage`. Uses Xvfb, xauth and xdotool to check startup, askpass and missing SSH without FUSE. |
| `make client-wine-test windows-gui-test` | MinGW, Wine, Xvfb, X utilities and ImageMagick. Runs the Windows client on a private Wine desktop. |
| `make client-ime-test` | Real Fcitx5 Pinyin and IBus Hangul with the GTK input modules, a private Xvfb and D-Bus session, and fake SSH. |
| [Release workflow](../.github/workflows/release.yml) | Select `build` to check the universal macOS client on the macOS runner. Local Linux verification skips Apple targets. |
| `make test` | Full host, client, kit and reference suites. Requires the test account below. |
| `make host-static-test` | With the test account and qemu-user, run the static x64, ARMv6 and ARM64 host tests. Compare an ARMv6 Wayland window with the reference compositor before and after a key press. |
| `make gui-test`, `make e2e` | Live SSH acceptance on the test account. May start, take over and stop that account's desktop. |

One of the stream tests sends windows, pages and lost lanes in random
order and compares every pixel. It runs ten seeds. For more, run

```sh
SEEDS=400 cargo test --release --manifest-path server/rdehost/Cargo.toml \
  --test windows history
```

For the optional real terminal test, make Bash, Vim, less, htop, tmux and
Midnight Commander available, then run

```sh
TMPDIR="$PWD/tmp" cargo test --manifest-path server/rdapps/Cargo.toml \
  real_terminal_applications -- --ignored --nocapture
```

`N1_APP_ROOT` may point to extracted packages with `usr/bin/vim.basic`,
`usr/bin/htop`, `usr/bin/mc` and `usr/share/mc`. The X11 menu fixture
marked ignored runs as a child of its host integration tests.

The GTK and Win32 GUI suites also use a fake peer that sends a download
request immediately on connection. Both check the native Save As window
and verify that cancellation returns only the request ID and generation.

The Python reference decodes, draws and composes with its own code. It
checks the pixels of the end-to-end tests, and the core's tests compare
with pictures it made. After a change to a drawing command or the look,
change both sides and write those again:

```sh
make test-tools
cd clients/desktop/tests && python3 -B test_draw_reference.py --write
```

The Linux integration harness is for a dedicated test machine. Its default
is `bear@localhost` (UID 1001). The alternate is `bear2@localhost` (UID
1002), selected with `RDEHOST_E2E_DEST`. The allowlist is
`server/rdehost/tests/test_accounts.inc`. The developer account is UID
1000. Never loosen the guards or use a personal desktop as a test target.

Use an existing local sshd, verified localhost host keys and a test login
authorized to run the build tree. Set `RDEHOST_E2E_IDENTITY` to the
identity path if it differs from `~/.ssh/id_ed25519`. The test account
needs read and execute access to the checkout and access to CPUs 4–7. The harness supplies private runtime directories and homes for
host tests. Live GUI tests use the test account's desktop and temporarily
replace its test configuration. They require Xvfb, xauth, xdotool,
x11-apps, x11-utils, xfwm4, ImageMagick, Xwayland, D-Bus, xterm,
xfce4-terminal, GSettings and `notify-send` from `libnotify-bin`. Use a
disposable account with no personal sessions. The static ARM checks additionally
require qemu-user.

Reserve one account per run, across all worktrees. Use the same absolute
lock directory as other checkouts. In the shared development workspace
that directory is the original `RemoteDE/tmp` beside this repository.
From a separate installation use the primary checkout's `tmp`. For example,
after setting `RMDE_TEST_LOCK_ROOT` to that directory, run

```sh
(
  set -eu
  export RDEHOST_E2E_DEST=bear@localhost
  lock="${RMDE_TEST_LOCK_ROOT:?}/bear.lock"
  mkdir "$lock"
  trap 'unlink "$lock/owner" && rmdir "$lock"' EXIT
  printf '%s make test %s\n' "$(id -un)" "$(date -u)" > "$lock/owner"
  CARGO_BUILD_JOBS=4 nice -n 19 taskset -c 4-7 make test
)
```

If the lock exists, leave it alone. Use the same convention for any other
command that uses a test account. Change both the account and the lock for
`bear2`. Results go under `tmp/` and `server/results/`. For one host test,
replace the make command inside the lock with

```sh
python3 -B server/rdehost/tests/bear_tests.py cargo \
  --manifest-path server/rdehost/Cargo.toml --test lifecycle -- TEST_NAME
```

For an optional office workflow, install Firefox, LibreOffice Writer,
Calc and the LibreOffice GTK 3 integration. After `make build`, run these
commands inside the same account lock. Each run creates private profiles,
a local web page and sample documents. It checks copying into Writer,
cancelling a close prompt and a file chooser, pasting a Calc formula
result, resuming unsaved work, saving and reopening the report.

```sh
python3 -B server/rdehost/tests/bear_tests.py exec /usr/bin/python3 -B server/rdehost/tests/office.py
python3 -B server/rdehost/tests/bear_tests.py exec /usr/bin/python3 -B server/rdehost/tests/office.py --x11
```

`make status` reads the current user's desktop state. **Do not use**
`make start`, `make view`, `make snapshot` or `make stop` for tests.
They operate on the current user's desktop. `make experience` is an
hours-long benchmark that also requires the test account lock. Reserve it
for changes to bandwidth or latency.

## Validation scope

The December 2026 release preparation covered Linux over real SSH,
including GTK applications on Wayland and X11. Package checks included
Ubuntu 21.04 with GTK 4.0.3 and Debian Forky with GTK 4.24.1 in Podman.
The Windows tests ran under Wine. The file transfer smoke test used a
test bridge to Linux OpenSSH. The Mac bundle was cross-linked and checked
for both architectures. Native Windows OpenSSH, Mac interaction and the
Apple signing service still need the [release checks](release.md#before-publication).

The redesign of the built-in apps and the client's look on 26 December
2026 passed the host, client, kit and reference suites on Linux x86-64,
`make e2e` over SSH and the GTK window tests under Xvfb. The Windows
client was cross-built and tested under Wine. The macOS client was only
type-checked. The ARM servers were built and not run.

On 28 December 2026 the follow-up checks covered large initial draws,
changes of crop, delayed history writes, concurrent saves, terminal paste
and file operations. The Linux suites, 400 randomized delivery runs, SSH
and GTK checks passed. The static host tests passed on x64 and under QEMU
on ARMv6 and ARM64, including the ARMv6 Wayland session. File transfers
ran on GTK and on Win32 under Wine using Linux OpenSSH. The macOS bundle
was cross-linked and checked for both architectures.

## Behavioral checks

- Verify host-key handling before authentication. Decline a first install,
  then approve it. Test a running desktop, a disconnected one, takeover
  cancellation and **Log Off**. A dismissed prompt must leave state intact.
- Try the same input, damage and paste changes with native apps, a Wayland
  client and an X11 client. Do not optimize only for bundled apps.
- Compare the W6 repaint load with and without `--no-vp8` in
  `clients/desktop/tests/experience.py`. Check `delivered.video_frames`
  to confirm the video path stayed active. Repeat with `--no-loss` to
  isolate queueing from loss stalls at the same RTT, jitter and rates.
  Include exact repair traffic in clips that end with a static frame.
  Run `python3 -B clients/desktop/tests/verify_vp8.py path/to/W6.json`
  on a VP8 run to check the captured generations with FFmpeg. Keep the
  referenced capture directory until this check finishes.
- In the connection dialog, set Experience before typing a server. Test
  another user on that server and a second port. Check typed and selected
  addresses and an SSH alias with a configured port. Cancelling must leave
  history intact. Blank Remote command must still offer installation.
- Start an unconfigured desktop and check that it opens without applications.
  At 3840×2160 and 200%, Auto must negotiate 1920×1080. Check the window
  at 1:1, scroll to the lower right and toggle full screen. Its virtual
  resolution must stay fixed. Use an explicit control request to test
  live resolution changes.
- Copy text remotely without changing focus. A local copy should transfer
  its contents only on demand. Check repeated pastes, a newer copy, and
  disabled sharing. Terminal must preview multiline and large pastes.
- Copy files with the local file manager. Cancel, then confirm a multi-file
  upload in Files. Change the clipboard while confirming. Verify the
  displayed selection, bytes, duplicate names, **Transfer to Client…**,
  cancellation during transfer and disconnect. No local path may come
  from the peer.
- Performance and compatibility notes under `docs/` are historical unless
  repeated on the current build. See the [release checklist](release.md#before-publication)
  for platform-specific validation.
