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
      splits a large change so that each part fits what a slow link admits.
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
    four changed cells). After a scroll COPY or sparse patch on the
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
    whatever it hadn't read. The host resends, as replacements (no XOR),
    every cell whose newest update wasn't acknowledged, so no base needs
    rolling back. The rate estimate carries over; the flight restarts.
  - **Closing.** Whenever the host stops using a screen lane (a switch, a
    timeout, its connection ending), it sends LANE (kind 20, control lane,
    JSON `{"closed": n}`) before any frame that resends its cells. On LANE
    the client applies nothing more from lane n and closes it. Why: a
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
availability only. Version zero precedes the first offer. A file list
never offers text. A false offer withdraws the previous viewer selection.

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
7 cover one edge-clipped 64×32 cell. Encodings 8 and 9 cover a sparse set of
whole cells. Reject all other values. Every desktop viewer implements all
ten encodings. Source damage management remains 64×64. One cell takes up
to 4096 decoded bytes for RGB332 with alpha and 6144 for RGB565 with alpha.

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

**Sparse replacement (8).** Width is 1 through 1024 and height is 1
through 512. The rectangle fits the window. Its right and bottom edges
must lie on cell boundaries or the corresponding window edges. A big-endian
u32 gives the exact uncompressed length, 1 through 131072. One independent
LZ4 block follows. The decoded bytes contain these fields in order.

1. A u8 colour count from 1 through 128 and that many complete canonical
   pixels, including alpha when present. The first is the background.
2. A nonempty cell bitmap, one bit per cell in row-major order, starting
   at the low bit of the first byte. Its size is
   `ceil(ceil(width/64) * ceil(height/32) / 8)` bytes. Unused bits
   must be zero. An unset cell keeps all previous bytes and validity.
3. For counts up to four, one mask per remaining colour in palette order.
   For counts above four, one shared foreground mask. Each begins with a
   big-endian u16 band count. Bands follow from top to bottom with
   disjoint row ranges within each mask. Each band has a `!HHHB`
   header giving patch-local x, y, width and height. It fits inside the
   patch, has positive width and is 1 to 16 rows high. Each column from
   left to right contributes `ceil(height/8)` bytes, low byte first.
   Bit 0 marks the top pixel. Unused high bits must be zero.
4. For counts above four, each band's column masks are immediately
   followed by one u8 palette index per set bit, before the next band.
   Visit columns left to right and set bits top to bottom. Each index
   must be at least 1 and strictly below the colour count. This lets
   shaded text keep the exact coverage values produced by its toolkit.

Start with background, then paint set mask bits in order. Later colours
take precedence. Only selected cells receive pixels. Check the entire
block, including band lengths, padding and absence of trailing data,
before changing any cache. Each selected cell becomes a valid XOR base.
One APPLIED covers the packet. Loss of an unacknowledged screen packet
invalidates all its selected cells at the host.

**Pattern patch (9).** Use the same rectangle, length cap, independent
LZ4 block, palette and cell bitmap as encoding 8. Replace the colour masks
with a packet-local list of definitions followed by placement bands.
All multibyte integers below are big-endian.

- A u16 gives the number of definitions, 1 through 256. Their numbers
  start at zero. Each definition starts with a size byte and a kind byte.
  The high nibble of the size is width minus one and the low nibble is
  height minus one. Both dimensions range from 1 through 16.
- Kind 0 carries one u8 palette index per pixel, row-major, including
  background pixels. Every index must be below the palette count.
- Kind 1 carries two u16 values, x and y in window coordinates. Read
  the whole rectangle of that size from the same window's canonical
  pixels **before any part of this packet is written**. The source must
  fit the window, every touched cell must have a valid base and every
  source pixel must appear in the palette. Reject any other kind.
- One or more bands follow until the end of the block. A `!HBH`
  header gives the patch-local top, height (1 through 16) and number of
  placements (1 through patch width). Bands fit the patch and have
  disjoint, increasing row ranges.
- Each placement is `!HB`. The top 12 bits of the u16 give the horizontal
  gap from the previous placement's right edge or from the patch's left
  edge for the first one. The low four bits give the offset down from the
  band top. The u8 selects a definition. Placements must fit the band
  and patch. All other pixels start at palette index zero. Only selected
  cells are committed after validation.

The host uses up to 1024 four-byte position hints per window. It verifies
each candidate against the current delivery bases byte for byte. Overwrite,
refresh and lane loss can make a hint useless. A missing or mismatched
source produces literal data. The viewer discards definitions after each
packet. No font, persistent pattern table or extra synchronization is
required on the viewer. Screen loss invalidates all unacknowledged
destinations, as for encoding 8.

First cell update must not use XOR. Canonical bytes are not the desktop and are never
modified by composition. Decode into an independent BGRA window cache. RGB332 uses
integer component scaling; RGB565 uses bit replication. Premultiplied RGB is clamped to A to avoid
quantization overshoot. Declared opaque source regions force A=255 before encoding.
Unknown cells have an opaque gray placeholder for display, but NO valid XOR base.
This allows visible old/placeholder imagery; it does not claim pixel accuracy.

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
opaque source pixels qualify. Both sizes have positive dimensions up to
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
Full occlusion and offscreen tests use server geometry and definite opacity; no alpha
scan or image classifier. Visibility is rebuilt only when geometry/order/opacity changes.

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

The focused window gives the cell under the pointer and its patch
priority within their budget. Each priority packet leaves the next turn
to the ordinary scan when work remains. The scan resumes across patches
so repeated changes at the top of a window cannot monopolize the link.
Sparse patches group only visible, source-ready cells.
A patch fitting the minimum burst can wait for credit,
with changes coalesced until admission. Larger patches can use individual
cells when admission fails. The host uses a 16 ms media interval under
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
