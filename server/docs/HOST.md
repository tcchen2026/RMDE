# Rust host design (`rdehost`)

The Rust host runs Linux applications in one persistent desktop per user
and streams their windows over SSH using [RDH1 `windows-v1`](WINDOW_PROTOCOL.md).
It ships as a single binary. Tests use a separate Python reference decoder.

Target apps: GTK 3 and 4, Qt 5 and 6 (KDE apps such as Kate, KWrite, KStars
and Kolf), Electron and Chromium (VS Code), Firefox, LibreOffice, AbiWord,
Java, SDL and GL games, and X11-only apps through Xwayland.

## Why a real Wayland server

The shim replaces `libwayland-client` inside each app. In the R1 probe, each
toolkit hit a different gap in emulating that library: threads (Qt 5), event
order (Qt 6), first buffer (GTK 4), and the display socket (Firefox).
Chromium and VS Code bypass it entirely. A real compositor speaks the
standard Wayland protocol to each app's unmodified system library, so
compatibility comes from the protocol, not from emulating one library.
Smithay 0.7 provides the protocol handling.

The shim's useful ideas carry over unchanged:

- source-dirty and delivery-dirty are kept separate;
- a buffer is released right after its last read;
- opaque and input regions are honoured;
- one ordered queue carries all output.

## Spike results (2026-10-26)

A Lead's research agent built a minimal headless Smithay 0.7 compositor
(`tmp/smithay-spike2/`, with a README; ignored, kept on this machine). With
`wl_shm` only, all 15 test apps rendered their real UI:

- GTK 3: gtk-eight, Thunar, AbiWord, Xfce Terminal;
- GTK 4: zenity, pavucontrol;
- Qt 6: Kate, KWrite, Kolf; Qt 5: KStars;
- Chromium, VS Code (including a tooltip popup), Firefox;
- LibreOffice Writer and Calc, with the menu bar the shim lost;
- eglgears (Mesa falls back to software).

The shim managed 35 of 64 apps, with no Qt at all. The spike found these
requirements, which H1 must meet:

- Send the first configure on the first commit, for toplevels and popups.
  Override Smithay's default maximize and fullscreen handlers, which
  configure too early.
- Give new toplevels a default size. Firefox opens at 450x200 if
  configured 0x0. Honour requests to start maximized (LibreOffice).
- Clipboard and primary-selection focus follow keyboard focus.
- Track the whole app process tree: Kate and KWrite fork, and the launched
  process exits within 70 ms. The daemon is a child subreaper
  (`PR_SET_CHILD_SUBREAPER`), and `stop` ends every descendant.
- Stop the session's dbus-daemon only after the apps, or Chromium crashes on
  shutdown.
- In H4, own `org.freedesktop.Notifications` on the session bus, so app
  notifications become host notices (`docs/DESKTOP.md`). Until then,
  Chromium may start a desktop's notification daemon if one is installed,
  for example Xfce's, which complains about a missing layer-shell. That's
  a known issue, not an H1 requirement.
- 10 of the 15 apps start `xdg-desktop-portal` through D-Bus. It connects as
  a Wayland client and mounts a FUSE file system under `$XDG_RUNTIME_DIR`.
  H1 records what each app needs from it. It doesn't block startup.
- Smithay has no renderer-free capture path. Its desktop helpers hold each
  buffer until the next commit, so H1 writes its own damage-aware copy,
  flatten and frame-callback queues (about 250 lines in the spike) and
  skips the `desktop` feature. Copy damaged regions only: whole-buffer
  copies cost about 60 MB/s for Kolf alone.
- Firefox commits empty frames at 60 Hz while visible. Skip re-flattening
  when nothing is damaged.

The build was 12.5 s clean, with a 2.5 MB stripped binary. Its runtime
libraries were libxkbcommon, libgcc_s and libc; the Wayland server is pure
Rust. Not tested in the spike: input beyond initial focus, popup grabs,
scale 2, Xwayland. GTK 3 apps took about 3.3 s to their first window. The
Lead traced it to the uim input module's fd loop under a huge fd limit;
the app environment below fixes it (0.15–0.19 s).

## Processes and files

Each desktop client carries static Linux x64, ARMv6 and ARM64 hosts.
The [SSH installer](../../clients/desktop/docs/ARCHITECTURE.md#per-user-installation)
detects the remote machine and offers to install just the matching host as
`~/.rmde/rmde-server` with mode 0700. It runs
`serve-stdio` as the SSH user. Installation requires confirmation and
leaves SSH settings and system services alone. Replacing the executable
leaves existing desktops running until their owners log off. Use
`~/.rmde/rmde-server --version` to identify the installed file.

`rdehost daemon` is one process: Wayland server, compositor, window manager,
capture, encoder and session manager, all on one event loop. The only
separate processes are the apps, Xwayland (on demand), a session D-Bus for
the apps, and the per-connection `serve-stdio` bridge. The bridge hands its
stdin and stdout descriptors to the daemon over the socket (SCM_RIGHTS), then
waits for the daemon to finish with them. It copies no bytes and holds no
buffers, and it shares the daemon's code pages, being the same binary.
With the descriptors goes one byte: 'N' when sshd's client address
(`SSH_CONNECTION`) isn't loopback, else 'F'. A lowercase tag marks the
bridge that started a fresh desktop. Handoff version 3 requires
takeover confirmation. The bridge refuses to hand an active older daemon
a new connection because it would silently replace the viewer. The owner
can save work and log off to start the updated daemon on the next login.

| Command | Role |
| --- | --- |
| `rdehost daemon` | One per UID. Owns the compositor, the apps and the attachment socket. |
| `rdehost serve-stdio` | Run by sshd. Starts the daemon if it isn't running, then passes its stdio descriptors to the daemon and waits. |
| `rdehost start` | Starts the daemon if it isn't running, then prints `status`. |
| `rmde-server --logout` | End this user's desktop and wait for app shutdown. Succeeds if it already ended. |
| `rdehost status`, `rdehost stop` | Management over the same socket. `stop` is Log off. `stop` refuses a desktop run by another host. |

`status` and `stop` must always answer, however many windows the desktop
has: titles in the reply are capped at 256 UTF-8 bytes, as on the taskbar, and
the reply isn't held to an attachment's 16 KiB control queue. `stop` takes
effect before the reply is sent.

Startup is serialized by `startup.lock`. The daemon holds `daemon.lock`
until all compositor resources are gone. Log Off removes `attach.sock`
before returning from the daemon, so a missing socket alone is not a
signal to start a new process. Under the startup lock, the bridge checks
for a live desktop and waits for the previous owner to release the runtime
before spawning a replacement. The child still takes its own exclusive lock.

- The runtime is `/tmp/rdehost-<uid>/` (mode 0700): `attach.sock`,
  `session.json`, `apps.log`, and `xdg/wayland-0` for apps. Every command
  takes `--runtime DIR` for tests. (The retired Python host used
  `/tmp/rdhost-<uid>/`; `make stop-python` ends a desktop still running
  there.)
- The session bus and apps get `XDG_RUNTIME_DIR=<runtime>/xdg`,
  `WAYLAND_DISPLAY=wayland-0` and `XDG_SESSION_TYPE=wayland`. This describes
  the RMDE desktop even when SSH supplies `tty`. Applications that require
  X11 can detect Wayland and select Xwayland themselves.
- `HOME` is the passwd home. `XDG_CACHE_HOME` isn't set, so caches stay in
  `~/.cache` on disk, not in the runtime, which is often RAM.
- With `--runtime` (tests and isolated runs), the session bus and the apps
  get `HOME=<runtime>/home` instead, created 0700, so an isolated run never
  writes to the user's home.
- Like a second login, the desktop's session bus starts its own settings
  and file services (xfconfd, dconf-service, gvfsd) against the user's
  home, next to those of any local session. A setting changed in both
  sessions keeps the last write, as with two local logins.
- Apps get `XDG_SESSION_TYPE=wayland`, `QT_QPA_PLATFORM=wayland`,
  `MOZ_ENABLE_WAYLAND=1` and `ELECTRON_OZONE_PLATFORM_HINT=wayland`.
  With a private X11 socket, the host sets `DISPLAY` and
  `GDK_BACKEND=wayland,x11` so GTK apps that require X11 can use it.
  Otherwise it sets `GDK_BACKEND=wayland`. It removes `LD_PRELOAD`,
  `LD_LIBRARY_PATH` and `SSH_*`.
- Apps start with a soft `RLIMIT_NOFILE` of 1024, keeping the hard limit,
  as systemd does by default. With this machine's 524288, GTK 3's uim input
  module loops `fcntl` over every possible fd and delays the first window
  by 3.2 s; at 1024 it appears in 0.19 s. Other old code does the same.
- The host is the input method (`ime-v1`, WINDOW_PROTOCOL.md). It offers
  `zwp_text_input_v3`, reports the focused field (its cursor rectangle and
  purpose) to the client, and gives the client's chosen text to the field
  as `commit_string` and `done`. Smithay's `text_input` module forwards
  only to a separate input-method client, so `text_input.rs` owns the
  Dispatch, as `shm.rs` does for pools. Built-in apps report their field
  through `App::ime()` and get the text as `Event::Input`.
- Apps' input-method modules: GTK chooses its own (`GTK_IM_MODULE` is
  removed, inherited values included): GTK 3.24 and 4 take text-input-v3
  on Wayland, and an app on X11 gets an X11 module, not the Wayland one,
  which would crash it (H2b). Qt: `QT_IM_MODULES="wayland;compose"` (Qt 6.7 and later read the list) and
  `QT_IM_MODULE=compose` (Qt 5's qtwayland has no text-input-v3), and
  `XMODIFIERS=@im=none`. There's no input-method daemon in the session;
  without a client input method, keys type as keys.
- Config comes from `~/.config/rdehost/session.json` (the passwd home): the
  Python host's keys plus `text_antialias` (default false; each attach
  then sets it from the client's profile, on for high only) and `autostart`, a list
  of argv. A new desktop starts with just the shell. To open Terminal
  automatically, set `"autostart": [["builtin:terminal"]]`.
  `demo` (default false) starts
  the `gtk-eight` test app. `server_max_bps` defaults to 10000000, the protocol's maximum, so
  the client's profile budget and `--speed` set the ceiling; an
  administrator can lower it.
  (The Python host's 128000 held every link to 128 KB/s. Unacknowledged
  media stay within the 64 KiB credit either way.)
- Apps always get `FONTCONFIG_FILE` pointing at a file in the runtime. It
  includes `/etc/fonts/fonts.conf`, then sets `antialias` to
  `text_antialias`, `hinting` true, `hintstyle hintfull` and `rgba none`.
  An attach rewrites it, and the toolkit settings, for its profile; apps
  read them when they start, so running apps keep theirs until H2 makes
  the change live.
  - The Lead verified that this alone switches GTK 3 apps (gtk-eight,
    Xfce Terminal, AbiWord) to unantialiased text, even with the GSettings
    memory backend.
  - GTK 4 has its own `gtk-font-rendering` setting; the defaults layer
    below sets it to `manual`.
  - Qt and Chromium follow it too, except Chromium's tab titles (measured;
    see the defaults layer).
- A second viewer must [confirm takeover](WINDOW_PROTOCOL.md#switching-viewers)
  for the current generation. Pending viewers cannot resize the desktop,
  send input or replace the controller. Start → Disconnect detaches only
  the current viewer and leaves the applications running.
- The desktop runs until Log Off or `stop`. On `stop`,
  apps get SIGTERM, then SIGKILL after 5 s.

## Remoting defaults layer

Calm apps cost fewer bytes and less CPU: no blinking cursors, no animations,
no smooth scrolling, no antialiasing. The host never edits the user's files,
and the user's own settings still win. A Lead's agent measured each
mechanism on the spike compositor with all 15 test apps (2026-10-27; data in
`tmp/defaults-check/`).

**Environment (H1).** These work and break nothing:

- Soft `RLIMIT_NOFILE` 1024 and built-in input methods (since replaced by
  ime-v1's Wayland modules), as in "Processes and files". First windows: GTK 3 3.3 s → 0.2–0.9 s, Firefox 4.8 s →
  1.5 s, LibreOffice 9.4 s → 3.0 s. App CPU at start: GTK 3 3.2 s → 0.1 s.
  The hard limit stays. Some apps raise their own soft limit (LibreOffice
  and VS Code to the hard limit, Firefox to 65536), and their children
  inherit it.
- `FONTCONFIG_FILE`, with antialiasing off and full hinting. Text goes mono
  in every toolkit except Chromium's tab titles. Small GTK text gets uneven
  letter gaps but stays readable.
- `GSK_RENDERER=cairo` and `QT_QUICK_BACKEND=software`, plus `--disable-gpu`
  for Chromium and Electron. Chromium, Electron and VS Code launch with
  `--ozone-platform=wayland` for text input unless the command selects
  an Ozone platform or platform hint. The host inserts its options before
  the literal argument separator `--`.

**Theme.** Apps get `GTK_THEME=RMDE` unless the user's environment
names another theme. Its colours, like the kit's and the KDE scheme's, are
exact RGB565 values (`docs/DESKTOP.md`), the 16-bit profiles' format. The
low profile's RGB332 maps them by the perceptual table in
`rdproto::color`, so dark greys turn black rather than the olive (36, 36,
0) that plain rounding gives. GTK 3 on Wayland otherwise takes its theme from
GSettings, where the same user's local desktop may have chosen one (the
user saw no RMDE theme on 2026-10-27: their dconf said `Xfce`).

**GSettings override (H2).** On Wayland, GTK 3 and GTK 4 take blink,
animation and font settings, and the theme, from GSettings
(`org.gnome.desktop.interface`), not from `settings.ini`.

- The host writes a schema directory in the runtime with a copy of that
  schema (and its enums), plus an override file:
  - `cursor-blink=false`, `enable-animations=false`;
  - `font-antialiasing='none'`, `font-hinting='full'`,
    `font-rendering='manual'` when antialiasing is off;
  - `gtk-theme='RMDE'`;
  - in `org.gnome.desktop.wm.preferences`,
    `button-layout=':minimize,maximize,close'`, so GTK title bars show
    the three buttons of every RMDE frame (GNOME's default shows only
    close; seen on bear, 2026-10-28).
- It compiles the directory with `glib-compile-schemas` and points
  `GSETTINGS_SCHEMA_DIR` at it. Overrides change only defaults, so the
  user's own dconf values still win. Hosts without the schema or the tool
  skip this, and the log says so.
- **Measured:**
  - GTK 4 entry blink: 315 commits → 2;
  - LibreOffice blink: 1.8/s → 0;
  - start-up animation commits: Thunar 18 → 4, Chromium 19 → 7;
  - Chromium's tab titles go mono.
- Keep `gtk-3.0` and `gtk-4.0` `settings.ini` in an `XDG_CONFIG_DIRS` layer
  as well, for hosts without the GNOME schema.

**What ignores both:**

- Qt/KDE cursor blink (KTextEditor, 2 commits/s). It needs plasma-integration
  with `CursorBlinkRate=0` in `kdeglobals`, or qt6ct; neither is installed
  here. `QT_QPA_PLATFORMTHEME=gtk3` was tried and rejected: it only slows
  the blink and adds 220 ms to start-up.
- AbiWord's own blink timer.
- VS Code: only its own `settings.json` controls it. The [guide](../../docs/guide.md#vs-code)
  recommends `"workbench.reduceMotion": "on"`, `"editor.cursorBlinking":
  "solid"`, `"editor.smoothScrolling": false` and
  `"terminal.integrated.gpuAcceleration": "off"`.

A blinking caret costs a few bytes a second at RGB332, so these leftovers
are cosmetic, not a bandwidth problem.

## Small hosts: a VPS with 256 to 512 MB, and the Pi Zero

The usual host is a VPS with 256 to 512 MB of memory and no graphics
acceleration, so memory comes first in the design. A Raspberry Pi Zero (one
ARMv6 core at 1 GHz, 512 MB) is a target too. The host never composites the
desktop and needs no GPU. It only copies damaged regions and encodes them; the
client composes.

**Budgets** (H1 measures them at 1920x1080 with gtk-eight and a terminal
mapped):

- `rdehost` RSS of at most 24 MB, including window pixels (2 B per window
  pixel), and a `serve-stdio` bridge of at most 2 MB of private memory;
- no periodic wakeups while nothing changes;
- Xwayland started only on demand.

**No GPU.** The app environment in the defaults layer above keeps toolkits
off software OpenGL, which is very slow on ARMv6.

**Codec.** [`windows-v1`](WINDOW_PROTOCOL.md) uses RGB332 on low and
RGB565 on other profiles. Changed cells share packets that a small adaptive
model codes closely. What they teach stays for the next ones, in at most two
states of 0.5 MB for all windows. Coding reads the viewer's and the window's
pixels where they are. A slow processor gets fewer cells to learn from. A
host that is slow for its link measures that and sends single cells with a
palette or an LZ4 block instead, which cost it far less. Scrolls copy pixels
that the viewer has. It also keeps up to 8192 cells that stayed on the screen
for a while, so another tab, a page or a menu can come back for a few bytes.
The host has no copy of those, only hashes that take less than 0.2 MB. An
optional [VP8 stream](#software-vp8) handles sustained motion.

**Desktop size** defaults to 1280x720 on hosts with less than 1 GB of RAM,
and a client's `resize-v1` request is capped at 1920x1080 there. When
capping a request, preserve the aspect ratio within the protocol limits.

**Builds.** `rdehost` links musl statically for x64
(`x86_64-unknown-linux-musl`), ARMv6 hard-float
(`arm-unknown-linux-musleabihf`, including the original Pi Zero)
and ARM64 (`aarch64-unknown-linux-musl`). D-Bus (a session bus for apps) and Xwayland are optional
companions: used when present, skipped with a log line when not.

A Lead's prototype proved the recipe on 2026-10-27 (`tmp/static-arm/`, with
a README; ignored, kept on this machine):

- musl 1.2.6 and libxkbcommon 1.7.0 built from pinned, checksummed sources
  with clang and lld; libxkbcommon is linked statically;
- a probe with rdehost's dependency set (Smithay 0.7, calloop, rustix) is
  1.68 MB stripped for ARMv6 and 1.80 MB for x86_64;
- under `qemu-arm -cpu arm1176` (the Pi Zero's core) it runs a Wayland
  display and a seat, serves a keymap to a client, and uses 4.2 MB of guest
  RSS;
- a full rebuild takes about 1.5 minutes.

**Keymaps.** Smithay creates its XKB context with `xkb_context_new`, which
returns NULL when no XKB data is on disk, and Smithay then crashes. The
library crate wraps `xkb_context_new` and `xkb_keymap_new_from_names` with
`-Wl,--wrap` (`cargo:rustc-link-arg` in `build.rs`, so test binaries get it
too), in every build, so tests cover the same path as the target:

1. With system XKB data, keymaps compile from the client's names (keymap-v1),
   with full fidelity: variants and options work.
2. Without it, the host uses a keymap embedded at build time for the
   layout, or `us` for an unknown layout. Variants and options are ignored,
   and the user is told, for example "Keyboard variant 'dvorak' isn't
   available on this host; using 'us'. Install xkb-data for variants and
   options." It goes to the log, and to a toast (`docs/DESKTOP.md`).

Nine layouts are embedded: `us`, `de`, `fr`, `gb`, `es`, `it`, `jp`, `ru`
and `cn`. They cost about 590 KB of the binary, uncompressed. That costs
disk, not RAM: unused pages are never read in.

**Linking.** Prefer static-pie, Rust's default for x86_64 musl, so the
executable image keeps ASLR. Use plain static (`relocation-model=static`)
only for a target where static-pie fails, and say so in the build script.

The static test suite uses `qemu-arm` and `qemu-aarch64` for the ARM
builds. See the [software VP8 measurements](../../docs/codec-eval.md#software-vp8-in-windows-v1-2026-12-17)
for real Raspberry Pi 5 encoding times.

**Apps:** on a Pi Zero, terminals, light editors and file managers are
realistic. Chromium no longer supports ARMv6, and VS Code doesn't run
there. On a 512 MB VPS, one heavy app (VS Code or Firefox, 300–500 MB) at
a time.

## X11 apps: Xwayland

User decision, 2026-10-26: X11-only apps run through Xwayland, as on every
major Wayland desktop. Examples are JetBrains IDEs (Java), Emacs without
pgtk, Wine, xterm and older games.

- Each X11 window becomes an ordinary surface, so streaming, window
  management, input and clipboard treat it like any Wayland window.
  Smithay's X11 window manager handles the glue, including clipboard
  bridging.
- Xwayland is an optional system dependency, like `ssh`. If it's missing,
  the host still owns the X11 display socket. When an X11 client connects,
  it identifies the app from the peer's pid, closes the connection, and
  alerts the user: "Kolf needs X11 support. Install the `xwayland` package
  on this computer." The alert goes in `apps.log`, and to a toast
  (`docs/DESKTOP.md`, "Notices"). Everything else
  keeps working.
- It starts on demand: the host listens on the X11 display socket and
  launches Xwayland when the first X11 client connects. That saves 30–60 MB
  on small hosts. It exits when its last X11 client closes (`-terminate`,
  without a delay, which Xwayland 22 doesn't accept), and the next X11
  client starts it again. After three failed starts, the host waits 30 s
  before the next and says so; a missing Xwayland gets only the install
  notice, for each app.
- A short-lived X11 probe can disconnect while the window manager is
  starting. A valid display reply followed by a clean exit is normal.
  A failed startup or timeout still produces an error.
- There's no GPU, so X11 OpenGL apps render in software.

## Compositor

One calloop event loop owns the compositor, input, delivery queues and
delta bases. Lossless encoding runs on that loop with a per-tick budget.
The optional VP8 worker receives its own copy of the moving pixels.
Smithay also uses helper threads to unmap destroyed shared memory pools.
The pool churn test checks that their count stays bounded.

**Advertised globals:**

- `wl_compositor`, `wl_subcompositor`;
- `wl_shm` (ARGB8888, XRGB8888);
- `wl_output` and `xdg-output` (desktop size, scale 1);
- `xdg_wm_base`;
- `xdg-decoration` and KDE's `org_kde_kwin_server_decoration`, both
  preferring server-side: the host draws the kit's frame (W8,
  `docs/DESKTOP.md`);
- `wl_seat`: keyboard with a US xkb keymap, and pointer;
- `wl_data_device_manager` and primary selection;
- `wp_viewporter`, `wp_fractional_scale_v1` (1.0);
- `wp_presentation`, `xdg-activation`, `wp_cursor_shape_v1` (cursors are
  accepted; shapes go to the client with cursor-v1);
- relative pointer and pointer constraints, for games;
- `xwayland_shell_v1`, in H3.

**Not advertised yet:** `linux-dmabuf` (there's no GPU here, and apps fall
back to `wl_shm`), text-input (no IME), layer-shell and screencopy.

**Buffers.** On commit, the damaged part of the surface tree is quantized
straight from the app's buffer into the window's canonical pixels, and the
`wl_buffer` is released at once. There is no intermediate BGRA shadow.

- Capture keeps RGB565, and A8 if something may show through. Toolkits often
  attach buffers with alpha to windows that they declare opaque, or that show
  none, such as VTE's terminals. Those are kept without. Once a window does
  show some, it has A8 for as long as it keeps its size, so it can't go back
  and forth, which would send it anew each time.
- What the viewer has of a window is mostly what the window shows. Then a
  mark for the cell says so (`shown.rs`), and no pixels are stored twice.
  Before the pixels of a marked cell change, the viewer's go aside in the
  negotiated format. They stay until new ones are sent or a new epoch
  replaces them, however long the window is hidden. A window's pixels change
  only through `Window::change`, `release` and `show`, which see to that.
  If a crop moves within a shared buffer, the host uses the old offset to
  check the remaining marked cells, even when the window size stays the same.
- The commands of a built-in app draw straight into its window's pixels.
- Pixels never cross the socket. The app's buffer lives in memory shared
  through `wl_shm` (a memfd passed once), and each frame costs about 100
  bytes of messages. The host reads only damaged regions, in one pass that
  also quantizes. Frames with no damage cost nothing.
- **SIGBUS safety.** A client can shrink its memfd after creating a pool,
  and a later read would raise SIGBUS and kill the whole desktop. The host
  must guard every read of client memory, as libwayland's
  `wl_shm_buffer_begin_access` does. Check whether Smithay's
  `with_buffer_contents` already does; if not, add a guard. H1 tests it with
  a client that truncates its pool while committing. Frame
callbacks fire after the copy, at most 60 Hz per surface. A fully hidden
window gets at most 1 Hz, which saves app CPU; on reveal it gets a frame
callback at once and repaints.

A storm window repaints most of itself many times a second. Its callbacks
wait for delivery and are limited to 10 Hz on the lossless path. A VP8
region supplies its own adaptive interval during playback. When Xwayland
has a new size to commit, the host lets the frame callback through at
the scheduled time even if pixels from the old size are still pending.

**Windows.** A SCENE window is one `xdg_toplevel` with its subsurfaces
flattened, or one `xdg_popup` stacked above its parent. Its content is the
xdg window geometry. Client-side shadows outside the geometry are dropped,
which saves bandwidth and alpha; the viewer draws its own instead
(`chrome-v1`). A window is opaque unless its surfaces have
non-opaque parts inside the geometry. With `chrome-v1` the host flags
floating windows (`Window::floating`), the active one, and as FRAME the
title bar that `stack_frames` keeps just under its window.

When the viewer requests `glass-v3`, built-in windows get a canvas with
alpha, and the kit leaves the frame's ground clear. The app says which parts
it draws solid (`App::solid`). A cell behind the clear parts, or within
the frost's reach of them, stays eligible for scheduling and delivery, and
so does one behind a round corner (`Window::covers`). Every attachment
repaints the built-in windows before the first pixels go out: as commands
that start by filling the window, they need no tiles.

SCENE carries at most 128 windows (windows-v1's limit): the topmost
128 that are mapped and not minimized. The rest count as covered until
they rise into the top 128, so a desktop with more windows never locks the
viewer out. A frame the host draws takes one of them, so about 64 framed
windows show at once; the cut falls on the lowest.

The viewer also budgets canonical and expanded pixels together (192 MiB
by default). When adding a window would exceed that budget, RMDE minimizes
background windows from the bottom of the stack and displays a notice.
The taskbar restores each window with a fresh epoch. Its app keeps running.
The host protects the focused window and parents of open popups. If even
these cannot fit, the cache limit still applies. An incoming viewer with
insufficient space cannot displace a connected viewer. A detached desktop
can use the same minimization policy on reattachment.

**Window management:**

- New toplevels cascade inside the work area. For server-side decorations,
  the first Wayland configure reserves space for the title bar.
  Both client-drawn and host-drawn windows fit the work area on first
  display and desktop resize, subject to the application's minimum size.
- A parented Wayland toplevel or managed X11 transient has its own
  controls. The taskbar and switcher list the family root. Raising a
  window raises its family, keeping descendants above their parents.
  Minimizing the group dismisses its Wayland popups. Restoring the group
  focuses its topmost toplevel. When a Wayland owner unmaps, its dialogs
  inherit its parent. Destroying the role removes the window even when
  the client keeps the underlying surface.
- A dialog can choose its natural initial size. If an application grows
  after mapping, keep the top-right controls reachable without repeatedly
  asking it to shrink.
- A click focuses and raises its target. An application that holds a
  pointer grab receives motion and button release even over the taskbar
  or a different window's frame.
- An xdg popup without an input grab leaves keyboard focus on the parent.
  Context menus fit within the work area when space permits. A fullscreen
  parent can use the whole output.
- `move` and `resize` requests start pointer grabs.
- Maximize fills the work area. Fullscreen fills the output and preserves
  the previous maximized state and the original restore bounds.
- Minimize removes the window from SCENE.
- Close sends `xdg_toplevel.close` to the selected Wayland toplevel or
  uses the X11 window manager's close request. Alt+F4 dismisses open shell
  menus and Wayland popups first. X11 override-redirect menus and overlays
  leave keyboard focus on the owner. For a recognized X11 menu, the host
  sends Escape after Alt is released only if the same owner and menu are
  still active and no other keys are held.

**Input.** Key commands take an evdev code and add 8 for xkb. The seat's
keymap comes from the client (`keymap-v1`, US by default), and wheel input
(`wheel-v1`) becomes axis events (see `WINDOW_PROTOCOL.md`, "Extensions"). Pointer
commands are hit-tested against input regions in stacking order. Takeover
and detach release held input, as today.

**Clipboard.** The host maps UTF-8 text up to 64 KiB to `clipboard_set`
and `clipboard_get`. It strips a single optional trailing NUL from a local
selection and rejects embedded NULs. For
[shared text](WINDOW_PROTOCOL.md#shared-text-clipboard), a viewer offer
installs a lazy selection. A built-in paste or a Wayland or X11 request
starts a single asynchronous read. The compositor holds up to four
reader descriptors and four built-in or control waiters for up to three
seconds. A built-in window can withdraw its own waiters when the paste
destination changes. Remote text copies notify the active viewer as soon
as capture finishes. Viewer replies never generate another copy notification.

**Files.** The host relays a remote path and request number for the
active viewer under [files-v1](WINDOW_PROTOCOL.md#file-transfers).
Only the initiating Files window can cancel its request. Closing the
window, viewer loss and takeover clear it. The viewer opens SFTP
independently, so the host handles no file contents for transfers.

## Failure handling

The desktop runs for months, so no app behaviour may take it down or make it
grow. A protocol error or a misbehaving client disconnects that client only.
The host never panics on client input.

**Errors end the desktop only when the host can't work at all:** failing to
create its runtime, sockets or event loop at start. An error while handling
one event (accepting a Wayland client or an attachment, starting D-Bus,
writing `session.json`, running out of fds or disk) is logged, and the host
carries on; at worst that one client or attachment is dropped. The daemon
raises its own soft `RLIMIT_NOFILE` to the hard limit at start (apps still
get 1024). When `accept` fails with EMFILE, the host stops polling that
listener for 100 ms instead of spinning, and logs it at most once a second.

**Window memory is bounded host-wide, and running out loses no work.**
Every app runs as the user, so this guards against bugs and the OOM killer
on small hosts, not against attacks.

- Native glibc daemon builds set a 128 KiB
  [mmap threshold](https://sourceware.org/glibc/manual/latest/html_node/Memory-Allocation-Tunables.html)
  before starting threads, like that of the bundled musl server. Surfaces and
  the coder's buffers then go back to the system at once instead of
  accumulating in the heap. This costs extra mappings.
- Captured pixels (2 bytes per opaque pixel, 3 with alpha, plus the flattened
  copy of a multi-surface window) stay within a quarter of RAM, at least
  64 MiB: 128 MiB on a 512 MB host. The viewer's pixels of cells that have
  changed since come on top.
- A commit that would pass the budget isn't captured. A new window stays
  out of SCENE; an existing one keeps its last pixels. The app is never
  disconnected for it. The user gets a notice at most once a minute ("Not
  enough memory to show more windows. Close some windows."), in the log
  and as a toast. The next commit after memory frees is
  captured as usual.
- A surface tree whose root has no role is never captured.
- When memory frees up, each window that was held back gets a configure,
  so it repaints and appears without waiting for the app.
- A client may hold at most 4096 `wl_buffer`s and 256 `wl_shm` pools, and
  all clients together 4096 pools. Past that the client gets a protocol
  error: no real app holds that many, and each pool costs an fd and a
  mapping (`vm.max_map_count` is 65530 on many hosts).

**Logs are bounded.** `apps.log` holds the apps' stdout and stderr and the
host's notes. At 1 MiB it is renamed `apps.log.1` (replacing the old one)
and a new one starts, so it never holds more than 2 MiB. The runtime is
often on tmpfs, which is RAM.

**An app crashes, is killed, or its connection drops:**

- Smithay destroys the client's objects. Its windows leave the next SCENE,
  and focus moves to the next window in the stack.
- Any pointer grab, popup grab or move/resize grab it held is cancelled.
- Its shm mappings are unmapped and its fds closed. The leak test kills
  1000 clients with SIGKILL in mid-commit, and RSS, fds and mappings stay
  flat.
- The child subreaper collects the exit status of every descendant. If a
  process that owned windows (matched through `SO_PEERCRED`) dies from a
  signal or exits non-zero, the user gets a notice, for example "Kate quit
  unexpectedly (signal 11)", plus a line in `apps.log`. Helpers without
  windows are only logged. Nothing restarts on its own, so a crashing app
  can't loop.
- **Clipboard:** the host keeps its own copy of the current text selection
  (up to 64 KiB, fetched when the selection changes). When the owner dies,
  the host offers that copy instead, so text copied from an app that then
  quit can still be pasted.

**An app hangs:**

- The host never blocks on a client. Writes are non-blocking, and each
  client's unsent events are bounded (1 MiB). A client that stops reading
  past that is disconnected, so one stuck app can't freeze the compositor
  or grow its memory. Pointer motion to a slow client is coalesced first.
- `xdg_wm_base.ping` goes to the focused window's client every 5 s while it
  has input, and before any grab. With no pong in 5 s, the window is marked
  "not responding" (on its taskbar button, and in `status`), and its grabs are broken.
- Closing a not-responding window offers Force quit. That sends SIGTERM to
  the client's process, then SIGKILL after 3 s.

**Processes left behind:** daemons forked by apps are re-parented to the
host, which is the subreaper, so `stop` still ends them. D-Bus-activated
services are children of the session's `dbus-daemon`, which is the host's
child.

**Companions fail:** if Xwayland crashes, its X11 apps die (with a notice),
and it starts again on the next X11 connection. If `dbus-daemon` dies, the
host logs it, starts a new one for apps launched later, and sends a notice.
It restarts the bus at most once every 10 s, and gives up after three
failures in a row, so a bus that can't start doesn't loop.

**The viewer goes away uncleanly** (client killed, ssh dropped, bridge
killed): the attachment ends on EOF, held keys and buttons are released,
grabs and clipboard transfers are cancelled, and the desktop runs on.

**The host itself crashes** (a bug): the apps lose their compositor and
exit. That can't be recovered, so it must be rare. The host records its
last exit reason in `session.json`. The next attach starts a new desktop
and shows a notice: "Your previous desktop ended unexpectedly at 14:02".

**Tests,** with a small test-only Wayland client that misbehaves on purpose
(H1). Each case must leave the host alive, other apps responsive, and
memory flat:

- killed with SIGKILL in mid-commit, 1000 times;
- stops reading while the host floods it with pointer motion;
- never answers ping, including while holding a popup grab;
- truncates its shm pool (SIGBUS);
- sends protocol errors (bad object ids, bad arguments);
- forks a daemon and exits;
- owns the clipboard and dies; then a paste from the remaining app gets
  the text.

## Streaming

This began as a faithful port of the Python host's `windows.py` and the
attachment logic in its `daemon.py`:

- SCENE and WINDOW_TILE, RGB332, XOR bases, LZ4;
- credit and APPLIED, the token buckets, visibility culling, priorities;
- the per-tick encoding budget.

The host compares XOR and replacement costs for each cell and paces
frame callbacks for busy windows. The end-to-end tests compare the
desktop client's pixels with the Python reference client's replay.
Continue improving [`windows-v1`](../../docs/development.md#graphics-protocol)
on both ends.

### Software VP8

The desktop client offers [`vp8-v1`](WINDOW_PROTOCOL.md#vp8_data-22-and-vp8_end-23)
by default. With no agreement, no video worker or codec context starts.
In `delivery/video/motion.rs`, sample ready, visible, opaque cells after
native drawing and scroll detection. Require repeated changes across
several samples and check the actual tile cost. Select a rectangle of
moving cells, with priority given to the focused window. Built-in drawing,
static sidebars and isolated edits stay on the exact path.

Where another window lies over a part, the rectangle may take in moving cells
that it hides, as long as half of the rectangle shows. Otherwise the cells
beside a smaller video would go as exact tiles without end and take the link
from it. The stream ends when less than half shows, or when only hidden cells
still move.

A repaint storm without video may draw one frame for each that is delivered
whole, which hides its motion on a narrow link. So it can request samples at its
ordinary 10 Hz ceiling while exact delivery is still catching up: for three
seconds when the window is new to the viewer, and later for two seconds
out of eight. A video that paused comes back that way.

For slow motion, require two comparable intervals between 200 ms and
four seconds in the focused window, with no recent typing. During each
interval the window's actual tile traffic must cost at least 150 ms of
link capacity and at least a quarter of the interval. At least half of
the window must show repeated changes. Reject a region when two thirds
of sampled pixels share a colour, as often happens with scrolling text.

One worker accepts one owned RGB565 crop at a time. It converts the
crop to I420 and encodes with one libvpx thread, zero lookahead and
no invisible pictures. The event loop never waits for a frame. A pipe
signals completion. Later source damage coalesces until the previous
picture has been queued. If a larger moving region persists outside the
current stream in the same window, the host ends that stream and samples
the whole window again. A new region starts with a keyframe. Video
fragments use the existing Flow and yield
to ordinary updates. During typing they reserve 1 KiB for key echoes.
When the first screen lane joins during playback, keep the region and
its pacing. After the old reader acknowledges the end of its stream,
send a new keyframe on the screen lane. Losing a reference forces a
new prediction chain.

Begin at the original region size. The host adjusts search effort, frame
interval and bitrate using measured work, queueing and link capacity.
Sustained overload can halve each dimension, twice at most. A size change
starts a fresh generation and keyframe. Sparse activity or refresh ends
the stream. The idle timeout is normally 400 ms. For slow animation it
can extend to 1.5 observed frame intervals, at most six seconds. Exact
replacement cells restore the last image. Lane loss also invalidates the
encoder and its outstanding work.

In `window_stream`, `vp8` reports negotiation. During playback
`vp8_region` gives the window, destination rectangle, coded dimensions and
generation. Compare successive `vp8_frames` counts to see complete frames
admitted to the send queue. `window_tile_bytes` and `vp8_bytes` count
tile and video data packets including RMDE framing. Other counters track
keyframes, encode time, errors and cells still awaiting exact repair.

### Raster scrolls and palettes (H5s)

For any window with `draw-v1`, the host samples up to 48 changed cells
and looks for matching rows within 256 pixels vertically. A candidate
needs three votes. Only byte-exact matches against known canonical rows
can turn into COPY. Each 64-pixel column has independent runs, so a
sidebar, caret or pinned header can stay in place. Downward movement
copies bottom first. The 8 ms pass deadline also bounds the search.
A pass takes at most 1,024 changed cells. Only those that the copies leave
unfinished need pixels of their own.

The host queues the copies when their cost is below the headers of
the tiles they eliminate. Only successful admission changes the bases.
Partial matches leave the rest dirty for normal tile encoding.
Without `draw-v1` the host sends tiles for the entire update.

A scroll sometimes arrives as a tiny cursor update followed by the
moving text. After a COPY on the screen lane the host can keep the next
small repaint there for two measured minimum round trips plus one media
interval. This applies only when the screen lane has no bytes in flight.
It avoids switching twice and waiting for an ACK between the two paints.
Resetting the lane clears the hint.

The tile encoder also tries up to 16 distinct
pixel values for each replacement and XOR mask. It keeps the smaller
representation, including palette headers. Neither optimization needs
an application name, toolkit hook or input event.

## Code layout and dependencies

A spike on 2026-10-26 confirmed it: Smithay 0.7 with `wayland_frontend`,
`desktop` and `xwayland`, and no default features, builds here in 19 s,
and the binary links only libc and libgcc.


- `proto/` (crate `rdproto`): framing, message types, the RGB332 and XOR
  helpers, and LZ4 policy, shared by the client core and the host. It is
  extracted from `rdcore` at the start of H1.
- `server/rdehost/` (crate and binary `rdehost`).
- `smithay` (`wayland_frontend`, `desktop`, later `xwayland`; no DRM,
  libinput or winit backends), `calloop`, `lz4_flex`, `serde_json`,
  `rustix`. libxkbcommon is linked statically, so there are no runtime
  libraries. Flattening is our own code, not pixman.
- The old experimental Rust port (`server/Cargo.toml`, `server/build.rs`,
  `server/host/*.rs`) is deleted in H1. Nothing builds or runs it.

## Tests

- **Unit:** the cases in `server/tests/windows/unit.py`, ported.
- **Apps:** `server/tests/apps.json` lists the curated apps. A probe like
  `shim_probe.py`, with `--host rust`, runs each in a temporary runtime,
  sends a click and a typed character, and checks that pixels changed.
- **End to end:** R3's `make e2e` with bear's remote command pointing at the
  Rust binary.
- **Leaks:** 1000 window create/destroy cycles and 200 attach cycles; RSS,
  fds and mappings stay flat.
