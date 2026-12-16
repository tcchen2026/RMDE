# RDH1 windows-v2 (design, not implemented)

The Lead's design, 2026-11-14, from the user's request the same day: redesign
the codec, with no need to stay compatible. It replaces windows-v1's pixel
transport and the earlier v2 draft. The measurements behind it are in
`docs/codec-eval.md`, "windows-v2 lab"; the reference encoder and decoder
are `server/tools/codec_lab/codec2.py`. This file is the specification;
`WINDOW_PROTOCOL.md` describes what runs today.

The v1 numbers in this November comparison predate raster COPY and
palette tiles. See [the December measurements](../../docs/codec-eval.md)
for the current implementation. The v2 design remains a reference for
future changes to the same host and desktop client.

## The idea

v1 sends pixels: each changed 64x32 cell, compressed on its own. A page of
terminal text costs 170 KB, and scrolling it by one line costs 146 KB,
because every cell changed.

v2 sends **how to rebuild the window from what the viewer already has**:

- a rectangle of one colour (FILL);
- pixels the viewer already holds, moved (COPY: a scroll);
- a small shape the viewer was taught once, drawn again (STAMP: a letter,
  an icon);
- and pixels only for what is left (PIXELS, or PHOTO for photographs).

The host finds the shapes in the pixels. It needs no help from apps, no
fonts, and no knowledge of text: a letter is just a small patch of ink on
a flat ground that keeps coming back. The viewer keeps a table of shapes,
so the second "e" costs three or four bytes. Then all of a connection's
updates pass through one compressor, which shrinks those again and makes
a word, a line or a whole page that comes back nearly free.

Measured on real apps at 1920x1080 (exact pixels, decoded and compared):

| | v1 | v2 |
| --- | ---: | ---: |
| A key's echo in a terminal | 617 B | 75 B |
| A terminal scrolls one line | 145,777 B | 166 B |
| A page of terminal output | 170,927 B | 3,884 B |
| An editor scrolls three lines | 61,666 B | 764 B |
| A browser scrolls three lines | 374,752 B | 2,556 B |
| A terminal flooded with output, per frame | 345,361 B | 5,998 B |
| The same page of output, text smoothing on | 226,639 B | 5,880 B |

## What stays, what goes

Stays from v1:

- per-window canonical storage, one ordered stream per lane, decoded
  strictly in order;
- SCENE, the media sequence, APPLIED meaning "stored", pacing and lanes;
- cells of 64x32, but only as the host's bookkeeping (dirty, visible,
  priority). The wire has no cells.

Goes:

- WINDOW_TILE (13), DRAW (18), LZ4 and XOR bases;
- RGB332 and the per-profile pixel format: every window is RGB565;
- the font in the viewer: built-in apps' text is stamped like any other,
  so HELLO has no `draw_font`, and host and viewer can't disagree about a
  font;
- `desktop-v1` and `windows-v1`. A host accepts only `windows-v2`. The
  Swift client must be ported before it connects again.

## Negotiation

HELLO carries `"render_mode": "windows-v2"` and `window_cache_bytes`, as in
v1. WELCOME echoes both. `window_tile`, `pixel_format` and `draw_font` are
gone; `draw-v1` is no longer an extension. `profile-v1` still selects a
budget and the text-smoothing default, and now the photo policy below; it
no longer selects a pixel format. The other extensions are unchanged.

## Pixels and storage

- A window's canonical storage is RGB565, plus A8 when its SCENE entry has
  the alpha flag. The cache cost of a pixel is 6 bytes (2 canonical, 4
  BGRA), 7 with alpha, as for v1's RGB565.
- **New pixels are grey.** A window's storage starts as `0xDEFB` (the light
  grey 222, 223, 222), opaque. The viewer has no notion of an unknown
  pixel: what it shows is what it stores.
- **A resize keeps the pixels.** When a SCENE gives a window that the
  scene before it also had a new epoch (a new size, or alpha switched),
  its storage is the old storage, kept from the top left; pixels beyond
  the old size are grey, and new alpha is 255. A terminal or an editor
  that grows redraws little, so the host sends only what differs. A
  window that left the scene and comes back starts grey.
- **Parked windows.** SCENE's flags get bit 3, PARKED: the window keeps
  its storage and counts toward the cache limit, but isn't drawn and casts
  no shadow. The host parks minimized windows, so restoring one sends
  nothing but a SCENE. Parked entries come first in the list, before
  every drawn one, in any order. When a scene wouldn't fit the window or
  cache limit, the host leaves parked windows out of it, the longest
  parked first.

SCENE (12) is otherwise as in v1, and isn't compressed.

## Lanes

Each lane (the control lane alone, without `lanes-v1`) has its own:

- media sequence, as now;
- **stream**: one zstd context for its UPDATEs;
- **shape table**: numbers 0 to 8191.

So a lane depends on nothing another lane carries, and a dropped lane
takes its stream and its shapes with it. A lane's UPDATEs are handled
strictly in the order they arrive: each is decompressed, and dealt with
before the next is looked at. For its window, the viewer does one of
three things, by the rule it has today:

- **Applies it,** when the window is in its scene with that epoch.
- **Holds it,** when the UPDATE is ahead of its SCENE: its `window_id` is
  above every id the viewer has seen, or its epoch is above the window's.
  It holds the lane's later UPDATEs too, at most 4 MiB in all, and none
  of them is acknowledged until applied. (Today only that window's
  frames wait; with shapes, the lane's order must hold.)
- **Drops it,** when the window has left the scene or the epoch is older:
  no pixel changes, but its SHAPEs are still learned, and it is
  acknowledged.

The host sends nothing for an id that returns to the scene until that
SCENE is acknowledged, as now, so "gone" and "ahead" can't be confused.
When a lane is dropped (LANE), the UPDATEs the viewer still holds for it
are discarded with its stream and shapes.

### The stream

A lane's stream is a single zstd frame (RFC 8878) from the host, which
starts in the lane's first UPDATE and never ends. Each UPDATE's payload is
the next piece of it, and ends where a block ends (a flush), so the viewer
can decode the whole UPDATE when it arrives.

- The frame's header gives a window of at most 8 MiB, and no dictionary,
  checksum or content size. Anything else, or a block marked as the
  frame's last, is a protocol error.
- **Sizes.** The host keeps an UPDATE to at most 130000 bytes before
  compression. zstd adds only a few bytes to what it can't compress, so
  the payload fits RDH1's 131072. The viewer stops decoding, with a
  protocol error, as soon as one UPDATE passes 131072 bytes; it never
  inflates first and checks after.
- An UPDATE starts with its own length (below), so a piece that ends
  inside a block, or holds more than one UPDATE, is caught: a protocol
  error.
- The host chooses the level and the window. An x86 host uses level 3
  with long-distance matching and 8 MiB; a small host level 1 and 1 MiB.

## UPDATE (15), host to viewer, media

After decompression: `length`, `window_id`, `content_epoch`, `flags`
(one byte), then operations until the bytes end. The operations apply in
order to the window's storage.

- `length` counts the bytes after it, and must be exactly what the piece
  decoded to.
- `flags` bit 0 says the window has alpha, so colours are three bytes.
  For a window in the scene it must agree with the SCENE's flag. It is
  there for the UPDATE that is dropped: the viewer must still read past
  its operations to learn its SHAPEs, without knowing the window. The
  other bits are 0.
- A dropped UPDATE is parsed and its limits on sizes are checked, but
  nothing is checked against a window.

**Numbers.** `uv` is an unsigned LEB128 integer of at most five bytes
and at most 2^32 - 1. `sv` is a signed one, zigzag (0, -1, 1, -2 are 0,
1, 2, 3). `window_id`, `content_epoch` and every coordinate and size
below are `uv`.

**Colours.** A colour is two bytes, RGB565, least significant first. In a
window with alpha (`flags` bit 0) it is three: the third byte is the
alpha. A shape's own colours are always two.

| Op | Body | Effect |
| --- | --- | --- |
| 1 FILL | x, y, w, h, colour | The rectangle becomes the colour. |
| 2 COPY | x, y, w, h, sx, sy | The rectangle becomes the pixels of the same size at (sx, sy) in this window, as if through a temporary buffer. |
| 3 SHAPE | number, w (u8), h (u8), kind (u8), mask, colours if kind is 1 | Teaches the lane a shape, or replaces the one of that number. |
| 4 STAMP | x, y, colour, count, then count times: number, dx (`sv`), dy (`sv`) | Draws shapes, as below. |
| 5 PIXELS | x, y, w, h, pixels | The rectangle becomes the pixels. |
| 6 PHOTO | x, y, w, h, scale (u8), codec (u8), length, bytes | The rectangle becomes the decoded image, scaled up. Approximate. |

### SHAPE

- `number` is below 8192. `w` and `h` are 1 to 64, and `w` times `h` is at
  most 1024.
- `mask` is `h` rows of `ceil(w / 8)` bytes, the leftmost pixel in the
  most significant bit. At least one bit is set.
- `kind` 0 is a bare mask: a STAMP gives it a colour.
- `kind` 1 has its own colours: after the mask, the colours of its set
  pixels, row by row, as the `pixels` of a PIXELS one row high.
- A lane's shapes are worth at most 18 MB in the worst case (8192 of the
  largest), and in the lab's sessions under 1 MB. The table is not part
  of `window_cache_bytes`.

### STAMP

A run of shapes on one line. For each one: `x` grows by `dx`; the shape's
left edge is at `x` and the row below its last row is `y + dy`; then `x`
grows by the shape's width. So letters that follow one another on a
baseline are `dx` 0 and `dy` 0.

- Where the mask is set, the pixel becomes the run's `colour`, or the
  shape's own colour for kind 1. In a window with alpha, it gets the run's
  alpha either way. Other pixels are untouched.
- A number that was never taught on this lane, or a shape that isn't
  wholly inside the window, is a protocol error.

### PIXELS

`w` times `h` is at most 16384. `pixels` starts with one byte, n - 1:

- 0 to 254: a palette of n colours follows, then `h` rows of indices,
  each index 1, 2, 4 or 8 bits (for n up to 2, 4, 16, more), most
  significant first, each row padded to a byte. An index of n or more is a
  protocol error.
- 255: `w` times `h` colours follow, row by row.

### PHOTO

For photographs, where exact pixels cost ten times as much.

- `codec` 1 is a baseline JPEG (8 bits, one or three components) of
  `ceil(w / scale)` by `ceil(h / scale)` pixels; `scale` is 1, 2 or 4.
  `w` times `h` is at most 1048576, and `length` at most 65536. The
  viewer checks all of this from the image's header before it decodes
  anything; a progressive or four-component image is a protocol error.
- The viewer decodes it, scales it up to `w` by `h` (how is its choice),
  rounds each channel to the nearest RGB565 level, and stores that, with
  alpha 255. Two viewers may store slightly different pixels.
- The host therefore treats those pixels as approximate (below) until an
  exact operation replaces them. Text on a flat ground is never sent
  this way; text drawn over a photograph can be, until the exact pixels
  follow.

### Errors

An unknown operation, a short body, a rectangle that is empty or not
wholly inside the window, a COPY whose source isn't, or any limit above
passed: a protocol error, which closes the attachment, as in v1. The
viewer checks each operation before it changes anything for it.

**Work is bounded.** The rectangles of one UPDATE's FILL, COPY, PIXELS
and PHOTO operations cover at most eight times the window's area between
them; more is a protocol error. Without that, a hundred kilobytes of
ten-byte FILLs could ask for hours of work. A real update covers the
window two or three times at most (a COPY, the FILLs, the pixels).

## What the host must keep

The viewer does what it's told; exactness is the host's job.

- **The mirror.** For each window on an attachment, the host keeps the
  pixels the viewer has (2 bytes each, as v1's bases cost), and applies to
  it every operation it sends. The dirty cells are where the window
  differs from its mirror.
- **Unknown cells.** When the host can't tell what the viewer has in a
  cell, the cell is unknown: it is sent again whole (FILL, STAMP, PIXELS
  or PHOTO covering every pixel), and no COPY reads from it. A cell
  becomes unknown when:
  - a screen lane is dropped while an UPDATE that wrote the cell is
    unacknowledged (the lane's stream and shapes go with it);
  - a SCENE gives its window a new epoch while such an UPDATE is
    unacknowledged on another lane: the viewer may apply that UPDATE
    before the SCENE, or drop it after;
  - the viewer asks for a refresh.
- **Approximate pixels.** After a PHOTO the mirror holds the window's true
  pixels, flagged approximate. The host compares the window with the
  mirror as usual, so a photograph that scrolls isn't sent again; and it
  sends the exact pixels later, when the profile says so. The flag may be
  kept per pixel, as the reference does, or per cell. Per cell, a COPY
  flags every cell it moves an approximate pixel into, and only exact
  operations that cover a whole cell clear its flag.
- **Shapes.** The host keeps each lane's table as the viewer has it. It
  stamps a number only after teaching it on that lane, and reuses the
  oldest numbers. A SHAPE replaces its number for every STAMP after it
  in the stream, so the host never teaches a number again while a STAMP
  of the old shape is still to be sent.
- **No operation is larger than the lane's burst** (at least 8192 bytes
  today), so an UPDATE can always be made to fit what the lane may send.
  A cell of raw pixels is 4097 bytes, 6145 with alpha. A photograph is
  cut into PHOTOs that fit.
- A window's UPDATEs go on one lane at a time, and SCENE goes before the
  UPDATEs that need it, as in `lanes-v1`.

## How the host chooses operations

Any list of operations that rebuilds the window is valid. This is the
reference encoder's way (`codec2.py`), which the measurements used; the
host's encoder starts from it. Wrong guesses cost bytes, never
correctness, because the host builds each operation from the pixels it
must produce.

1. **Scroll.** Hash each row of each 64-pixel band, in the mirror and in
   the window. The changed rows vote for a vertical shift; if the best one
   fixes at least a third of the changed rows, the bands' runs become COPY
   rectangles.
2. **Work rectangles.** For each cell that still differs: the box of its
   changed pixels if that is under half the cell, otherwise the whole
   cell, so that neighbours join into large FILLs.
3. **Ground and ink.** A pixel in a 3x3 block of one colour is flat. Each
   pixel's ground is the colour of the nearest flat pixel within 24
   pixels; a pixel that differs from its ground is ink.
4. **Rules.** Ink in a run of 24 or more pixels of one colour, across or
   down (a border, an underline), becomes a FILL of its own. Otherwise it
   would chain the letters beside it into one large shape.
5. **Shapes.** The remaining ink falls into connected components. One
   wider than 20 pixels (letters that touch, as smoothed ones do) is cut
   at its thinnest columns. A piece of one colour is a bare mask; any
   other piece has its own colours. A component taller than 48 pixels is
   not a shape.
6. A work rectangle whose ink is all shapes is sent as FILLs of its
   ground and STAMPs. Any other is sent as PIXELS; or as PHOTO, when the
   profile allows, if it is a whole cell with more than 96 colours and
   under a quarter of it flat. With flat ground in it, it may hold text,
   and stays exact. Neighbouring photo cells join into PHOTOs of at most
   512 by 128 pixels, halved again while one is too many bytes.

Built-in apps skip all this: their FILL and COPY commands are the same
operations, and their text is stamped from the host's strike, each glyph
taught once per lane.

## Scheduling

Pacing, priorities and lanes are as today. What changes:

- **UPDATEs are sized before they are compressed.** The host fills one
  with a window's operations up to what the lane may send now, compresses
  it, and charges what it came to. A compressed UPDATE can't be taken
  back (the stream has moved on), so it is queued without a second
  check; zstd adds at most a few bytes to what doesn't compress. While
  the lane is still open, the host builds the next one, or the link
  would run at a fraction of its rate.
- **Text first.** Within a window: COPY, then FILLs and STAMPs, then
  PIXELS, then PHOTO. A slow link shows a readable window before its
  pictures.
- **A colour first.** For cells that must wait (a photograph on a slow
  link), the host may send a FILL of their average colour at once. It is
  about 10 bytes, and replaces v1's grey placeholder with something close.
- **Interactive updates** (the control lane, with `lanes-v1`): changes to
  at most four cells of the focused window, as today. The rule doesn't
  depend on how they encode, so the lane is chosen before encoding.
- **All of today's limits still hold:** tokens, the lane's queue and the
  flight are checked against an UPDATE's size before compression, and
  none is overdrawn. A pass that stops for lack of work or CPU marks its
  frames app-limited, as now, so a trickle isn't taken for the link's
  capacity.
- **Photos by profile:**

  | Profile | PHOTO | Exact pixels follow |
  | --- | --- | --- |
  | low, huge-latency | quality 50, scale 2 | when nothing else has waited for 2 s |
  | medium | quality 60 | when nothing else has waited for 1 s |
  | high | quality 80 | as soon as nothing else waits |

  A photo-like cell that keeps changing (v1's "hot" cells: video, an
  animation) is sent as PHOTO at scale 2 on every profile until it
  rests. Text that keeps changing is still stamps: a flooded terminal
  is 6 KB a frame.

## Costs

- **Viewer:** per lane, a zstd window (at most 8 MiB) and the shape table.
  Decoding is copies and table lookups. zstd is libzstd, linked
  statically as in the host (it builds for Linux and cross-builds for
  Windows here); JPEG decodes in pure Rust. The pure-Rust zstd decoder
  tried, `ruzstd` 0.8.3, can't be used: it holds back a window's worth
  of bytes until a frame ends, and a lane's frame never does.
- **Host:** the mirror, as v1's bases; per lane, the zstd encoder (its
  window plus its tables: by zstd's parameters about 10 MB with an 8 MiB
  window and 2 MB with 1 MiB, not measured here) and the shape table.
  zstd is C, built into the static host like libxkbcommon.
- **Host CPU is not measured yet.** The reference encoder is Python. The
  work is a few linear passes over the changed cells (hashes, a distance
  transform, connected components), then zstd on a few kilobytes instead
  of LZ4 on megabytes. The first job measures it, on x86 and for ARMv6.

## Not in this design

- The RDH1 frame header, JSON control messages and input: unchanged.
- Resume after a reconnect. It would start each lane's stream and shapes
  afresh, like a new lane.
- WebP for PHOTO: half of JPEG's bytes or less at the same quality in
  the lab, but another C library in the host. `codec` 2 is free for it
  if photographs turn out to matter.
- Horizontal scrolls, and a scroll of one part of a window beside
  another part's: sent as changed pixels.
