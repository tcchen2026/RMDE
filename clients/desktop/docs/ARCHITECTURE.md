# Desktop client architecture

`rdeclient` is the RMDE viewer for Linux, Windows and macOS. Each platform
ships a single Rust executable. It speaks RDH1 windows-v1
([protocol](../../../server/docs/WINDOW_PROTOCOL.md)) through the system
OpenSSH client. Its UI follows Microsoft Remote Desktop Connection (mstsc)
so mstsc users feel at home; no mstsc code or assets are used.

## Parts

| Path | Responsibility |
| --- | --- |
| `core/` (crate `rdcore`) | ssh process, RDH1 framing, scene and tile decode, canonical storage, composition, input queue, clipboard. No UI dependencies. |
| `app/` (crate `rdeclient`) | Command line, settings, WebSocket control, askpass, and the platform UI |
| `app/src/login.rs`, `app/src/connections.rs` | Shared destination parser, SSH aliases, user name hints and successful connection history |
| `app/src/gtk/` | Linux UI, GTK 4.0 and newer |
| `app/src/win32/` | Windows UI, Win32 through the `windows` crate |
| `app/src/macos/`, `app/src/macos_input.rs` | AppKit, MetalKit and Metal through `objc2`, plus portable geometry and input tests |
| `tests/` | Fake transport and end-to-end tests (Python is allowed in tests only) |

`clients/desktop/Cargo.toml` is a workspace holding both crates. Everything
except the UI lives in `rdcore` or shared `app` modules, so the Windows port
adds a UI and a key table, not protocol code.

The Linux binary links the system `libgtk-4.so.1` dynamically. Keep the
required imports at GTK 4.0. Read the loaded minor version before using
newer properties. GTK 4.12 adds fractional surface scale and 4.14 adds
fractional monitor scale. Earlier versions report integer scale factors.
GTK 4.8 introduced pixel scrolling and a unit getter with no corresponding
property. Only that getter needs an optional symbol lookup. Before 4.8,
scroll deltas use wheel units. GTK 4.18 reports the active keyboard layout.
On older versions the client accepts validated `XKB_DEFAULT_LAYOUT` and
`XKB_DEFAULT_VARIANT` values and otherwise uses the US layout.

The amd64 package installs `/usr/bin/rmde-client`. Every desktop client
embeds the same three gzip-compressed static Linux servers for x64,
ARMv6 hard-float and ARM64. The build includes their notices in each
distribution.
The client links against glibc 2.33 at build time to avoid importing newer
symbols from the build machine. APT supplies the runtime dependencies.
The Windows binary is a single `rmde-client.exe` cross-built here for
`x86_64-pc-windows-gnu`, with the MinGW runtime linked statically.

## Transport

The core runs the system `ssh`, as the Python reference viewer does. OpenSSH
handles host keys (checked before user authentication), keys, agents,
`~/.ssh/config` and ProxyJump. The client embeds no SSH crypto.

Windows resolves `OpenSSH\ssh.exe` under the system directory. When the
file is missing, the GUI offers **Settings** to open
`ms-settings:optionalfeatures` and **Retry** to check again. This happens
before askpass setup or SSH startup. Headless mode reports the installation
instructions on stderr. An explicit `--ssh-program` can still select
another executable. Errors for that program retain the original diagnostic.

```text
ssh -T -a -x -S none -o Compression=no -o ConnectTimeout=15
    -o ServerAliveInterval=10 -o ServerAliveCountMax=3
    [-o BatchMode=yes]                     (headless only)
    [-F config] [-p port] [-i identity -o IdentitiesOnly=yes]
    -- destination "~/.rmde/rmde-server serve-stdio"   (default after installation)
    -s -- destination rdehost             (empty Remote command field)
    -- destination "remote command"       (custom command)
```

The GUI asks for passwords, passphrases and unknown host keys through
OpenSSH's askpass. ssh gets `SSH_ASKPASS=<own exe>`,
`SSH_ASKPASS_REQUIRE=force` and `RDECLIENT_ASKPASS=1`. When `rdeclient` starts
with `RDECLIENT_ASKPASS=1`, it shows one dialog for the prompt in `argv[1]`,
prints the answer and exits (1 on Cancel):

- a prompt ending in `(yes/no/[fingerprint])?` gives the host-key dialog,
  which shows the message with its fingerprint and offers Connect and Cancel;
- any other prompt gives a masked credential dialog. For server passwords,
  the dialog also suggests adding a public key. The broker still sees the
  exact SSH prompt. Key passphrases and one-time codes get no suggestion.

OpenSSH itself refuses changed host keys; the UI shows its message.

### Per-user installation

Only the first SSH connection for the default command runs the check in
`core/src/install.sh`. It uses the authenticated login's home directory.
The client includes the compressed length, POSIX checksum and original
length for each available architecture in the command. The script checks
`uname -s -m` before creating any files. It selects x64 for Linux x86-64,
ARMv6 for supported little-endian 32-bit ARM machines and ARM64 for
AArch64. An unsupported machine fails without an upload. When the
installed executable matches the selected checksum and size, the script
starts the bridge directly. The bridge receives the original
HELLO, so a normal login needs no extra round trip. SSH authenticates the
transport. The checksum detects file differences and incomplete copies.

For a missing or different file, the script consumes exactly the first
HELLO and returns an installation request (`RMI1`), a replacement request
(`RMU1`) or a version check (`RMV1`). The four bytes are immediately
followed by `x64`, `armv6` or `arm64` and a newline. The version check
adds a bounded version line. These prefixes belong to the embedded SSH
script and client, before RDH1 begins. The client accepts only the three
known names and binds the selection to this connection's confirmation.
It compares the numeric release and
then the source commit timestamp within a release. A newer server offers
a link to the fixed GitHub releases page, Try Connecting (`=` and HELLO,
no upload), and Cancel. The protocol number is independent of the build.
The client reads these prefixes before the RDH1 parser.
All other bytes, including a normal RDH1 header, go to the parser unchanged.
Only a positive answer in the native dialog sends `+`, the specified
number of gzip bytes for that architecture and the original HELLO again.
Cancel and headless mode
close the connection without granting permission.

The installer rejects symbolic links and shared writable directories.
It verifies the temporary executable in `~/.rmde/`, sets mode 0700 and
publishes it atomically. New installs cannot overwrite a concurrent
install. The script then starts the bridge on the same stream. Screen
lanes skip the check. Custom commands and SSH subsystems retain their
existing startup behavior.

stdout carries only RDH1. stderr is drained continuously; the newest 8 KiB
is kept for error details.

## Protocol rules the server enforces

The daemon closes the attachment, often silently, on any of these
(`server/rdehost/src/daemon.rs`, `handle` and the main loop):

- HELLO is `{"version":1,"action":"attach","max_bps":M,
  "credit_bytes":4194304,"render_mode":"windows-v1",
  "window_cache_bytes":201326592,"extensions":["wheel-v1","keymap-v1",
  "repeat-v1","resize-v1","pacing-v1","lanes-v1","draw-v1","ime-v1",
  "cursor-v1","chrome-v1","profile-v1","vp8-v1"],"profile":"medium",
  "draw_font":"<rddraw::ART_SHA256>","keyboard":{...}}`, plus
  `desktop_size`. M comes from `--speed`: auto, the default, sends
  10000000 (the server's maximum), so the link and the server's
  `server_max_bps` set the rate. With `pacing-v1` the credit may be up to
  4 MiB: it only bounds what is unacknowledged, and the host's estimate of
  the link decides what is in flight. Without it, the server accepts
  8192..65536. HELLO must arrive within 3 s of the bridge connecting; it is
  written at spawn.
- Every later message carries the WELCOME generation. So nothing but HELLO
  is sent before WELCOME (no PING, APPLIED or COMMAND), and input calls fail
  until then. WELCOME can take 8 s when the host starts a new desktop.
- Pointer x and y must be inside the desktop; the core clamps them. With
  `resize-v1`, a pointer sent before DESKTOP arrives may lie outside a
  smaller desktop, so the host accepts up to 3839 by 2159 and clamps. Buttons
  are 272, 273 or 274; keys are 0..767; states are 0 or 1. The core rejects
  anything else locally.
- The host bounds inbound messages with token buckets: COMMANDs at 1000/s
  with a burst of 2000, and all messages at 4000/s with a burst of 8000. (The
  original per-read cap of 128 messages closed attachments after network
  stalls.) The writer sends at most 200 COMMANDs per second, so typing 100
  characters takes about 1.3 s.
- At most one `clipboard_get` is in flight, until its reply or 3 s. The host
  closes the attachment at 4 pending reads.
- An unacknowledged tile older than 10 s closes it (`apply_timeout`); only
  APPLIED clears that. No input for 30 s also closes it; PING clears that.
- Clipboard text must be under 65536 UTF-8 bytes, without NUL, and its JSON
  must fit the 131072-byte payload. The core rejects anything else locally.

Interactive clients negotiate [files-v1](../../../server/docs/WINDOW_PROTOCOL.md#file-transfers)
when clipboard sharing is enabled. The file clipboard stays local. File
lists are never sent by text synchronization. GTK reads file URLs, Windows
reads CF_HDROP and AppKit reads file URLs from the pasteboard. An upload
shows a scrollable snapshot of the local paths and remote folder. The
default is Cancel. A download always opens the native Save As dialog.

Approval starts one worker using the same SSH destination, options and
askpass helper with `-s` and the `sftp` subsystem. The client implements
the needed SFTP v3 requests in Rust. It sends paths as length-prefixed
strings and limits file data to eight outstanding requests of up to
32 KiB each, paced at half the negotiated byte rate. Files are staged
in the chosen directory and published without replacing existing files.
Upload collisions get numbered names. The client removes unfinished
files on cancellation where possible. A lost SSH connection can leave
a hidden `.rmde-*.part` file on the server.

An existing desktop returns a [session choice](../../../server/docs/WINDOW_PROTOCOL.md#switching-viewers)
before WELCOME. The core exposes it through the same one-shot prompt as
installation and update. **Connect** or **Take Over** resends HELLO with
the offered generation. **Log Off** requires a second confirmation before
requesting a new desktop. **Cancel** is the default. A headless caller must opt in with
`--takeover`, which allows one confirmation. A new generation needs a new
decision, even on a manual reconnect.

The old viewer receives REVOKED with reason `replaced_by_new_login`.
A confirmed Start → Disconnect sends `user_disconnect` and closes the
window without a second prompt. EOF remains authoritative on transport loss.

WELCOME in the test fixture has only `generation`, `width`, `height`,
`render_mode`, `pixel_format`, `window_tile`, `window_cache_bytes`,
`max_bps` and `session_id`; the core requires no other field.

## Core

Threads:

1. **Reader.** Reads ssh stdout, parses frames and applies them to the model
   under one mutex. After each read that applied media, it sets the pending
   APPLIED to the newest sequence and calls the wake callback.
2. **Writer.** Drains one FIFO into ssh stdin. Writes may block here, never
   in callers. One pending APPLIED is kept and replaced, since APPLIED is
   cumulative. An unsent pointer move is replaced by a newer one. Key and
   button transitions are never dropped. COMMANDs are paced as above. Above
   1024 queued frames, the attachment closes. After WELCOME, it sends `PING`
   after 5 s without other output.
3. **Stderr.** Keeps the newest 8 KiB of ssh stderr.

The wake callback runs on core threads. It must not block or call `close`,
which joins those threads. A wake that races with `close` may still run once
after it.

Rust interface for the UI and control code (names may change; behaviour may
not):

```rust
Session::connect(target: Target, wake: Arc<dyn Fn() + Send + Sync>) -> io::Result<Session>
session.status() -> Status        // state, size, generation, media_frames, bytes, reason
session.ssh_log() -> String
session.frame(|f: &Frame| ...)    // composes dirty blocks; f has bgra, size, stride,
                                  // dirty rect and the media_frames it reflects
session.pointer_move(x, y); session.pointer_button(x, y, button, pressed);
session.key(evdev, pressed); session.release_all(); session.refresh();
session.desktop_size(size)        // resize-v1; DESKTOP changes the frame's size
session.clipboard_set(text); session.clipboard_request(); session.clipboard_take() -> Option<String>
session.close()                   // detach, close stdin, kill ssh after 2 s
```

`Target` holds destination, port, identity, ssh config, remote command, ssh
program, max_bps, and whether to use askpass (GUI) or `BatchMode` (headless). A
destination starting with `-` is rejected. Without WELCOME after 30 s
(120 s when askpass may be waiting for a password), the session closes. It reconnects on its own only after a stall (see "Connection speed and
reconnection"), never after a takeover. The first frame
reports the whole desktop dirty. The last image stays readable after the
session closes. The close reason is the REVOKED reason, a protocol error, or
the transport's exit.

Model and pixels follow the Python reference decoder
(`server/tests/reference/client.py`, `window_client.py`) and the server's rules:

- A whole SCENE is validated before any change: revision +1, at most 128
  windows, sizes, epochs, and cache cost `sum(w*h*(4+colour_bytes+alpha))` against the
  negotiated limit (request 192 MiB; use the smaller echoed value).
- Each window keeps canonical RGB332 or RGB565 pixels with optional A8 and an
  expanded premultiplied BGRA cache. Unseen cells of an opaque window show
  gray `#e0e0e0`; those of one with alpha show nothing. Neither has an XOR
  base. Composition never writes either buffer.
- Every accepted tile and DRAW is decoded in media-sequence order.
  Scroll copies update canonical storage before residual XOR tiles.
  Single-cell LZ4 expands to the exact packed index length or the full
  cell size. A palette has at most 16 entries and never survives its tile.
  Encoding 8 has many [joint cells](../../../server/docs/WINDOW_PROTOCOL.md#joint-cells).
  `rdproto::cells` decodes them with the same model that coded them. It
  names the cells it learns from, which must already be initialized, and
  reads those where they are. The model writes all cells of a valid packet or
  none. Other cells keep their bytes, damage state and XOR eligibility. A packet
  writes at most 256 cells and learns from 1024, so a hostile one costs a
  bounded amount of work. What packets teach stays in up to seven slots of at
  most 0.9 MB until the connection ends. The host decides which it uses.
  Encodings 9 and 10 [keep cells](../../../server/docs/WINDOW_PROTOCOL.md#kept-cells)
  and bring them back. The model holds up to 8192 of them until the
  connection ends: at most 16 MiB in RGB332, 32 MiB in RGB565 and half as
  much again with alpha. The window cache limit doesn't count them.
- Composition is bottom to top, in integers, over dirty 64×64 blocks only.
  [The look](#the-look) defines it. One `paint` serves the canvas and
  observer hashes. The Python reference composes the same pixels with its
  own code (`server/tests/reference/look.py`).
- A frosted surface needs up to 64 pixels around what it shows. `reach`
  walks the layers bottom to top to find what a change alters, and in
  reverse for what painting that reads. Partial paints work in scratch
  space and copy only pixels with complete input. Observer reads use the
  same margins. The effect leaves both window caches untouched.
- `APPLIED` tracks committed media state. A final video fragment waits
  for ordered decode and installation. Earlier fragments release credit
  after validation and storage in the bounded assembly buffer.

Memory follows the cache rule: canonical 1 or 2 bytes plus 4 BGRA bytes per
window pixel, plus 8.3 MB for a 1920x1080 composed desktop.

### Video playback

The connection dialog saves the VP8 preference with each successful
login. Old entries and new connections default to enabled. The command
line accepts `--no-vp8`. Only offer
[`vp8-v1`](../../../server/docs/WINDOW_PROTOCOL.md#vp8_data-22-and-vp8_end-23)
when enabled and require confirmation in WELCOME.

The reader for the stream's lane checks the media sequence and window
epoch, then assembles up to 4 MiB for one frame. It validates the frame
header, including keyframe dimensions, before invoking the pinned
libvpx decoder. The reader releases the connection mutex for decoding
and colour conversion. It checks ownership again before installing a
complete picture. A lane close, resize, takeover or disconnect invalidates
outstanding work. Every session owns independent state.

The window overlay is separate from canonical and expanded pixels.
The common paint path applies it before higher windows, including glass
effects. A frozen picture keeps coverage per 64×32 cell until lossless
replacements arrive. Snapshots and rectangle observers use the same paint
path as the native views. Decoding and assembly are never UI-thread work.

### The look

The viewer draws everything around the windows' pixels itself: it costs the
link nothing, and it stays sharp and still on a slow one. `core/src/compose.rs`
has the code. All values are integers, rounded down unless said otherwise,
colours are RGB here, and every pattern is anchored to the desktop's grid. So
painting a part gives the pixels that painting everything would.

For each window from the bottom up:

1. **Shadow and hairline** around a floating window's outline, just before
   its lowest entry. The shadow has two layers of black, each a rectangle
   with soft edges: smoothstep over `reach` pixels either side, moved down by
   `fall`. The active window's are (reach 8, fall 2, strength 44/256) and
   (32, 14, 100/256); the others' (8, 2, 40/256) and (18, 6, 56/256). Nothing is
   drawn where the window will cover it. The hairline is the pixel around the
   rounded outline, (128, 136, 150) at 112/255: it shows on light and on dark.
2. **Glass**, if it has any. The desktop below is averaged on 8-pixel
   squares and blurred with two passes of a seven-square box each way. Then
   colours are strengthened by 7/4 around their brightness and laid over the
   surface colour. On a light surface, (243, 247, 251), a dark backdrop weighs
   40/256 and a bright one 72/256. On a dark one, (22, 28, 36), a dark
   backdrop weighs 100/256 and a bright one 48/256. That keeps text readable
   over anything. Straight lines join the squares' centres, dithered with a
   4×4 pattern so slow gradients show no bands.
3. **The window's pixels**, then its video, if it plays one.
4. **Round corners** of radius 10, from 8×8 samples per pixel: what was
   there before the window shows outside them.

The **wallpaper** is a night sky from near black to deep blue with a violet
and a teal glow, defined by where a point lies across the desktop, so it
looks alike at every size.

`clients/desktop/tests/test_draw_reference.py` keeps a stream with every
kind of window and the hash of the reference's picture after each frame. The
core's tests compare with those.

Glass is off by default. It needs no animation, timer or extra network
updates: the client only repaints what a change below it reaches.

## Connection speed and reconnection

The user picks a **connection profile** under Connection speed, as in
mstsc's Experience tab (the user, 2026-10-28): **Low** (under 2 Mbps),
**Medium** (2–10 Mbps, the default), **High** (over 10 Mbps) or **Huge
latency** (satellite). A profile sets the colour mode (256 colours for
low, 16-bit for the rest), a bandwidth budget (2 Mbps, 10 Mbps, none, and
10 Mbps) and text smoothing (on for high only); `profile-v1` in
`server/docs/WINDOW_PROTOCOL.md` has the details. A budget is a ceiling,
not a rate to sustain. `--speed` on the command line can lower it; the
effective ceiling is the smallest of the budget, `--speed` and the host's
`server_max_bps`.

**Pacing is always adaptive, below the ceiling.** The host estimates two
values from APPLIED timing:

- the bottleneck rate: the highest delivery rate over the last ten or so
  round trips;
- the minimum RTT over the last 10 s.

It paces at the estimated rate. It allows the rate times the minimum RTT
in flight, plus a small margin, instead of a fixed credit. When the RTT
rises more than about 50 ms above its minimum, a queue is building, so it
backs off. Now and then it probes upward. So a link slower than the setting
needs no special handling: the queue stays short, and keystrokes don't wait
behind bulk data. Interactive updates (cells that change soon after input,
and the focused window) go first; background and storm windows share the
rest.

**Lanes** (`lanes-v1`, draft, job T2): the client also opens a
disposable screen connection and a spare, and the host switches to the
spare when the screen connection stalls. Before resending a dropped lane's
cells, the host says so on control (LANE), and the client stops reading
that lane, so its late bytes can't apply over the resend. Lanes log in like
the first connection; the client remembers the typed password or
passphrase in memory for the session, so the user is asked once (and again
only if a remembered one fails). Input, acks, the
shell and the focused window's small updates stay on the first connection,
so a lost segment of bulk pixels doesn't hold back a keystroke's echo. The
rest of this section applies to the control connection.

**Reconnect only for a stalled connection.** A TCP connection can stall in a
way a fresh one won't: after a burst of loss, Wi-Fi roaming, or a NAT or path
change. If no APPLIED progress arrives for 3 s while data is in flight, or
ssh's keepalive fails, the client opens a new ssh connection in parallel
(make before break). Only ssh setup overlaps: the resuming HELLO replaces
the old attachment at once, so there is never a second viewer. Then:

- it resumes the attachment on the new connection;
- it switches over once the new one delivers;
- it keeps the canvas on screen throughout, with "Reconnecting…" in the
  status;
- it retries with backoff for up to 2 minutes, then shows the
  disconnected dialog.

**Resume.** WELCOME gives a random resume token. A resuming HELLO carries
the token and the last media sequence the client applied. The host keeps
the previous bases of the cells in each unacknowledged message, which the
credit already bounds. It rolls back anything after that sequence and
continues with deltas, so a reconnect costs no full refresh. The host
keeps a detached attachment's state for 30 s.

**Takeover always wins.** A resume after another viewer has attached fails
with the takeover reason. The client then shows the takeover dialog and
doesn't retry.

The host reports its rate estimate, minimum RTT and queued bytes in a small
periodic STATS message, for the status display and for stall detection.

Adaptive pacing is the windows-v1 extension `pacing-v1`
(`server/docs/WINDOW_PROTOCOL.md`; job HP). The rest isn't in the protocol
yet: Auto requests 10000000 (the server's maximum) and the host's estimate
does the rest, a ceiling is sent as `max_bps`, and there is no STATS
message and no automatic reconnect.

## User experience (mstsc model)

**Connection dialog**

Launching without a destination opens a native window on each desktop.
The compact view has an editable **Computer** list, the user name,
**Show Options** and **Connect**. The list starts with successful logins,
then adds distinct literal SSH `Host` aliases. Only a previous login can
preselect a destination. Selecting a saved entry restores its options.

- All platforms and the CLI parse `[user@]server[:port]`. IPv6 literals
  with a port use brackets. The SSH destination keeps the alias and the
  optional user name. A separate `-p` carries the explicit port. Conflicting
  port values fail before SSH starts.
- On **Connect**, the typed user takes precedence. A matching `User`
  directive lets OpenSSH supply the login. Otherwise the GUI opens a user
  name dialog before starting SSH. Cancel returns to the connection window.
  Command-line destinations use OpenSSH's normal user selection.
- For hints, read `~/.ssh/config` and `/etc/ssh/ssh_config` on Unix or
  `%USERPROFILE%\.ssh\config` and `%ProgramData%\ssh\ssh_config` on Windows.
  An explicit `-F` replaces both paths. The reader handles `Host` patterns,
  exclusions, `User`, `Port`, `Include` and `Match all`. It skips dynamic `Match`
  blocks, so those accounts may still get a user name prompt. Opening the
  list runs no commands. SSH evaluates the original configuration on login.
- Successful GUI connections, including ones started from the command
  line, update `rdeclient/connections.json` in `$XDG_CONFIG_HOME`
  (default `~/.config`) or `%APPDATA%`. Keep ten entries in most recent
  order, keyed by destination and port. Write atomically with private
  permissions. Store settings and identity file paths only, never secrets.
- The network profile uses the host or SSH alias and effective port.
  Ignore the SSH user, fold host case and normalize numeric IP addresses.
  Prefer an explicit port, then the first matching static `Port`, then 22.
  Keep a port learned from config distinct from an explicit `-p`. A config
  change can therefore select a different profile without changing SSH
  arguments. Different aliases remain distinct.
- `login::Logins` resolves the profile on text edits and list selection.
  A profile chosen before an address is pending in that dialog until
  connection. After WELCOME, atomically save the login and the server's
  profile in the same file. The `profiles` map holds non-default choices
  by address and port, so a profile survives eviction from the recent
  list. Returning to Medium removes that key. Identities and display
  options stay with each login. A cancelled or failed login never updates
  the file. GUI launches with a destination respect `--profile`.
  Headless calls bypass history.

**Linux and Windows**

- **Show Options** opens five tabs.
  - **General**: Computer, User name, Identity file (Browse).
  - **Display** offers resolution and DPI scaling (both Auto), full
    screen (default) or a 1:1 window, and a connection bar (on).
    *Enable glass effects* is off by default. The saved
    connection's `glass` setting controls the HELLO offer.
  - **Local Resources**: *Apply key combinations* (Alt+Tab, Super/Windows
    key) on this computer, on the remote computer, or only in full screen
    (default) and *Clipboard and files* (on).
  - **Experience**: Connection speed, the four profiles (default
    Medium). A Reconnection option joins it when stall reconnect exists.
  - **Advanced** contains only Remote command. Display the default
    `~/.rmde/rmde-server serve-stdio` as a placeholder. A blank command
    selects the bundled installer. The SSH port belongs in Computer.
    Only the explicit `--subsystem` option selects the SSH subsystem.
- Connect shows a progress dialog with Cancel. Failure shows a message with
  a Details section holding the ssh stderr tail. A successful attach saves
  the entry to the recent list.
- On Linux the editable Computer field is a `GtkComboBoxText`, deprecated since GTK
  4.10 but still supported in GTK 4; GTK 4 has no editable replacement.

**Session window:**

- Title `<computer> - RMDE`. Full screen is the default, from the
  dialog and from the command line (`--window` for a window), as in mstsc.
- **Full screen.** An mstsc-style connection bar drops down at the top
  centre (pin, computer name, minimize, restore, close). It starts
  unpinned: it shows for 1.5 s, hides 1.5 s after the
  pointer leaves, and comes back when the pointer touches the top edge.
  Ctrl+Alt+Break toggles full screen.
  The connection bar is implemented in each platform UI directory.
- **Windowed** uses one physical pixel per desktop pixel. Scrollbars
  expose content outside the viewport. **Full screen** scales the entire
  desktop to fit, preserving the aspect ratio. Position the pointer and
  input method using the same transform. Empty margins ignore clicks.
  The window menu offers Full screen, Refresh and Disconnect.
- Keys are physical: Linux evdev = hardware keycode - 8; Windows uses a scan
  code table. With `repeat-v1`, the system's key repeats are sent as
  repeats (`state` 2), and the remote apps don't repeat on their own;
  without it, repeats are dropped. System combinations go to the remote
  per the option above. GTK uses `gdk_toplevel_inhibit_system_shortcuts`;
  Windows uses a low-level keyboard hook while focused. Focus loss releases
  held keys and buttons.
- **Input method** (`ime-v1`): while the host reports an active text field,
  the window's `GtkIMMulticontext` sees keys first, with `use-preedit`
  off so the input method draws its own preedit and candidates, placed at
  the field's cursor rectangle. Its `commit` goes to the host as COMMAND
  `text`; keys it doesn't consume go as keys. For `password` fields, and
  while inactive, keys go straight to the host.
- Buttons: left 272, right 273, middle 274.
- **Cursor** (`cursor-v1`): the client sets the canvas's cursor to the
  host's shape (a CSS name), image or none. The taskbar, Start menu and
  notices are the host's windows, so the client has no shell code
  (`docs/DESKTOP.md`).
- When the host accepts `wheel-v1`, wheel and touchpad scrolling go as axis
  values, 120 per notch. Smooth deltas are passed through.
- HELLO offers `keymap-v1` with the user's layout (Linux: the XKB names in
  use; Windows: the active keyboard layout mapped to XKB names), so the
  remote layout matches the local one.
- GTK observes clipboard change signals. A local change advertises
  text availability. A remote paste starts a versioned asynchronous read.
  A remote copy updates the system clipboard immediately. No focus change
  is needed. Both directions are described in
  [clipboard-v1](../../../server/docs/WINDOW_PROTOCOL.md#shared-text-clipboard).
- Closing the GTK or Windows session window asks before disconnecting.
  Start offers Disconnect and Log Off. Only Log Off ends the desktop.
- The takeover notice explains that applications are still running and
  simultaneous users need separate Linux accounts. GTK and Windows offer
  **Reconnect** and **Close**. No client automatically reclaims a desktop.
- **BBR advice** (job B1): when the user closes the window and WELCOME had
  `tcp_congestion` other than `bbr`, the client detaches first, then says
  "This connection can be faster." with *Don't show this again for 30
  days* and OK, and ends after it. Hidden computers, by host name, are kept
  in `bbr.json` next to the recent list, each for 30 days. A signal or a
  control `close` ends without the message.

Settings and the recent list are stored in `~/.config/rdeclient/` (Windows:
`%APPDATA%\rdeclient\`).

`app/src/display.rs` determines the virtual resolution once per login.
For Auto, divide physical monitor pixels by the system scale or the
selected percentage. Fit the result within the protocol bounds and round
to even pixels. A fixed preset takes precedence. HELLO carries the size
with wire scale 1. The host can grant a smaller size. A window resize or
full-screen toggle only changes the view. An explicit `desktop_size`
control request can still renegotiate the live desktop via `resize-v1`.

**Not yet possible with the host:** audio, drives and printers.

## macOS UI

The macOS 13+ app shares `rdcore`, connection settings, askpass broker,
control server and Unix wake socket with the desktop client. It defaults
to `/usr/bin/ssh`. The AppKit panel uses an editable `NSComboBox` and a
user name field. **Show Options** reveals the identity file, remote
command, profile, resolution, DPI, full screen, glass and clipboard settings.
Cancel is the default when SSH asks to trust an unknown host.

- `macos/application.rs` owns one AppKit run loop. Its delegate retains
  one modeless Connection Center and a set of independent session windows.
  [Dock menu](https://developer.apple.com/documentation/appkit/nsapplicationdelegate/applicationdockmenu%28_%3A%29)
  items use monotonically assigned IDs. Closing a window cannot retarget
  a menu item to another connection. Reopening with no windows brings up
  Connection Center. Closing the center never closes a session.
- Each window owns its own SSH session, credentials broker, file prompts,
  Metal renderer, input state and clipboard offers. Authentication and
  transfer sheets attach to the requesting window. The optional local
  control token remains bound to the first window.
- AppKit observes a shared wake socket through `NSFileHandle`. Each
  window has a pending flag. The delegate drains the socket, updates only
  pending or closing views and rearms it on the main thread. A paused
  `MTKView` repaints on demand. SSH shutdown runs off the UI thread.
  Quitting joins pending disconnects. Transport loss never takes control
  back from another viewer.
- The core produces a composed BGRA desktop. Only rows in the damaged
  rectangle are packed for upload. A new texture takes a complete frame.
  Each command uses a fresh Metal buffer, retained until the GPU finishes.
  Uploads and draws share one queue with at most three commands in flight.
  The Metal shader embedded in the executable compiles at startup.
- The viewport, pointer and IME caret use the same backing pixel coordinates.
  An `NSScrollView` holds the full Metal document at 1:1 in a window.
  Full screen sizes the drawable to the viewport and lets Metal scale it.
- Physical key codes map to evdev. The host starts with the US keymap.
  When the host reports a text field, `NSTextInputClient` keeps preedit
  local and forwards committed text. Password fields receive physical keys.
  Focus loss releases held input. The client checks the pasteboard change
  count before forwarding key presses and mouse clicks. After a remote copy
  it records its own change count to avoid sending the text back.

On a Mac, check the signed bundle with `codesign --verify --strict RMDE.app`.
Test an SSH key and a password, unknown and changed host keys, takeover,
clipboard copies and delayed paste requests, text composition, moving between
Retina and non-Retina screens, scrolling and full screen. Verify idle GPU
activity and texture uploads with Metal validation enabled.

## Windows UI (R6b)

The Windows client behaves as the Linux one above; these are the choices
that differ. Design by the Lead, 2026-10-29.

- **One UI thread.** The message loop waits in
  `MsgWaitForMultipleObjectsEx` on the wake event (`Wake::handle`); on a
  wake it drains the event, then runs the same steps as the GTK app's
  `wake` (progress, WELCOME, the session window, lanes, termination).
  Windows' own modal loops (moving, sizing, the window menu) don't
  return to it, so the session window checks the event on a 15 ms timer
  while one runs.
- **A GUI program.** `rmde-client.exe` uses the Windows subsystem, so no
  console window opens beside it; started from a console, it attaches to
  it for `--help`, errors and headless output. The hand-drawn RMDE mark
  has a two-by-two arrangement and a mint E. Linux uses the scalable SVG.
  Windows and macOS share the Rust rasterizer in `windows/icon.rs`, with
  a pixel-aligned drawing at 16 pixels. All letterforms use geometry.
- **Look.** A manifest, linked in by `build.rs` with `windres`, selects
  Common Controls 6, per-monitor DPI awareness (v2) and UTF-8; dialogs
  use the system message font and scale by the window's DPI. Dialogs
  are modeless and made from an empty template, so Tab, Enter, Escape
  and mnemonics work as in any Windows dialog. Layouts follow the GTK
  ones: the accent blue banner, a white body, and the buttons on a pale
  row. Every message (progress, errors with Show Details, the close
  question, takeover, host keys, passwords, the BBR advice) is one
  message box with an optional heading, check box, details, password
  field or moving bar.
- **The system menu** includes Full screen, Refresh and Disconnect
  above Close. There
  is no status line; the title carries the state: "host - RMDE", or
  "host (connecting…) - RMDE" and "host (disconnected) - RMDE". Keys,
  Alt and F10 included, go to the remote computer, so the menu opens
  from the title bar.
- **Drawing.** Frames go into a DIB section of the desktop's size; only
  the damaged rectangle is copied and invalidated, at most 60 times a
  second. A 1:1 view uses `BitBlt`. Full screen uses `StretchBlt` with
  `COLORONCOLOR` for exact pixel repetition at integer magnification.
  Keep a stable source and destination when painting a clipped update.
  The Windows client uses [per-monitor DPI awareness](https://learn.microsoft.com/en-us/windows/win32/hidpi/high-dpi-desktop-application-development-on-windows)
  and the login monitor's DPI for Auto.
- **Keys.** WM_KEYDOWN/UP and their SYS forms give the scan code and the
  extended bit; `windows_keys::evdev` maps them. While the window is
  active and key combinations go to the remote computer, a low-level
  keyboard hook takes Alt+Tab, Alt+Esc, Ctrl+Esc and the Windows keys.
  Focus loss releases held keys and buttons.
- **Wheel.** 120 per notch, as wheel-v1; `dy` is negated (Windows counts
  up as positive).
- **Full screen** is a WS_POPUP window over the monitor (`GetMonitorInfo`);
  the connection bar is a small top-level window at the top centre with
  the same pin, auto-hide and buttons as on Linux.
- **Cursor** (cursor-v1): CSS names map to the system cursors (IDC_*);
  images become cursors with `CreateIconIndirect`.
- **Input method** (ime-v1): `ImmSetCompositionWindow` and
  `ImmSetCandidateWindow` follow the field's rectangle; WM_IME_COMPOSITION's
  result string goes as COMMAND `text`; keys the IME consumes don't go.
- The window registers for WM_CLIPBOARDUPDATE. It offers CF_UNICODETEXT
  when CF_HDROP is absent. A paste reads only the advertised clipboard
  sequence number. The client ignores changes it owns.
- **Askpass:** the same child-process scheme; the credential dialog masks
  with ES_PASSWORD.

## WebSocket control

Tests, agents and tools drive a running client through the control channel
described in [CONTROL.md](CONTROL.md). It is off unless `--control-file` is
given, and works in headless and windowed mode.

## Command line

```text
rdeclient [options] [destination]
  -p PORT  -i IDENTITY  -F SSH_CONFIG  --remote-command CMD  --ssh-program PATH
  --subsystem              use an explicitly configured rdehost SSH subsystem
  --profile low|medium|high|huge-latency   (default medium)
  --speed auto|128K|1M|... a lower ceiling than the profile's (default auto)
  --fullscreen | --window   --resolution auto|WxH   --scale auto|PERCENT
  --headless               no UI; requires destination and --control-file
  --control-file PATH      enable WebSocket control; see CONTROL.md
```
