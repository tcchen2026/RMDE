# RDH1 windows-v1 (implemented)

RMDE uses one window protocol over the ordered RDH1 streams. The host
manages the desktop and the viewer composes its windows. During development
the host and desktop client change together. Both must understand the
current tile encodings. The paused Swift client needs a decoder update.

## Negotiation

Viewers request `render_mode: "windows-v1"` and `window_cache_bytes` in HELLO.
The default viewer requests 192 MiB. Accepted cache limits: 16..512 MiB. Limit means
canonical + expanded committed window caches, excluding final canvas, temporary decode
buffers and transient old/new allocations. It is not process RSS. The server checks
current scene cost before evicting the prior controller. Later over-limit scenes close
only that attachment, not the desktop; no silent cache eviction or mode downgrade.

A missing or different render mode fails before takeover. WELCOME echoes
the mode, cache cap and `window_tile: [64,32]`. The RDH1 header version is 1.

## Switching viewers

The shared protocol version starts at 1 and advances only for incompatible
changes. A GUI sets `interactive: true` in HELLO. Whenever a desktop already
exists, the host replies with sequence zero and, for example,
`{"takeover":42,"attached":true}`. A background desktop reports false.
Generation zero is valid before the first viewer. Headless clients only get
this question when a viewer is attached. The existing viewer retains control. No WELCOME, media, resize or input transfer occurs
while the new client asks for confirmation. Closing this connection cancels.

On approval, repeat the attach HELLO on the same stream with `"takeover": 42`.
The host validates the whole request again. An unsolicited or mismatched
confirmation closes the new connection. If a different viewer is now active,
the host sends a fresh REPLY and requires another decision. If the original
viewer left, the approved client can attach to the idle desktop. The first
HELLO has a three-second deadline. Each prompt allows two minutes.
Screen lanes use their own token and never request a takeover.

A confirmed Log Off adds `"logout":true` to the second HELLO. It requires
the same offer and generation. The daemon asks just this bridge to restart
with a local `R` byte and shuts down. The bridge waits for the socket to go
away, starts the desktop and sends REPLY `{"logged_out":true}`. The client
sends a fresh HELLO without the old decision on the same SSH stream.

The host releases held input and closes the old screen lanes immediately.
It queues REVOKED with the old generation and reason `replaced_by_new_login`
on the old control stream. A confirmed **Start → Disconnect** uses reason
`user_disconnect` and the client exits quietly. The old control stream has
up to three seconds to drain, independently of the new viewer. A broken
transport may still end with EOF alone.

## Extensions

HELLO may list `"extensions": [...]`. WELCOME echoes the subset the host
accepted. Each side uses an extension only if both list it. A host ignores
names it doesn't know. Defined so far:

- **`vp8-v1`.** A desktop client offers [software VP8](#vp8_data-22-and-vp8_end-23)
  by default for animation and video. Omit this name to disable the
  encoder. Without confirmation in WELCOME the session uses ordinary
  lossless window updates only.
- **`profile-v1`.** HELLO sends `"profile"`: `low`, `medium`, `high` or
  `huge-latency`. WELCOME echoes the negotiated profile, `pixel_format`
  and `max_bps`. The desktop client's default is medium.

  | Profile | Pixel format | Budget |
  | --- | --- | --- |
  | low | RGB332 | 250,000 B/s |
  | medium | RGB565 | 1,250,000 B/s |
  | high | RGB565 | The host's maximum |
  | huge-latency | RGB565 | 1,250,000 B/s |

  The effective ceiling is the smallest of the client's requested cap,
  the budget and the host maximum, including later `budget` commands.
  An unknown or missing negotiated profile selects low. Without the
  extension, RGB332 and the client and host bandwidth ceilings apply.

  RGB565 cells contain row-major **interleaved little-endian** pixels:
  `[low byte, high byte]`, or `[low byte, high byte, A8]` with alpha.
  The 16 bits are R5:G6:B5. A 64x32 cell decodes to at most 4096 or
  6144 bytes respectively; its XOR base has precisely those bytes.
  Expand by bit replication: `r8 = r5 << 3 | r5 >> 2`,
  `g8 = g6 << 2 | g6 >> 4`, and likewise for blue. Clamp each expanded
  channel to alpha. Canonical plus BGRA cache cost is 6 bytes per
  opaque pixel, or 7 with alpha (RGB332 remains 5 or 6).

  Capture rounds 8-bit channels to the nearest RGB565 level. For low,
  those colours pass through the shared perceptual `rdproto::color::rgb332`
  table. A window with the DEEP flag in [SCENE](#scene-12) is RGB565 in
  every profile. Built-in windows are: their smoothed text needs shades,
  and as commands they cost the same. Composition never modifies either
  format's canonical bytes.

  The attachment selects startup text-smoothing defaults: on for high,
  off otherwise. Existing apps are not promised a live change; H2 adds
  the live settings layer. Disconnect keeps the last defaults.

- **`tcp_congestion` in WELCOME** (job B1, no extension). The host's TCP
  congestion control, as `/proc/sys/net/ipv4/tcp_congestion_control` names
  it, sent only when the attachment's SSH connection isn't local. A client
  may suggest BBR when it isn't `bbr`; clients that don't know the field
  ignore it.

- **`wheel-v1`.** COMMAND `pointer` with `"kind":"axis"`, plus `x`, `y`,
  `dx` and `dy` in wheel units, 120 per notch as on Windows. Values that
  aren't multiples of 120 come from smooth scrolling. Each value must be in
  -12000..12000. Positive `dy` scrolls down and positive `dx` right, as
  in Wayland; Windows' wheel delta has the opposite sign for `dy`, so the
  Windows client negates it. The host turns them into Wayland axis events
  (`value120`, 15 px per notch); Xwayland passes them to X11 apps as
  buttons 4–7.
- **`keymap-v1`.** HELLO carries `"keyboard": {"layout":"de",
  "variant":"", "model":"pc105", "options":""}`, as XKB names. The host
  compiles that keymap for the seat. Keys still travel as physical evdev
  codes, so the remote layout matches the user's own. An unknown layout
  falls back to `us`, and the shell shows a notice.
- **`repeat-v1`.** Key repeat comes from the viewer, not the app. Without
  it, a TCP stall that delays a key's release by more than the repeat
  delay makes the app type the key many times; on a lossy link that's a
  common spurious "eeeee". With it:
  - The host advertises a repeat rate of 0, so apps don't repeat keys.
  - The viewer forwards its own system's repeats as COMMAND `key` with
    `"state":2` (as in `wl_keyboard`'s `repeated`), only for a key it holds.
  - The host delivers each one as a release and a press of that key to the
    focused app, if the keymap says the key repeats
    (`xkb_keymap_key_repeats`); modifiers never do. A repeat for a key the
    host doesn't hold is ignored.
  - Repeats count against the COMMAND rate limit like any key.
  - A stall then delays repeats instead of inventing them.
- **`ime-v1`** (implemented, N3). The client's own input method types
  into remote apps, as with RDP: the user composes locally, and only the
  chosen text travels. Design: the Lead, 2026-10-27, from the user's
  request.
  - **Host to client, IME (19), JSON, not media:** `{"active": bool,
    "window": id, "rect": [x, y, w, h], "purpose": "text"}`. It says
    whether the focused window has a text field that takes input, where
    its cursor is (window coordinates), and what it holds (`text`,
    `password`, `number`, `email`, `url`, `terminal`). The host sends it when
    any of these changes, at most 30 times a second.
  - **Client to host, COMMAND `text`:** `{"op":"text", "text": "…"}`, the
    chosen text, UTF-8, up to 1024 bytes, without control characters. The
    host gives it to the focused text field: a Wayland app's
    `zwp_text_input_v3` (`commit_string`, then `done`), or a built-in app's
    text event. With no active field, it's dropped, and the host logs it
    once.
  - **While inactive,** keys go as keys, as now. **While active,** the
    client's input method sees keys first; keys it doesn't consume still go
    as keys (arrows, Enter, Backspace). Its preedit and candidates stay
    local, drawn by the input method near `rect`; nothing about them
    crosses the wire. For `password`, the client turns its input method
    off.
  - X11 apps under Xwayland don't take part; they get keys.
- **`resize-v1`.** A client can request the initial virtual desktop size
  and explicitly change it during a session. The GUI computes Auto from
  the monitor and local DPI at login. Window resizing and full-screen
  changes only affect local presentation.
  - HELLO may carry `"desktop_size": {"width":W, "height":H, "scale":1}`,
    so an attach starts at the client's size without a resize right after.
    The host applies it before WELCOME, whose `width` and `height` give the
    result.
  - The client sends COMMAND `desktop_size` with `width` and `height`
    (640..3840 by 480..2160, even numbers) and `scale` (1 or 2). It
    uses the same bounds for initial and live requests. Values outside
    those ranges are a protocol error.
  - The host reconfigures its output, re-lays out maximized and fullscreen
    windows (apps get a configure), and sends DESKTOP (kind 17, JSON:
    `width`, `height`, `scale`, `generation`). DESKTOP comes before any SCENE
    that uses the new size. It isn't media: it has no sequence number and
    no APPLIED, and the one ordered stream keeps it ahead of later SCENEs.
    The host sends it only when the size changes.
  - A viewer may still point at the old size until it applies DESKTOP. So
    with `resize-v1`, pointer coordinates up to 3839x2159 are accepted and
    clamped to the desktop, instead of closing the attachment.
  - The client resizes its canvas on DESKTOP. Window caches are unaffected,
    because they're per window.
  - The host replies to an unsatisfied COMMAND with the granted size.
    Hosts with less than 1 GiB of RAM cap the desktop at 1920×1080.
    Wire scale 2 is reserved. The host grants scale 1. Local DPI scaling
    changes the requested pixel dimensions only.
  - The desktop keeps its last size after the viewer detaches.
- **`pacing-v1`** (job HP). Adaptive pacing, as
  `clients/desktop/docs/ARCHITECTURE.md` "Connection speed" describes,
  within windows-v1:
  - With it, HELLO's `credit_bytes` may be up to 4 MiB (4194304), and the
    client asks for that. Credit then only bounds what is unacknowledged;
    the host decides how much is in flight.
  - The host estimates from APPLIED: the minimum RTT over 10 s (from the
    moment a message's last byte was written to its APPLIED), and the
    bottleneck rate, the highest delivery rate over the last 10 round trips
    (acknowledged bytes per interval between APPLIEDs).
  - It paces at that rate, and keeps at most 1.5 times rate x minimum RTT
    in flight (at least 16 KiB, at most the credit). Every 8 round trips
    it probes at 1.25 times the rate for one round trip, then drains at
    0.75 for one. It starts at 128 KB/s and doubles each round trip until
    the rate stops growing by a quarter for three rounds.
  - The ceiling is the smaller of HELLO's `max_bps`, `server_max_bps`
    and the negotiated profile's budget, if any.
  - `status` reports `rate`, `min_rtt_ms` and `in_flight` for tests.
- **`draw-v1`**. Drawing commands for built-in apps and verified raster
  copies for ordinary apps. See `docs/NATIVE.md` and the host design's
  streaming section.
  - HELLO carries `"draw_font": "<hex SHA-256>"`, the hash of the client's
    embedded strike, icons and icon colours (`rddraw::ART_SHA256`). The host
    accepts `draw-v1` only if it equals its own, so both sides draw the same
    pixels.
  - **DRAW (18), media:** it shares the media sequence with SCENE and
    WINDOW_TILE, and is acknowledged like them. The header is `!IIB`:
    `window_id, content_epoch, flags`. Commands follow to the end.
    - Flag bit 0, PACKED: the rest is `!I`, the commands' size from 1 to
      65536 bytes, and one independent LZ4 block of them. The host packs
      from 256 bytes, when it helps.
    - Flag bit 1, MORE: the change goes on in the window's next DRAW. The
      client applies this part at once, but shows its area only with the
      next DRAW without MORE, or with the next tile of that window. The host
      splits at command boundaries. Each part including both headers must
      fit the burst, negotiated credit and current in-flight limit on an
      empty link. If a single command cannot fit, the host sends tiles.
    - Any other flag is a protocol error.

  | Op | Command | Body |
  | --- | --- | --- |
  | 1 | FILL | `!HHHH` x, y, w, h; colour; `!B` alpha: every pixel gets both |
  | 2 | COPY | `!HHHHhh` x, y, w, h, dx, dy: moves the rectangle, as if through a temporary buffer |
  | 3 | TEXT | `!hh` x, y of the first cell; colour; `!BH` style, byte count (1 to 4096); UTF-8. Style is a sum of 1 bold and 2 italic |
  | 4 | ROUND | `!HHHHB` x, y, w, h, corner radius; colour; `!B` alpha: tints the rectangle |
  | 5 | ICON | `!hhBB` x, y, icon number, size in pixels (16, 20, 24 or 32); colour for the parts that have none of their own |

  A colour is one RGB332 byte, or a little-endian RGB565 word for an RGB565
  window. All other fields are in network byte order.

  - Ops apply in order to the window's canonical storage, clipped to the
    window, exactly as `rddraw::Surface` does. Afterwards the changed
    pixels are the XOR base for later tiles, and a cell that one op wrote
    whole is valid even if the client had nothing of it. So a window whose
    first command fills it needs no tiles first.
  - TEXT, ROUND and ICON blend. For coverage `c` from 0 to 255, each
    channel of an RGB565 pixel becomes `(old * (255 - c) + new * c + 127) / 255`
    in its own 5 or 6 bits, and alpha the same towards 255. That is
    source-over for premultiplied colour. RGB332 has no shades to blend
    with: there a pixel takes the colour from `c = 128` on.
  - ROUND's radius is at most half of either side. A corner pixel's
    coverage is the share of 8×8 sample points inside the disc, times the
    command's alpha. A character the strike lacks draws as a hollow box.
    An unknown icon or size draws nothing.
  - The window and its epoch must match the latest SCENE, as for
    WINDOW_TILE; anything else, an unknown op or style, a cut-off command or
    invalid UTF-8 is a protocol error. Nothing of a bad DRAW applies.
  - The host sends DRAW only when every pixel an op reads is already in
    sync on the client or written by an earlier op of the same change.
    Otherwise, or when tiles are smaller, it sends tiles.
  - With `lanes-v1`, DRAW follows its window's lane, and the parts of one
    change stay on one lane. A small built-in DRAW of the focused window is
    interactive. A scroll COPY goes on the same lane as the raster damage it
    reduces, before residual tiles. If the lane is dropped before APPLIED,
    every changed destination cell needs a replacement, including partially
    copied cells.
- **`lanes-v1`** (draft; job T2). A persistent control connection and a
  disposable screen connection, from the user's idea (2026-10-27). Why:
  TCP delivers in order, so one lost segment of bulk pixels holds every
  byte behind it, keystroke echoes included, for a retransmit (about one
  RTT, more after a timeout). On 0.5–1% loss and 300 ms, that alone puts
  typing beside output near RTT + 600 ms at p95 (HP2's W6). A separate
  small connection rarely loses a segment of its own; and a stalled screen
  connection can be dropped, with its queue, instead of waited on.
  - **Lanes.** The connection that sent HELLO is the **control lane**.
    WELCOME gives `lane_token`, 128 random bits valid for this attachment
    and generation. The client opens up to two more SSH connections, each
    sending HELLO `{"version":1,"action":"lane","token":…}`; the host
    answers WELCOME `{"lane": n}`, n counting from 1. One screen lane is
    **active**, the other a **spare**. A bad or stale token closes only
    that connection. A takeover closes all lanes.
  - **What goes where.** The control lane carries everything both ways
    except bulk pixels: HELLO, COMMAND, REPLY, PING, PONG, APPLIED,
    CLIPBOARD, DESKTOP, IME, CURSOR and SCENE, plus **interactive updates**:
    small updates of the focused window (normally a pass with at most
    four changed cells). After a scroll COPY or a larger update on the
    screen lane, the next small repaint can follow on that lane while
    it is idle or still carrying unacknowledged pixels for this window.
    Up to 1 KiB from another window can also remain in flight if the
    sender has written it all and its age is within the minimum RTT.
    A cursor update can precede the rest of a scroll by one pass.
    Switching lanes between them would cost a round trip.
    The active screen lane carries the
    other WINDOW_TILE, DRAW and VP8 frames, host to client only. Until the first
    screen lane is up, everything goes on control.
  - **Order.** Each lane has its own media sequence from 1. APPLIED goes
    on the control lane; its JSON adds `"lane": n` for a screen lane's
    media, and has no `lane` for the control lane's. A window's frames go on one lane
    at a time; it moves to the other only when nothing it sent on the first
    is unacknowledged. A frame for a window or epoch the client hasn't seen
    in a SCENE yet waits until that SCENE arrives, and is acknowledged only
    once applied, so the flight limit bounds what waits (more than 4 MiB is
    a protocol error). A frame for an older epoch, or a destroyed window,
    is dropped but still acknowledged.
  - **Switching.** When the oldest unacknowledged screen frame is older
    than 3 x minimum RTT + 500 ms, a spare is connected, and the last
    switch was at least 10 s ago, the host stops writing to the active
    lane, closes it, and writes to the spare. The first media frame on a
    spare makes it active: the client closes the old lane and discards
    whatever it hadn't read and what still waits for a SCENE. The host
    resends, as replacements (no XOR),
    every cell whose newest update wasn't acknowledged, so no base needs
    rolling back. The rate estimate carries over; the flight restarts.
  - **Closing.** Whenever the host stops using a screen lane (a switch, a
    timeout, its connection ending), it sends LANE (kind 20, control lane,
    JSON `{"closed": n}`) before any frame that resends its cells. On LANE
    the client applies nothing more from lane n, not even what still waits
    for a SCENE, and closes it. Why: a
    replacement can go on control, and the dropped lane's late bytes
    (already in its sshd and bridge) must not XOR over it. Together with
    the first-frame rule above, nothing from a dropped lane applies after
    any frame sent since.
  - **Without a spare,** a screen lane whose oldest frame passes the 10 s
    APPLIED timeout is closed, not the attachment. Until the client's next
    lane connects, everything goes on control again, so the screen keeps
    updating. The control lane keeps the 10 s rule.
  - **Pacing** is one estimator and one token bucket over all lanes;
    flight is their sum.
  - **Client.** It opens the first screen lane right after WELCOME, and a
    spare once that one is up; after each switch it opens a new spare. A
    lane logs in like the first connection. The client remembers, in memory
    for the session, the password or passphrase the user typed for the
    first login, and answers the lanes' identical prompts with it, so the
    user is asked once. One ssh process gets a remembered answer once: if
    it asks again, the answer failed, so it is forgotten and the user is
    asked (no replay into an account lockout). It never falls back to a
    single connection (the user's decision): a lane that fails is retried
    with backoff, and a prompt it can't answer (a one-time code) goes to
    the user.
  - **Costs.** Three SSH connections per session with a spare: three ssh
    processes locally, three sshd sessions and bridges on the host. A
    lane comes up about ten round trips after WELCOME (3 s at 300 ms); until
    then everything goes on control, so attach isn't slower. A switch
    resends at most the flight.
  - A peer without `lanes-v1` sees exactly windows-v1: no `lane_token`,
    no LANE.
- **`cursor-v1`.** The client draws the pointer, and the host says what
  it looks like, so moving the mouse sends no pixels and waits for no
  round trip. WELCOME echoes `"cursor-v1"`, and only then does the host
  send CURSOR (14): a JSON object on the control lane, in order with
  SCENE but not media (no media sequence; APPLIED doesn't cover it). It
  comes when the cursor of the surface under the pointer changes, and is
  one of:
  - `{"shape": name}`, a CSS cursor name (`default`, `text`, `pointer`,
    `ew-resize`, ...). The client shows its own theme's, or the default
    for a name it doesn't know.
  - `{"image": {"hash", "w", "h", "hot_x", "hot_y", "rgba"}}`. `hash` is
    the SHA-256 (hex) of the pixels; `rgba` is base64 of `w` × `h`
    RGBA pixels, premultiplied as Wayland's are; sides are 1–64 and the
    hotspot lies inside. `rgba` comes only the first time the host sends
    that hash in an attachment; the client keeps the attachment's images
    by hash. After 512 distinct images, the host sends `default` instead.
  - `{"hidden": true}`.

  A malformed CURSOR, or an image the client doesn't have, is a protocol
  error. The host never puts the cursor in a window's pixels. Everything
  else of the desktop's shell (taskbar, Start menu, notices) is drawn by
  the host as built-in windows (`docs/DESKTOP.md`), so it needs no
  extension.
- **`chrome-v1`.** Windows float: the client rounds their corners and
  draws a hairline and a shadow around them, at no cost to the link. Three
  SCENE flags say which. FLOATING marks a window that has them; the host
  sets it on every window except the taskbar, the snap preview, and
  maximized and full-screen windows. FRAME marks an entry that is part of
  the next entry above that isn't one: the host's title bar sits right
  under the window it belongs to. A FRAME entry is never the last one, and
  has neither FLOATING nor ACTIVE. ACTIVE marks the active window, whose
  shadow is deeper. Without `chrome-v1` all three must be zero.

  A window's outline is the bounding box of its entry and the FRAME entries
  just under it, so the frame and the window round and shade as one. The
  corners show what is behind them, so the host counts cells there as
  visible. [ARCHITECTURE.md](../../clients/desktop/docs/ARCHITECTURE.md#the-look)
  gives the exact pixels.
- **`glass-v3`** is optional, and off unless the user turns it on. Bits 3
  and 4 of the SCENE flags, read as a two-bit integer, say what shows
  behind the window's translucent pixels: 0 the desktop below as it is, 1
  that desktop frosted to a light surface, 2 frosted to a dark one. 3 is a
  protocol error, and so are 1 and 2 without ALPHA.

  The window's own pixels carry ordinary premultiplied alpha, so text and
  controls stay sharp and the host decides what is clear. The host keeps
  cells under a glass window eligible for delivery, except those more than
  64 pixels inside a part it draws solid: the frost gathers from that far.
  Only a client that asks for `glass-v3` gets glass; others get the same
  windows opaque.

The host implements all of these.

### Shared text clipboard

The interactive client offers `clipboard-v1` only when clipboard sharing
is enabled. WELCOME must confirm it. CLIPBOARD (kind 10) carries the
active generation. Its sequence selects the operation.

| Sequence | Meaning |
| --- | --- |
| 0 | Reply to an explicit `clipboard_get`, independent of the native clipboard |
| 1 | A new copy on the remote desktop |
| 2 | A remote application requested the viewer's current text |

On a local clipboard change the client sends COMMAND `clipboard_offer`
with an increasing `version` and boolean `available`. This describes
availability only. Version zero precedes the first offer. Each non-text
copy, including a file list, sends a new version with `available=false`
even if the last offer was false. This withdraws the previous viewer
selection. Every offer also clears an earlier copy or cut in RMDE Files.
Those operations stay within Files. The separate Copy path action copies
a single path as plain text.

When an application requests that selection, the host sends sequence 2
with the offered version. The viewer reads the matching local clipboard
once and returns COMMAND `clipboard_paste` with `version` and `text`.
An unavailable or oversized result is empty. Concurrent reads share the
request and later pastes use the cached text. The host releases pending
reads after three seconds or a selection change.

Remote copies use sequence 1 with the last viewer `version`. A new local
copy supersedes a notification for an older version. The host sends up to
65536 UTF-8 bytes without NUL in base64 pieces of up to 1024 source bytes
each. Fields are `id`, `total`, `offset` and `b64`. A piece at offset zero
starts a copy. Subsequent pieces must match its ID, length and next offset.
Only complete, nonempty text updates the native clipboard. Focus changes
alone never read it. A GUI ignores its own clipboard writes.

### File transfers

Desktop clients with **Clipboard and files** enabled offer `files-v1` in
HELLO. WELCOME must confirm it. The extension adds one host message, FILE
(kind 21, JSON), on the control connection. Its positive sequence number
identifies a request and increases with each new request. It is independent
of media sequence numbers. All three operations carry the current
`generation`.

- `upload` asks the client to review files on its clipboard. The `path`
  field names the remote destination directory.
- `download` asks the client to open Save As for one remote file at `path`.
- `cancel` withdraws the request with the same sequence number. Closing
  Files or pressing Escape during transfer cancels it.

A path is absolute UTF-8, at most 4096 bytes. Each component is 1 to 255
bytes. Dot components, backslashes, colons, control characters and
directional overrides are rejected. The server supplies no local paths.

Only one request is active. The client answers with COMMAND `file_done`
carrying the generation and request `id` when the prompt is declined or
the transfer ends. Files refreshes the directory. An old completion has
no effect. Detaching the viewer invalidates pending requests.

File bytes never enter RDH1. After approval the viewer starts the SSH
`sftp` subsystem on a separate connection to the same destination and
controls all reads and writes. Errors stay on the client. This extension
does not change protocol version 1.

## Ordering, acknowledgement and payloads

Descriptor integers below use network byte order. RGB565 pixel and DRAW
colour bytes are little-endian as specified above. RDH1 retains its 16-byte outer header.
SCENE (12), WINDOW_TILE (13), DRAW (18) and negotiated VP8 messages
share the consecutive media sequence on each lane, starting at 1.
APPLIED cumulatively acknowledges committed state on that lane.
Physical scanout and REPLY command correlation are independent.
The client coalesces dirty output tiles between paints; it has no queue of rendered frames.

### SCENE (12)

Header `!II`: revision, count. Then count entries `!IIiiHHB`:

`window_id, content_epoch, x, y, width, height, flags`

| Bits | Flag | Meaning |
| --- | --- | --- |
| 0 | ALPHA | Pixels carry A8, their colour premultiplied |
| 1 | FLOATING | Round corners, a hairline and a shadow (`chrome-v1`) |
| 2 | FRAME | Part of the next entry above that isn't one (`chrome-v1`) |
| 3–4 | GLASS | 0 none, 1 light, 2 dark (`glass-v3`) |
| 5 | ACTIVE | The active window (`chrome-v1`) |
| 6 | DEEP | Pixels are RGB565 whatever the profile |

Bit 7 must be zero.

Entries are bottom-to-top. This is one complete atomic geometry snapshot. Absent IDs
are destroyed/unmapped and release viewer caches. Remapping can get a new ID. IDs are
connection-local, so a new attachment starts a new namespace. Maximum 128 windows;
maximum dimension 8192; x/y range -32768..32768. Duplicate IDs, invalid epochs, bad
lengths and excess cache cost are rejected before mutation/allocation.

Each entry is 21 bytes; even 128 entries plus headers fit within 4 KiB. Titles and
input ownership need not be transmitted to compose a canvas. Server geometry remains
authoritative; remote inputs still carry desktop coordinates and controller generation.

Moves, z-order and the flags other than ALPHA and DEEP preserve epoch and cached content. Resize, pixel format, a new surface
object under a reused local key, or changed opaque-region interpretation resets epoch.
The first pixels in the new epoch must be replacements. No dependent old-epoch tile
can appear after the new scene: a single ordered immutable queue enforces this.

### WINDOW_TILE (13)

Descriptor `!IIHHHHB` (17 bytes):

`window_id, content_epoch, x, y, width, height, encoding`

Coordinates are surface-local. x%64 == 0, y%32 == 0. Encodings 0 through
7 cover one edge-clipped 64×32 cell. Encodings 8 to 10 cover any number of
whole cells. Reject all other values. Source damage management remains 64×64.
One cell takes up to 4096 decoded bytes for RGB332 with alpha and 6144 for
RGB565 with alpha.

**Single cells (0 through 7).** Bit 0 selects an independent LZ4 block. Bit 1 selects XOR against
this cell's previously committed canonical bytes. Bit 2 selects a palette
in either colour format. The
decoded replacement or XOR mask must contain exactly:

- alpha=0: width*height RGB332 bytes;
- alpha=1: width*height interleaved `(RGB332, A8)` pairs.

With `profile-v1` selecting RGB565, these are width*height interleaved
RGB565 little-endian words, with one following A8 byte per alpha pixel.

When bit 2 is set, the descriptor is followed by a one-byte count
(1..16), then that many complete pixels in canonical byte order,
including any alpha. With bit 1 these are XOR masks. The remaining
bytes are indices in row-major order, most significant bits first,
packed across row boundaries. Counts 2, 3..4 and 5..16 use 1, 2 and 4
bits per index respectively. The sender pads the last byte with zero
bits. The receiver ignores unused padding and rejects out-of-range indices.
Bit 0 compresses only the indices. Their raw or decompressed length must
be exactly `ceil(width * height * bits / 8)`. Count 1 fills the cell and
requires no index bytes and bit 0 clear. The decoder validates and expands
the whole tile before applying XOR or writing to the window.

**Joint cells (8)** are what the host sends unless its link is so fast, or its
processor so slow, that coding them would take longer than it saves. The
rectangle covers whole rows of cells: x is 0 and the width is the
window's. Each selected cell gets complete new pixels. The next section
has the coding. One APPLIED covers the packet. It names every cell
whose old pixels it uses and says which earlier packet it goes on from, so
the loss of an unacknowledged packet costs just the cells in it and in
those that followed it on its lane.

**Kept cells (9 and 10)** go back to what a window showed before, such as
another tab or page, without its pixels. They have
[their own section](#kept-cells).

First cell update must not use XOR. Canonical bytes are not the desktop and are never
modified by composition. Decode into an independent BGRA window cache. RGB332 uses
integer component scaling; RGB565 uses bit replication. Premultiplied RGB is clamped to A to avoid
quantization overshoot. Declared opaque source regions force A=255 before encoding.
Unknown cells have an opaque gray placeholder for display, but NO valid XOR base.
This allows visible old/placeholder imagery; it does not claim pixel accuracy.

### Joint cells

A small model that both sides run guesses each pixel from the pixels
around it, from what followed the same surroundings before and from shapes
seen earlier. The packet says where the guesses are wrong. It can start
from an empty model and name cells whose present pixels it learns from, or
go on with what an earlier packet has taught. `proto/src/cells.rs` and the
test decoder `server/tests/reference/cells.c` implement it.

The body is `!H` followed by one range-coded stream. In the word,

- bits 0 to 7 are the number of cells to write less one,
- bits 8 to 10 are a table size `B` less 11, up to 18,
- bit 11 says whether it goes on from the state in its slot,
- bit 12 says whether it learns the *patterns* of cells too, and
- bits 13 to 15 are the slot.

All arithmetic is on unsigned 32-bit numbers that wrap, unless it is signed;
`>>` on signed numbers rounds down.

**States.** The viewer holds up to seven *states*, in slots 0 to 6. A packet
starts from an empty state, or with bit 11 from the one in its slot, which
then must have the same `B` and colour format. What the packet leaves takes
the slot. Slot 7 keeps nothing. A state has the patterns, the known colours,
every adaptive bit and the weights of the blends. Whatever else is described
here starts anew in each packet.

Any window's packets can use a slot, so the host must be sure that the viewer
applies them in the order in which it made them. It has that order for one
window and epoch. For another one, it waits until the slot's last packet is
acknowledged. If the viewer may have dropped one, because the screen lane was
closed or a SCENE that went ahead no longer has the window, the slot's next
packet starts from an empty state.

**Bits.** The decoder starts with `code` as the first four bytes, the
highest first, and `range` as 0xFFFFFFFF. Bytes after the end of the
stream are zero. The stream must not have bytes left when the last cell is
done.

```
decode(odds):                     # the odds for 1, in 65536
    bound = (range >> 16) * odds
    if code < bound:  bit = 1;  range = bound
    else:             bit = 0;  code -= bound;  range -= bound
    while range < 1 << 24:  code = code << 8 | next byte;  range <<= 8
```

An adaptive bit has a value `p` from -32768 to 32767 and a count `n` up to
63, both zero at first. Its odds are `p + 32768`, held between 32 and
65503. After each use, with a goal of 32767 for a 1 and -32768 for a 0,

```
p += (goal - p) * (131072 / (2 * n + 3)) >> 16;  n += 1
```

- `bit(a)` decodes with the odds of `a`, which then learns.
- `both(a, b)` weighs a wide context `a` and a narrow one `b`. With
  `w = 14 * n / (n + 8)` for the count of `b`, the odds are
  `(odds(a) * (16 - w) + odds(b) * w) >> 4`, and both learn.
- `tree(T, k)` starts from node 1 and repeats `node = 2 * node + bit(T[node])`
  `k` times. The result is `node - (1 << k)`.
- `blend(contexts, W, s)` weighs contexts by how well each did. Evidence is
  from -2047 to 2047, and `squash` turns it into odds. For `x` of 0 or more it is
  `L[i] + ((L[i + 1] - L[i]) * (x & 127) >> 7)` with `i = x >> 7` and
  `L` = 32768, 40793, 47911, 53581, 57724, 60565, 62428, 63615, 64357, 64816,
  65097, 65269, 65374, 65438, 65476, 65500, 65514; and `squash(-x)` is
  `65536 - squash(x)`. The evidence `e` of a context is the least `x` with
  `squash(x) >> 4` of at least `(p + 32768) >> 4`, or 2047 if there is none.
  The sum of `e * W` over the contexts, in 64 bits, `>> 16` and then held within
  -2047 and 2047, gives `o = squash(sum)`. The odds are `o` held between 32 and 65503.
  Then each weight learns, `W += (e * (65536 * bit - o) + (1 << (s - 1))) >> s`, and
  so does each context.

Every context below has adaptive bits of its own.

**Cells** are numbered row by row across the window. A list gives each as a
step from the one before, starting from -1. `bit(back)` says whether the
step is backwards. Then `bit(length[n])` for `n` from 0 counts the ones up
to 16 at most, and that many bits `bit(low[i])`, from the highest `i` to 0,
follow a leading 1 to make the size of the step.

First comes the list of up to 1024 cells to learn from, with `bit(more)` = 1
before each and 0 at the end, unless there are 1024. They must have valid
pixels. Then follow the cells to write, each as its step and its pixels.
Both lists use the same contexts but for `more`, stay within the rectangle and
name no cell twice.

**Pictures.** A pixel is one number: its canonical colour, plus 255 less its
alpha, shifted left by 16 bits. The packet works with two pictures of
the window, `old` and `now`. Learning a cell puts its pixels in both.
Writing a cell changes `now`, pixel by pixel. All others are 0, and so is
any pixel outside the window.

For a pixel, `[dx, dy]` is the one that many columns and rows away in `now`. `W` is
`[-1, 0]`, `WW` is `[-2, 0]`, `N` is `[0, -1]`, and so on. The pixel lies on *flat
ground* if `W`, `WW`, `N`, `NW` and `NE` are equal. Otherwise it has the hashes
`low`, `wide` and, among two colours, `mid`. With
`part(a, b, c, k) = (a ^ rotl(b, 11) ^ rotl(c, 22)) * k` and
`finish(h) = (h ^ h >> 15) * 0x2C1B3C6D`,

```
l   = part(W, WW, 0, 0x9E3779B1) + part(N, NW, NE, 0x85EBCA77)
low = finish(l)
```

Let `X` be the first of `WW`, `N`, `NW` and `NE` that differs from `W`. If any of `N`, `NW`,
`NE`, `[-3,0]`, `[2,-1]`, `[-2,-1]`, `[0,-2]`, `[1,-2]` and `[-1,-2]` is neither `W` nor `X`, then

```
wide = finish(l + part([-3,0], [2,-1], [-2,-1], 0xC2B2AE3D) + part([0,-2], [1,-2], [-1,-2], 0x27D4EB2F))
```

Otherwise there are two colours, which say little, so the hashes take in where a
cone of 41 pixels changes. `edge(dx, dy)` is 1 if `[dx, dy]` differs from
`[dx-1, dy]`. The lowest bits come first:

- `A` has the edges for `dx` from -5 to -1 in row 0, from -4 to 5 in row -1, from
  -3 to 4 in row -2 and from -2 to 3 in row -3.
- `F` has those from -1 to 2 in row -4 and from 0 to 1 in row -5, and then for
  `dy` from -1 to -5 whether `[0, dy]` is `W`.

```
wide = finish(part(W, X, F, 0xC2B2AE3D) + A * 0x27D4EB2F)
mid  = finish(part(W, X, F & 0x1C0, 0x165667B1) + (A & 0x61E1F9E) * 0xD6E8FEB9)
```

**Memory.**

- A *table* of 2^k slots maps a hash to a pixel and a trust from 1 to 7. The
  slot is `hash >> (32 - k)`, and it also keeps bits 3 to 7 of the hash,
  its tag. A slot with another tag gives nothing. Storing the pixel it
  has raises the trust by one up to 7. Storing another halves a trust of 3 or
  more and keeps the pixel. A slot with another tag and a trust of 2 or more loses
  one instead. In all other cases the new pixel takes the slot with trust 1. The
  *patterns* are a table of 2^B slots for the hashes above that takes only opaque
  pixels. The table of *changes* has 2^10 slots, for the hash
  `old pixel * 0x9E3779B1`.
- *Starts* are the pixels on flat ground that differ from `W`, in the order in
  which they came, each with its picture.
- The *known colours* are the latest two for each level of green. Using a colour makes
  it the latest of its level.
- A *move* leads from a pixel to another one, in one of the pictures: a
  difference of columns and rows. The *newer* of two moves has the higher number:
  twice the count of starts when it was made, plus 1 if it leads to `old`.
  `above[x]` is the move that column `x` of the window used last.

*Remembering* a pixel `v` adds a start, if it is one. Off flat ground it looks up
the patterns for all its hashes first. A hash is *sure* if it has `v` with
trust 2 or more. If `wide` has `v` with trust 7, that is all. Otherwise it stores `v` for
`low`. Among two colours, if neither `wide` nor `mid` has anything and `low` is
sure, that is all, and otherwise it stores `v` for `mid`. Last, it stores `v` for
`wide` if that has something, or if the next narrower hash isn't sure.

*Studying* a row of a cell goes through it in pieces of 16 pixels. It skips
a piece if its pixels, the two before it and those above from one before to
one after it are all equal. It remembers each other pixel, and if
it differs from `W`, `N`, `NW` and `NE`, it uses the colour.

**Learning** from a cell comes right after its number, when no later one is
known. With bit 12 of the first word, it studies the rows of the cell as part of
`old`. Without it, it only adds their starts.

**Writing** a cell starts with `bit(picture[whether the cell before was one])`.
Then, for each row,

- `K` is 0 if the packet didn't learn the cell, 2 if the row in `old` equals
  the row above in `now`, and otherwise 1. `H` has two bits for each of the last two rows
  of this cell, the latest lowest: 2 for *same*, 1 for *kept*. `S` is
  `4 * H`, plus those bits for this row of the cell before if that is
  directly to the left, or else plus 3.
- `both(same[K][H], same_beside[K][S])` = 1 repeats the row above.
- If not, and `K` is 1, `both(kept[H], kept_beside[S])` = 1 keeps the row in `old`.
- If neither, a picture's row has its pixels one by one as *shades*, and then it
  is studied as part of `now`. Any other
  row comes in pieces of 16 pixels. They share a move, the *turn*. It starts as the
  move that the last column of the cell before had after this row, if that cell
  is directly to the left, and as none if not.

**A piece.** For each column, take the newer of the turn and `above[x]`.
The guess is the pixel it leads to, or `N` without a move. `M` is 0 if no
column has a move, 2 if all have, and otherwise 1. `G` is 1 if all guesses equal
the pixel before the piece. `L` is 1 if the last piece in these columns turned out as
guessed, plus 2 if the last one in the 16 columns to their left did. At the
window's left edge those are the same columns. The contexts are

- `kind[k]` with `k = 4 * (2M + G) + L`,
- `ahead[Q]`, where `Q` is the highest 9 bits of a hash `h` of the 16 guesses, 0
  beyond the window. It is 0 at first, and
  `h = (rotl(h, 5) ^ a ^ rotl(b, 7) ^ rotl(c, 13) ^ rotl(d, 22)) * 0x9E3779B1` for
  each four of them,
- `row[S][k]`, and
- `age[Y][k]`, where `Y` counts the rows, up to 40, since the row in which the move of
  the column in the middle was made (that of half the piece's width), or is 41 without one.

If `blend(contexts, WP[M], 15)` is 1, with weights of 20000 at first, the guesses are the
pixels, and the turn becomes `above[x]` where it is newer. Otherwise
each pixel is decoded, remembered as part of `now`, and stored in the changes under its
old pixel if the cell was learned.

**A pixel** has up to six guesses with a trust, in this order.

0. The pixel that a move leads to, trust 0. The move is the newer of the
   turn and `above[x]`. Without either it is the *other* move, and without
   that `above[x-1]`.
1. The pixel that the other move leads to, trust 0, if that is newer. The other
   move is the newest of `above[x+1]` to `above[x+6]`.
2. On flat ground, `W` with trust 7. Elsewhere the pattern for `wide`.
3. If the cell was learned, what the changes have for its old pixel, or else that
   old pixel with trust 0.
4. Off flat ground, the pattern for `mid`, if it has that.
5. Off flat ground, the pattern for `low`.

The first guess there is, number `k` with the value `g`, is tested by a blend. For another
guess, let *agree* be 0 if there is none, 2 if its value is `g` and otherwise 1.

- `a` is agree for guess 1 if `k` is 0, and otherwise 0.
- `t` is the first guess among 2, 4 and 5 that comes after `k`. `b` is
  agree for it. `T` is its trust, or 0 without it, if `k` is below 2, and
  otherwise the trust of guess `k`.
- `c` is agree for guess 3, and 0 if `k` is 3.
- `e` is 1 if `g` is `W`, plus 4 on flat ground, or plus 2 elsewhere if `g` is `N`.
- `r` is 0 for `T` = 0, 1 for 1 to 3 and otherwise 2.
- `m` is a history of these tests in this packet, with the latest in bit 0
  and 1 for a wrong guess. `m0` is its bit 0.
- `u` is 1 if the last test in this column was wrong, and `v` if that in the next one
  was. Rows that are same or kept and pieces that turn out as guessed clear this.

With `n = ((((3k + a) * 3 + c) * 3 + b) * 8 + T) * 6 + e` and
`H(h, i) = (h + i) * 0x9E3779B1 >> 21`, the contexts are

- `first[(((3k + a) * 3 + b) * 3 + r) * 4 + 2 * m0 + u]`,
- `second[H(0x5000, 8n + 4 * m0 + 2u + v)]`,
- on flat ground `third[H(W, 0x1000 + n)]` and
  `fourth[H(W ^ g << 8, 0x2000 + 4 * (m & 15) + 2u + v)]`,
- and elsewhere `third[H(wide, k)]` and `fourth[H(low, (3k + a) * 3 + b)]`.

They are blended with weights `WF[k][flat ground]`, 23000 at first, and s = 16. After a wrong
guess, each later one with a value that hasn't been
tried is tested by `bit(later[min(tried, 3)][number][trust][bits 1 and 2 of m])`.
Here and below `m` includes this pixel's own test.

If no guess is right, or there is none, then

1. on flat ground, if `W` has been tried and there are starts,
   `bit(start[whether guess 0 had a move])` = 1 makes a new move to the start
   that is `distance` starts before the latest one, or to the first start if
   there are fewer;
2. otherwise each of the old pixel, `W`, `N`, `NE` and `NW` that hasn't been tried
   is tested by `bit(near[which][bits 1 and 2 of m][flat ground])`;
3. otherwise `bit(known[bits 1 to 3 of m])` = 1 means a known colour;
4. otherwise the pixel is a *surprise*. In both of these last cases the
   colour is then used.

A pixel leaves the move behind that led to it, from guess 0 or 1 or a new
one, in `above[x]`, or none. That is also the new turn, if there was
a turn before or the move is newer than the one of guess 0.

`distance` is `tree(length, 4)` = `n`, then `n` bits below a leading 1, less
1. They use `bit(low[n][0])`, `bit(low[n][2 + the bit before])` and for the
rest `bit(low[n][4])`.

**Channels.** Green, red and blue have 6, 5 and 5 bits in RGB565 and 3, 3 and 2 in
RGB332. For one of them, `smooth` is `W + N - NW` held between `W` and `N`.

**A known colour** starts with its level of green, whose bits come from the highest on
like those of a tree. Each is a blend of the contexts `green[mix(q, node) >> 22]` for four `q`:
`1`, `mix(2, W)`, `mix(mix(mix(mix(4, W), N), NW), NE)` and `mix(11, smooth)`, where
`mix(a, b) = (rotl(a, 13) ^ b) * 0x9E3779B1`. The weights `WG[number of the bit]` are 30000 at
first, and s = 15. If the level has two colours, `bit(before[level])` = 1 takes the earlier
one. Without any the colour is 0.

**Surprises and shades** give green, red and blue in turn, as differences
from a likely value. The result wraps around in the channel.

- For a surprise the likely value is `smooth`, plus half the difference of green for
  red and blue, rounded down, held within the channel. `tree(channel[D][C], bits)` counts
  0, -1, 1, -2, 2 and so on. `D` classes `|W - NW| + |N - NW|` of
  green: 0, up to 2, up to 5, up to 11, or more.
- For a shade there is a finer guess in eighths of a level:
  `4 * smooth + 2W + 2N + NE - NW`, and for red and blue plus half of what green was above its
  own guess, rounded down. It is held between 0 and 8 times the highest level. The likely value
  is `(guess + 4) >> 3`, and `z` is the guess less 8 times that. A shade is *off* by the
  distance of 8 times its level from the guess, up to 255. The first context is
  `gradient[D][C][P]`. `D` classes the sum of `|W - NW|`, `|N - NW|`, `|N - NE|`, `|W - WW|` and
  `|N - NN|` of green: up to 1, up to 6, up to 20, or more. `P = 3p(W) + p(N)`, where `p` is 1
  for a value below the likely one and 2 above it. The second is `off[V][E][C][z + 4]`. `V`
  classes `o[x-1] + o[x] + ((o[x+1] + o') >> 1)`: up to 4, 8, 12, 17, 24, 34, 52, or more.
  There `o[x]` is how much the last shade in a column of the window was off in this channel,
  0 if there is none, and `o'` is what `o[x-1]` was before the pixel to the left, or 0 at the
  first pixel of a cell's row. `E` is for the difference
  of the channel before: 0 for none or green, 1 for 1, 2 for -1 and 3 for any other. The bits of a
  shade blend these two with weights `WS[C][number of the bit]`, 36000 at first, and s = 16.
  Bit 0 = 1 means no difference. Otherwise bit 1 = 1 means a negative one, ones from
  bit 2 on up to bit 7 count its size up from 1, and after six of them
  `tree(rest[C], 5)` adds more. The size is at most half the channel, or one less
  if positive.

With alpha, `bit(like)` = 1 then repeats the alpha of `W`, and otherwise 255 less the alpha is
`tree(alpha, 8)`.

### Kept cells

The viewer can keep cells and show them again later, in any window. It has
8192 *slots* for them, all empty when it attaches. The host alone decides
what they hold.

- **Keep (9)** copies cells of the window to slots. The cells must have
  valid pixels. Nothing changes on the screen.
- **Recall (10)** copies slots to cells of the window, which then have
  valid pixels. Each slot must hold a cell of the same width, height and
  pixel format, and both must have alpha or neither.

The rectangle covers whole rows of cells as for encoding 8. The body is a
range-coded stream like that of joint cells. It lists cells in rising
order, all of them in the rectangle, each with its slot:

- `bit(more)` = 1 comes before each cell and 0 after the last one, unless
  there are 1024. There is at least one.
- The cell is a step from the one before, coded as in the lists of joint
  cells.
- `bit(again)` = 1 means the slot of the cell before. Otherwise the slot is
  a step from the last one that was coded this way. Its contexts are its own.

Both sorts of step start from -1. A packet applies as a whole or not at all.

Slots outlive the windows whose cells they hold, but not the attachment. A
viewer refuses an empty slot as an error, so the host must be sure of what
each one has:

- A slot counts as filled once the packet that fills it is acknowledged.
- A pending Keep reserves its slots until acknowledgement or cancellation.
  On wraparound the host stops at the oldest outstanding write, even when
  the other lane has acknowledged every later write.
- A SCENE can overtake the screen lane, and the viewer then drops what that
  has for windows and epochs that are gone. Their unacknowledged packets
  fill nothing.
- Newer pixels of a cell can overtake the packet that keeps it, on the
  other lane. The slot then counts as empty.
- What a lost screen lane hadn't acknowledged fills nothing.
- A frame can wait for its SCENE while later ones on its lane go ahead. No
  slot is filled again until every recall is acknowledged.

The host keeps cells that stayed for 500 ms, unless they have a single
colour, once a window has 16 of them or half of its cells. The packet goes
on the screen lane if there is one, when all that the window sent is
acknowledged. It fills the slots in turn. The host remembers 128 bits for
each, a hash of the cell with random keys, and no pixels. An update of
more than eight cells first looks for scrolled content, then for kept
cells, and codes the rest. Built-in windows and cells that keep changing
take no part. A manual refresh forgets every slot.

### VP8_DATA (22) and VP8_END (23)

Only an attachment that negotiated `vp8-v1` may carry these media messages.
They follow the window's existing lane, sequence and flow control. The
sender waits for APPLIED of the SCENE introducing the window and epoch
before starting video. Moves keep window-local coordinates. Only one
stream may be active per attachment.

VP8_DATA has a 36-byte network-order header followed by at least one
byte from one compressed frame.

| Offset | Field | Type |
| --- | --- | --- |
| 0 | Window ID, content epoch, video generation | Three u32 |
| 12 | Frame number in this generation, starting at 1 | u32 |
| 16 | Window-local x, y, width, height | Four u16 |
| 24 | Coded width, coded height | Two u16 |
| 28 | Total frame bytes, fragment offset | Two u32 |

The destination covers whole 64×32 cells clipped at window edges. Only
opaque source pixels qualify. Some of the cells may lie under other
windows. Both sizes have positive dimensions up to
4096 and at most 4096×2160 pixels. Coded dimensions equal the destination
dimensions divided by 1, 2 or 4, rounding up. Placement and both sizes
remain constant within one generation. Each picture represents the full
rectangle in window coordinates. The order of dirty cells never rearranges
the pixels in the encoded picture. Frame size is at most 4 MiB.
The first offset is zero. Each fragment starts where the previous one
ended and repeats the same metadata. The final byte completes the frame.
A gap, overlap, overflow, unexpected generation, or invalid bitstream
fails the attachment. Old epochs and destroyed windows follow the
normal screen-lane discard rule.

One generation carries an ordinary [RFC 6386](https://www.rfc-editor.org/rfc/rfc6386.html)
VP8 stream starting with a keyframe. The host uses visible frames only,
without VP8 presentation scaling. Check the keyframe sync code and
dimensions against the declared size before decoding. Stripping the
RDH1 and fragment headers and preserving complete frames in decode
order is sufficient for an independent decoder. No tile, palette, custom
table, RMDE metadata or previous stream is a VP8 reference. For tools
that require a file, IVF can supply packet lengths and timestamps without
changing the VP8 bytes.

A frame can exceed an entire credit window. APPLIED for a non-final
fragment means its bytes have been validated and committed to the
bounded assembly buffer. A final fragment is acknowledged only after
the picture is decoded and installed, or discarded as stale. No later
cumulative ACK may pass a pending decode. No partial picture is visible.

VP8_END carries just the first three u32 fields. It retires the stream
and any incomplete frame. A new stream uses a larger nonzero generation
and a fresh keyframe. Lane loss or an obsolete SCENE also revokes the
prediction chain. On lane loss, the sender repairs the complete video
footprint even when individual fragments were already acknowledged.

An overlay is drawn with its window, below windows above it. Video never
writes the canonical tile bytes or their exact expanded cache. The host
retires the affected delta bases and excludes them from scroll and
pattern sources. On idle or refresh it sends exact replacements. The
viewer keeps the last picture visible in each cell until that cell's
replacement arrives. Hidden repairs wait for visibility.

## Server scheduling

`WindowStream` keeps delivery-dirty bits separate from `surface['dirty']` (source
acquisition). Source COMMIT/X drawing marks delivery state; a source acquisition also
marks it. A cell is eligible only when no corresponding source block remains unread.
Full occlusion and offscreen tests use server geometry and definite opacity: what an
app declares, or that all it has drawn at this size is opaque. There is no image
classifier. Visibility is rebuilt only when geometry/order/opacity changes.

One upper rectangle must fully cover the relevant viewport-clipped rectangle to cull
it. Round corners and glass don't count as covering what shows through them. Multiple partial occluders are not unioned: safe over-transmission is allowed.
Partially visible edge cells are transmitted whole. Hidden dirty cells keep their last
sent base. Reveal adds priority and compares newest source pixels against THAT base,
never against a newer server-only frame. New clients have no hidden-cell bases.

The event loop owns all bases. Multiple changes to a pending cell share
one dirty bit. The next attempt reads the latest acquired pixels. Bases
advance only after queue insertion succeeds. Queued updates stay in order
because later deltas may already depend on them. Geometry is submitted
before dependent pixels. If it cannot fit the credit or queue, no tiles
for a newer layout are enqueued yet.
A bounded complete SCENE prevents a partly installed stack from being interpreted as
an intentional intermediate layout.

The admission burst is at least 8192 B and scales with the estimated rate.
While a quiet desktop has no more pixels ready, adaptive pacing allows the
bucket to accumulate up to 16 KiB even with a low estimate, subject to
64 ms of the configured ceiling. The reserve uses the same token refill
rate and flight limit. Sustained traffic returns to the ordinary burst.
One vectored write can carry up to 32 consecutive frames on a lane.
Only a frame whose last byte was written becomes eligible for APPLIED.
Credit defaults to 32768 B with a range of 8192..65536 B, extended by
`pacing-v1` above. Repeatedly changing background cells share a 10% bucket
that can hold at least one raw cell with alpha and headers (6177 bytes).
On a separate screen lane, the focused window uses ordinary credit and
pacing even during keyboard scrolling. The host checks an 8 ms thread CPU
deadline between cells, including scroll detection.

The focused window gives the cell under the pointer and those in its
packet priority within their budget. Each priority packet leaves the next
turn to the ordinary scan when work remains. The scan resumes behind the
last packet so repeated changes at the top of a window cannot monopolize
the link.

A packet of [joint cells](#joint-cells) holds up to 256 visible,
source-ready cells and 24 KiB. With more than eight cells to send, it
waits for credit for 4 KiB, or half a burst if that is less, and changes
coalesce until then. Coding stops when the next cell would probably not
fit, so a packet can be a bit longer than its room, and the next one waits
longer for that. It learns from the cells that it changes and from
their nearest neighbours: at most 1024, and no more than take 2 ms.

The host uses two slots with 2^17 patterns. A window goes on with the slot
that it used last. Without one it takes a slot that has no packet on the way:
the last used of those whose window is gone, else one that nobody has used,
else the one used longest ago. If both are busy, or if coding didn't save
anything in a window lately, its packets leave nothing.

In updates of more than eight cells the host measures, for each window,
what coding a cell costs its processor and how many bytes that saves over
a single cell. Where the link would carry those bytes sooner, it sends
single cells instead and measures again after two seconds. The cells of a
packet no shorter than their pixels go as single cells too.

The host uses a 16 ms media interval under
light load and 40 ms with adaptive pacing when tokens fall below 4096
bytes or in-flight bytes reach the burst size. New damage to a focused
window can shorten a pending 40 ms interval to 16 ms unless the window
has been classified as a repaint storm. While video is active, focused
input can shorten that interval to 4 ms for a key echo.

During typing, an adaptive host with a measured RTT and a screen lane
gives foreground updates priority for two RTTs, clamped to 0.5 through
1 second from the last key press, repeat or text commit. For background
repaints larger than four cells with existing bases, it defers more work
when screen bytes in flight reach half the estimated bandwidth-delay
product, with a floor of 8192 bytes. New and newly uncovered cells remain
eligible. Deferred damage stays dirty. Such passes cannot lower the
bandwidth estimate just because the sender held back data.

## Composition and recovery

Viewer uses one canvas, not native OS top-level windows. Integer placement, clip,
opaque copies and premultiplied source-over give the same pixels everywhere. Only dirty output
blocks repaint. Moves dirty old/new coverage, shadows included; close/reorder dirties affected bounds.
Layer drawing never changes canonical delta state.
An opaque window shows (224, 224, 224) where its pixels haven't arrived; one with
alpha shows nothing there. Behind all windows is the client's own wallpaper.
[ARCHITECTURE.md](../../clients/desktop/docs/ARCHITECTURE.md#the-look) defines it;
the Python reference draws the same pixels.

Manual refresh invalidates sent bases and sends replacements for visible cells.
Disconnect/replacement discards all delivery caches. Session/application pixels persist.
Client-initiated cache eviction and per-window recovery are not implemented; protocol
errors fail closed and require reattachment. Scene/sequence u32 wrap has no negotiation.
