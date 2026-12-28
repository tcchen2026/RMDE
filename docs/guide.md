# RMDE guide

[Connect](#connect-to-a-linux-machine) · [Sign in](#desktop-sign-in) · [Linux](#linux-client-x86-64) · [Windows](#windows-client) · [macOS](#macos-client-experimental) · [Build](#build-from-source) · [Performance targets](#goal)

## Connect to a Linux machine

Download the client for your desktop. Linux, Windows and macOS clients
each include three static Linux servers. After SSH authentication, RMDE
checks the remote machine and selects a server automatically.

| Remote Linux machine | Bundled server |
| --- | --- |
| x86-64 (`x86_64`, `amd64`) | x64 |
| Little-endian 32-bit ARM with hardware floating point (`armv6l`, `armv7l`, `armv8l`, `armhf`) | ARMv6 |
| 64-bit ARM (`aarch64`, `arm64`) | ARM64 |

Use an ordinary SSH account that can run shell commands and execute files
in its home directory. On unsupported systems the installer stops before
writing any files.

After SSH signs you in, RMDE checks `~/.rmde/rmde-server` on the remote
machine. If it is missing, choose **Install** to transfer only the matching
server over that SSH connection. RMDE installs it in your account's
`~/.rmde/` directory. You need no root access on the remote machine.
RMDE leaves other users, system services and SSH settings alone.

Subsequent connections reuse the file. If it differs from the bundled
copy, RMDE asks before replacing it. **Cancel** leaves the server untouched.
To use a new version for an existing desktop, save your work and **Log Off**
before reconnecting. An active desktop that predates takeover confirmation
will refuse the new connection until you log off. Compare the software,
build and protocol with `rmde-client --version` and `~/.rmde/rmde-server --version`.

If the installed server is newer, **Update** opens the
[latest RMDE release](https://github.com/tcchen2026/RMDE/releases/latest).
**Try Connecting** keeps the installed server. **Cancel** leaves it untouched.
Newer software prompts even when both ends use the same protocol. Protocol 1
changes only when a release breaks compatibility.

The installer uses `sh`, `gzip` and standard Linux core utilities. The
server provides its own Wayland compositor and needs no installed display
server, GTK or desktop environment. Install your applications and their
dependencies on the remote machine. X11 applications need Xwayland.
Some applications use a session D-Bus. On Debian or Ubuntu, the optional
packages are `xwayland`, `dbus` and `xkb-data` for additional keymaps.

## Linux client (x86-64)

Download the [Linux AppImage](https://github.com/tcchen2026/RMDE/releases/latest/download/rmde-client-linux-x86_64.AppImage).
Allow execution in the file's properties and open it. From a terminal
in the download directory, run

```sh
chmod +x rmde-client-linux-x86_64.AppImage
./rmde-client-linux-x86_64.AppImage
```

You can pass an SSH destination such as `alice@example.org:2222`.
If FUSE is unavailable, run
`./rmde-client-linux-x86_64.AppImage --appimage-extract-and-run`.
This extracts the app temporarily. Neither method installs RMDE system-wide.

The AppImage uses your system's GTK 4, OpenSSH client and XKB keyboard
data. On Debian or Ubuntu, install missing dependencies with
`sudo apt install libgtk-4-1 openssh-client xkb-data`. The launcher
shows a hint when required libraries or SSH are missing. It never runs
the installation command. If you opened the file from a file manager and
saw no message, run it in a terminal to see the diagnostic.

| System | Server | Client with distribution libraries |
| --- | --- | --- |
| Debian 11, Ubuntu 20.04 and 20.10 | Yes | Older glibc and no GTK 4 in the distribution |
| Debian 12, 13 and 14 (Forky testing) | Yes | Yes |
| Ubuntu 21.04 through 26.10 | Yes | Yes |

These are container checks on one Linux kernel. Archived releases were
tested with archived packages. Choose a maintained release for a VPS.
The same client binary links the system GTK 4 (4.0 or later) and glibc
(2.33 or later). `./rmde-client-linux-x86_64.AppImage --help` prints the
loaded GTK version.
Before GTK 4.18, set `XKB_DEFAULT_LAYOUT` and optionally
`XKB_DEFAULT_VARIANT` when the default US layout does not match.

## Resolution and scaling

Open **Show Options → Display** on Linux or Windows, or **Show Options**
in the Mac Connection Center. RMDE remembers these choices for each login.

- **Resolution** defaults to **Auto**. At sign-in RMDE divides the
  monitor's physical pixel dimensions by **DPI scaling**. Auto uses the
  current system scale. On a 3840×2160 display, 150% gives 2560×1440 and
  200% gives 1920×1080. A fixed resolution such as 1280×720 ignores DPI.
  For crisp pixel duplication on a 4K Windows display, select 200% or
  a fixed 1920×1080 desktop.
- **Full screen** fits the desktop to the monitor without stretching its
  aspect ratio. Different aspect ratios leave bars along two edges.
- **Window** shows one physical pixel per desktop pixel. Use the
  scrollbars if the desktop is larger than the window. Resizing the
  window or toggling full screen keeps applications in place.

The server can limit the requested size. The maximum is 3840×2160,
or 1920×1080 on hosts with less than 1 GiB of memory. Within those
limits RMDE preserves the aspect ratio. A lower virtual resolution reduces the number of pixels the server needs to send.

## Disconnecting and switching computers

A new desktop opens with the taskbar and no applications. Open Terminal
from Start when needed. To start it automatically, add
`"autostart": [["builtin:terminal"]]` to `~/.config/rdehost/session.json`.
Changes to startup settings apply to the next new desktop.

Choose **Start → Disconnect** to leave the desktop and its applications
running in the background. Reconnect with the same Linux account to
continue. **Start → Log Off** closes the applications and ends the desktop.
Save your work before logging off.

One Linux account has one desktop and one active viewer. If a desktop
exists, choose **Connect** to resume it or **Take Over** to disconnect
an active viewer and continue with its applications. **Cancel** leaves
the desktop alone. **Log Off** asks for confirmation, closes applications
and connects you to a new desktop. Unsaved changes will be lost.

Over SSH, `~/.rmde/rmde-server --logout` ends your RMDE desktop without a
confirmation prompt or a new login. Save work in every application first.
To work simultaneously on the same server, create separate Linux accounts.

Check the desktop over SSH with `~/.rmde/rmde-server status`. A headless
client declines a takeover by default. Use `--headless --takeover` with
the usual control file to allow a single takeover.

## Shared text

With **Clipboard and files** enabled, copying text on the remote desktop
immediately updates your computer's clipboard. Copying locally advertises
that text is available. A remote application receives the text on its first
paste request. Later pastes reuse that copy. Switching windows alone does
not send the text.

**Use sharing only with a trusted host.** A remote application or server
can request clipboard text without a visible paste gesture, and it can
replace local text. Disable sharing in **Show Options** before connecting
if your clipboard contains sensitive information. The limit is 64 KiB of
UTF-8 text. File lists use the separate confirmation flow below.

## Built-in apps

Files, Notepad and Terminal come with RMDE and stay quick on slow links.
Right-click almost anything for its menu.

**Files** keeps a list of places, your bookmarks, the trash and mounted
disks on the left. **Backspace** or **Alt+Left** goes back. Type a few letters
to jump to a name, or press **Ctrl+F** to search below the folder. **Ctrl+L**
takes a typed path. **F2** renames, **Delete** moves to the trash and
**Shift+Delete** deletes for good. The menu can compress and extract
archives, and **Open with…** offers the installed apps for a file.
When search results have the same name, an archive keeps their folder
paths relative to their nearest shared parent.

**Ctrl+C** and **Ctrl+X** in the file list work across RMDE Files windows.
To copy a path as text, select one item and choose **Copy path**. With
sharing enabled, copying files on your computer cancels any earlier cut
or copy in RMDE Files. **Ctrl+V** then opens the upload preview.

**Notepad** finds and replaces with **Ctrl+F** and **Ctrl+H**, goes to a line
with **Ctrl+G**, and keeps the file's encoding and line endings. **View** has
line wrap and line numbers. If the file changes on disk while you edit it,
choose **Keep mine** to continue editing. Saving still asks before replacing
the other changes. Each confirmation covers only the version on disk when
the question appeared.

**Terminal** opens tabs with **Ctrl+Shift+T**. **Ctrl+Shift+F** searches the
scrollback. Hold **Ctrl** and click a web address to open it. Hold **Alt**
while you select to take a block.

## Terminal clipboard

Select text and right-click to copy it and clear the selection. Right-click
again to paste. **Ctrl** and right-click opens the menu instead. You can
also use **Ctrl+Shift+C** and **Ctrl+Shift+V**. If a program captures mouse
events, it receives right-clicks directly.

Line breaks, including a trailing newline, and pastes over 4 KiB bring up a
read-only preview. Use the wheel, arrow keys or Page Up and Page Down to
review it. Choose **Paste** to send the displayed text. Enter defaults to
**Cancel**. Escape also cancels. Switching tabs, closing the receiving
tab or leaving the terminal window cancels a pending paste.

## Transferring files

Use **Files** in the remote desktop with **Clipboard and files** enabled in
the client. The SSH server must provide SFTP.

- **Send to the remote desktop.** Copy up to 64 regular files in your
  local file manager. Open the destination in RMDE Files and press
  **Ctrl+V** or right-click and choose **Paste from your computer**. Review
  the local paths and remote folder on your computer and choose **Send**.
  Name conflicts get a number, such as `Report (2).pdf`.
- **Save to your computer.** Right-click a file in RMDE Files and choose
  **Transfer to Client…**. Choose a new name and location in your
  computer's **Save As** dialog. An existing file is never overwritten.

The client starts SFTP only after you approve. Press **Escape** in Files
to cancel an active transfer. Completed files stay in place. Folders and
symbolic links are unsupported. Copying a file never deletes the original.

## Desktop sign-in

Open RMDE without a destination on Linux, Windows or macOS. In **Computer**,
enter a server name, an SSH alias or an address such as `alice@example.org:2222`.
Use brackets for an IPv6 address with a port, as in `alice@[2001:db8::5]:2222`.
Specify the port in **Computer**. If you omit it, SSH uses the configured
port or 22. Select **Connect**, or press Enter.

The list starts with your last ten successful connections and their options,
followed by named `Host` entries from your SSH configuration. Separate logins
and ports on the same machine have separate entries. **Show Options** lets
you choose an identity file, display settings and network profile.

**Experience** on Linux and Windows, or **Network profile** on macOS,
sets the network profile for a server address and port. For example,
`alice@work:2222` and `bob@work:2222` share one profile. `work:22`
can use a different one. Use the same SSH alias each time.

Type an address or select it from the list to restore its profile. A new
server starts at **Medium**. You can also choose a profile with **Computer**
empty, then type or select the next server. That choice takes priority
for this connection. Only a successful login updates the saved settings.
A custom profile survives removal from the ten most recent logins. To
clear it, select **Medium** and connect. RMDE adapts its sending rate
within the selected limit.

**Use VP8 for smoother animations and video** is on by default. Find it
under **Show Options → Experience** on Linux and Windows or **Show Options**
on macOS. RMDE saves the choice with the connection. Software video
encoding uses more CPU on the server. For office work you can turn it off
before connecting, or pass `--no-vp8` on the command line.

RMDE looks for sustained motion in one visible region of a window. It can
also switch to VP8 after several slow, large updates that take a substantial
part of the available bandwidth. It starts at the region's original
resolution and can reduce the video frame rate or resolution under load.
The window and desktop keep their size.
Motion can temporarily look softer. When playback pauses, RMDE restores
sharp pixels at the selected colour depth. A slow animation can take a
few seconds to settle. Text and ordinary desktop updates keep using the
normal lossless paths.

**Remote command** is optional. Leave it empty to use
`~/.rmde/rmde-server serve-stdio` and the normal installation prompt.
A custom command bypasses bundled server installation.

**Enable glass effects** is off by default. Find it under
**Show Options → Display** on Linux and Windows or **Show Options** on
macOS. RMDE remembers the choice for each successful connection. The
client frosts what is behind title bars, tool bars, menus, the taskbar and
the background of Terminal. Text, controls and documents remain sharp.
Apps that draw their own header bars keep their own style. On the command
line, pass `--glass`. On a slow link, leave glass off to avoid receiving updates from windows
behind the translucent areas.

RMDE uses the user name in the address first. If you enter just a server,
it looks for a matching SSH `User` setting and asks for a user name only
when needed. Rules that depend on dynamic `Match` conditions can still lead
to a prompt. Supplying a destination on the command line skips this window
and leaves the default user name to OpenSSH.

OpenSSH handles host verification and authentication. With the usual SSH
settings it tries your keys first. If it requests a password, RMDE opens
a masked prompt with a suggestion to set up a public key. Passwords and key
passphrases stay out of connection history.

## Windows client

Extract `rmde-client-windows-x64.zip` on Windows 10 or 11 (x64) and run
`rmde-client.exe`. Choose a server in [Desktop sign-in](#desktop-sign-in).
The executable includes the Linux server. You can also start the client
from PowerShell.

```powershell
.\rmde-client.exe alice@example.org
```

RMDE uses Windows' own `ssh.exe`. If it is missing, click **Settings** in
the prompt, add **OpenSSH Client** in **Optional features**, and click
**Retry** in RMDE. You can also search Start for **Optional features**.
See [Microsoft's installation instructions](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_install_firstuse).

**Show Options** has the same settings as on Linux. Run
`rmde-client.exe --help` for command-line options.
The window menu (click the icon in the title bar) has Full screen,
Refresh and Disconnect. Ctrl+Alt+Break toggles full screen.

Build it on Linux with `make client-windows`, which needs Rust's
`x86_64-pc-windows-gnu` target and mingw-w64. The standalone executable
and the ZIP are in `build/windows/`. The client uses only Windows system
DLLs. `make client-wine-test` and `make windows-gui-test` check it under
Wine without a test account.

**Passwords need OpenSSH 8.6 or later.** Keys and the SSH agent work
with any version. Windows 10's OpenSSH 8.1 can't ask for a password or
passphrase in a window. RMDE says so when a login fails. Use a key, or
install a newer [Win32-OpenSSH](https://github.com/PowerShell/Win32-OpenSSH/releases)
and choose its `ssh.exe` with `--ssh-program`.

## macOS client (experimental)

The universal build targets macOS 13 and later on Apple silicon and Intel.
Open the release DMG and drag `RMDE.app` to Applications. Choose a
server in [Desktop sign-in](#desktop-sign-in). The app uses
`/usr/bin/ssh` and your SSH configuration. The app includes the Linux server.
You can also connect from Terminal.

```sh
/Applications/RMDE.app/Contents/MacOS/rmde-client --window alice@example.org
```

**Connection Center** opens on launch. To connect to another desktop,
press **Command+N** or right-click the RMDE Dock icon and choose
**Connection Center**. The Dock menu lists running sessions by address.
Select one to bring it forward, including a minimized window. Different
Linux users can have separate desktops on the same host.

**Command+W** closes only the current window. Closing the last window
keeps the app in the Dock. Click its icon to open Connection Center
again. **Command+Q** disconnects every session and quits RMDE. The
remote desktops keep running until you log off.

The app uses the desktop Rust core, native AppKit controls and an
event-driven Metal view. The [release workflow](release.md) signs the app
and DMG with Developer ID and submits the DMG to Apple for notarization.
A development ZIP uses an ad hoc signature. Verify launch, Metal, text
input and SSH on real Macs before distribution.

The universal build requires a macOS SDK, a linker for both Apple targets,
`lipo` and a signing tool. Prepare the embedded Linux server on Linux.
After copying the [Linux build inputs](release.md#shared-linux-build-inputs), run

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
make RMDE_PREBUILT=1 client-macos
```

The ZIP is in `build/macos/`. `make client-macos-check` type-checks both
architectures without linking an app.

## SSH sessions

RMDE uses three SSH connections. One carries input and control, one
carries the screen and a spare takes over if the screen connection
stalls. The client can reuse a password or key passphrase in memory for
the session. A one-time code is requested separately for each connection.

The desktop lives in `/tmp/rdehost-<uid>/`. Optional settings go in
`~/.config/rdehost/session.json`
([example](../server/deploy/session.json.example)). The remoting defaults
disable GPU acceleration and animations for supported applications.
The high profile enables text smoothing.

### VS Code

The following settings reduce unnecessary updates on a slow link.

```json
{
  "workbench.reduceMotion": "on",
  "editor.cursorBlinking": "solid",
  "editor.smoothScrolling": false,
  "terminal.integrated.gpuAcceleration": "off"
}
```

### Optional TCP tuning

On Linux hosts that support BBR, the administrator can enable it to
limit queueing while another window streams output. The client can hide
the suggestion for 30 days. The commands below change system-wide settings
and require administrator access. They are optional.

```sh
cp server/deploy/sysctl-bbr.conf /etc/sysctl.d/90-rmde-bbr.conf
sysctl --system
```

## Build from source

See [Development](development.md) for dependencies, safe test setup and
the code map, and [Release](release.md) for packaging and signing.

Building needs Rust (stable), a C compiler, NASM, make, `pkg-config`, and the
development files for Wayland, libxkbcommon and GTK 4. The tests also use
Python 3, GTK 3 and `xvfb-run`. Run these commands from the repository root.

```sh
make build
make appimage   # build/linux/rmde-client-linux-x86_64.AppImage
make deb        # optional local package in build/deb/
make test
make start      # start or reuse this user's desktop
make view       # open it in an rdeclient window on this machine
make status
make stop       # Log off and end the desktop and its apps
```

The build tree uses the internal names `rdehost` and `rdeclient`.
Desktop builds prepare all three embedded Linux servers with `make client-payload`,
using Clang, LLVM, LLD, Ninja and gzip on Linux. Run this target before
invoking Cargo directly. The two Linux packages use one executable built
with `dpkg-deb`, APT, Git and a pinned glibc package for linking.
The AppImage also needs `curl` and `squashfs-tools`.

For a local Debian or Ubuntu installation with a menu entry, run
`make deb` and then `sudo apt install ./build/deb/rmde-client_amd64.deb`.
The Linux download on GitHub is the AppImage.

For a manual installation, put `rdehost` on the remote machine, for example
in `/usr/local/bin`. `make host-static` builds all three binaries under
`server/rdehost/target/<target>/release/rdehost`. The Rust targets are
`x86_64-unknown-linux-musl`, `arm-unknown-linux-musleabihf` and
`aarch64-unknown-linux-musl`.
The binary carries the theme, fonts and software VP8 encoder.
Xwayland and D-Bus are used when installed.
Connect using the installed path.

```sh
rdeclient --remote-command "/usr/local/bin/rdehost serve-stdio" alice@example.org
```

The default remote command is `~/.rmde/rmde-server serve-stdio`.
Custom commands and the SSH subsystem skip installation. Headless mode
requires a matching server already installed or an explicit custom command.
An empty `--remote-command` also uses the default server path.
Use `--subsystem` with a destination only if an administrator has
configured the `rdehost` SSH subsystem. The examples in
`server/deploy/` use a manual installation for sshd, `authorized_keys` and a systemd
user unit. Run `rdeclient --help` to see all options. The default profile
is medium. A graphical launch with a destination restores the network
profile for that address and port. An explicit `--profile` takes priority.
Headless launches do not consult GUI history. Try `--profile low` on
connections below about 300 KB/s.
`--speed` sets a bandwidth ceiling and defaults to automatic.
For [display settings](#resolution-and-scaling), use `--resolution 1920x1080`
for a preset or `--resolution auto --scale 150%` for a DPI override.

### Migrating from the retired Python host

If an old Python desktop is running, save your work first.
`make stop-python` ends that desktop and its apps. Use `make start`
to start the Rust host.

## Earlier Swift client (paused)

The separate Swift package and Xcode project are in
[`clients/apple/`](../clients/apple/README.md). Its decoder needs an update
for the current wire format. The Rust Mac build has no dependency on it.
On Linux with Swift and libssh2 development files, `make apple-test` and
`make apple-build` validate the portable core and headless SSH client. Native
macOS/iOS builds additionally require Xcode and a locally built crypto
XCFramework. Follow the [Apple acceptance checklist](../clients/apple/docs/APPLE_ACCEPTANCE.md).

## Layout and validation

| Path | Contents |
| --- | --- |
| `server/rdehost/` | Host compositor, streaming and lifecycle ([design](../server/docs/HOST.md)) |
| `proto/` | `rdproto`, the wire format shared by host and client ([protocol](../server/docs/WINDOW_PROTOCOL.md)) |
| `clients/desktop/` | `rdeclient` and its core ([architecture](../clients/desktop/docs/ARCHITECTURE.md)) |
| `clients/apple/` | The Swift/Metal client, paused |
| `server/examples/`, `server/theme/` | GTK test apps and the GTK theme |
| `server/tests/reference/` | A Python reference decoder, for tests only |
| `docs/` | Desktop design, job log, codec and validation notes |

`make test` runs the host, client, kit and reference tests in temporary
runtimes, with real Wayland apps. It builds as you and runs the host's
tests over the local sshd as the test account `bear`, as `make e2e` and
`make gui-test` do. Results go to the ignored
`server/results/` and `tmp/`.

Audio is still pending. See the [project history](import-analysis.md)
and [development guide](development.md).

## Goal

The [desktop](DESKTOP.md) runs ordinary Linux applications unchanged,
including GTK and Qt apps, VS Code, Firefox, LibreOffice and X11 apps.
The [host design](../server/docs/HOST.md) targets interactive use over SSH
at 100–300 ms round-trip time (RTT) and 128 KB/s to 1 MB/s. The weak-network
harness measures typing, scrolling, window switching and recovery against
the following targets.

| Action | At 1 MB/s | At 128 KB/s |
| --- | --- | --- |
| Key to glyph, p95, also while another window streams output | RTT + 50 ms | RTT + 50 ms |
| One-line scroll in an editor or terminal | RTT + 50 ms, under 5 KB | RTT + 100 ms |
| Full-screen page scroll | RTT + 200 ms | RTT + 1 s |
| Attach, from WELCOME until every visible window is drawn | RTT + 1.5 s | RTT + 5 s |
| A 5 s network blackout | the session survives | the session survives |
| A window repainting fully at 60 fps (game, video) | Other windows keep their targets. The host limits the busy window’s update rate, CPU, memory and queues. | the same |

Between the two columns, a target scales as a fixed part plus bytes over
the link rate. For attach that is RTT + 1 s + 514 KB / rate, which gives
both columns, and RTT + 3 s at 250 KB/s. Attach counts from the host's
WELCOME. SSH connection and authentication can take another ten round
trips (3 s at 300 ms RTT).

The usual host is a VPS with 256 to 512 MB of memory and no GPU. RMDE needs
about 20 MB of that with a few windows open. A Raspberry Pi Zero works too.
Heavy apps such as VS Code still need their own 300–500 MB (see the
[host design](../server/docs/HOST.md), "Small hosts").

Lossless updates use 16-bit colour (RGB565), or 256 colours (RGB332) on
the low profile. RMDE detects vertical scrolling in ordinary Linux
windows and reuses the matching pixels on the client. On a repaint, it
predicts each pixel from its neighbours and from shapes that it has sent
before. It brings back a tab, page or menu that was on the screen a while
ago without sending it again.
Use a host and desktop client from the same revision.

In a 1920×1080 Xfce terminal running `less`, a line takes 0.4 KB and a page
3.5 KB in 16-bit colour, with or without antialiasing. Over a simulated link
with 300 ms RTT, jitter and loss, half of the lines were there after 335 ms and
half of the pages after 400 ms, both at 1 MB/s and at 128 KB/s. At p95 a line
took up to 0.6 s and a page 0.7 s, because a lost segment stalls TCP. See the
[measurements and limits](codec-eval.md). The separate windows-v2
codec remains a lab prototype.

Text must stay sharp and readable. Colours may be approximate on slow links.
Blurring lossy codecs are only for photos and fast-moving content, and a
sharp refresh follows once it is idle.

## Status

RMDE is in development. See the [network measurements](network-baseline.md)
and [release checks](release.md#before-publication) for test conditions
and outstanding validation.

| Area | State |
| --- | --- |
| Linux host | Real Wayland apps, persistent sessions, viewer takeover and static builds tested over SSH. Xwayland starts on demand. |
| Desktop clients | GTK 4 on Linux, Win32 tested under Wine, experimental AppKit and Metal build for macOS. |
| Input and clipboard | The GTK client supports text clipboard, resizing and local input methods. Tests covered fcitx5 Pinyin and IBus Hangul with GTK 3 and 4 apps under Xvfb. |
| Shell | Taskbar, Start menu, pinned apps, window snapping, Alt+Tab, Windows+arrows, Windows+D and +E, Alt+F4. |
| Built-in apps | Notepad, Files and Terminal share the UI kit and use drawing commands. Ordinary apps can also use RMDE Mono with CJK coverage. |
| Transport | Adaptive pacing and independent control and screen connections keep input responses separate from bulk updates. |
| Typing under load | Beside a terminal that prints without a pause, at 300 ms RTT, a key took 319 ms at the median and 367 ms at p95 at 1 MB/s, and 425 ms at p95 at 128 KB/s. The target is 350 ms. Quiet typing was within 10 ms of it. |

## License

RMDE's original code is licensed under [Apache 2.0](../LICENSE).
Preserve the [server notices](../server/NOTICE), [Smithay and XKB notices](../server/rdehost/THIRD_PARTY_NOTICES)
and [Apple third-party notices](../clients/apple/THIRD_PARTY_NOTICES.md).
The Linux AppImage includes the [runtime and library notices](../clients/desktop/app/linux/appimage-runtime.txt).
