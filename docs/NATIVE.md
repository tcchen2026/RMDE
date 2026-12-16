# Built-in apps, the shared font and draw commands

Lead's design, 2026-10-27. Built: the font (`make fonts`), the strike and
canvas (`draw/`), the UI kit (`server/rdui/`; `cargo run --example
preview` paints samples), the apps (`server/rdapps/`), their windows in
the host and draw-v1 on both sides (N2). Start one with `rdehost launch
builtin:terminal` (or `notepad [file]`, `files [folder]`), or from
`autostart`.

## User decisions (2026-10-27)

- RemoteDE has built-in apps, written in Rust and running inside the
  `rdehost` process: a **file manager**, a **terminal** and a **notepad**
  (a plain text editor).
- They use a small UI kit in the spirit of Windows 8: flat areas of solid
  colour, clear type, no shadows, gradients or animation. That night the
  user settled it: Windows 8 everywhere, "a modern, and also stable
  desktop experience" that compresses well (Windows 2000's controls,
  tried that day, are gone). Controls are flat: white surfaces, one-pixel
  lines, pale buttons, a light blue selection; frames are one flat
  colour with the title centred and a red close button; the shell and
  the terminal are dark. Colours are exact RGB332 values, and GTK and KDE
  apps get the same ones (job W8). The one exception to "no shadows" is
  the user's, the same night: a soft black shadow right and below each
  window, drawn by the client, so it costs no bytes (`shadow-v1`).
- **A modern, simple desktop, on 16-bit** (the user, 2026-10-28: "the ui
  still like a toy", "I am think about a non-toy look and feel. modern
  and simple desktop, on 16-bit", "focus on 16bit but also workable on
  rgb332"). The Windows 8 tiles and blue frames went; the look is now
  close to Windows 10's: white title bars with the title at the left and
  wide flat caption buttons (close turns red under the pointer), a
  one-pixel border in the accent blue (grey while inactive) with the
  client's shadow, near-black text, pale grey lines, a light blue
  selection, flat icons drawn with fills, and a charcoal taskbar, Start
  menu and terminal. Colours are RGB565 (`rdproto::color`, `rdui::Color`);
  the low profile sends the nearest RGB332 by the perceptual table, which
  keeps greys grey.
- **One font**, shared by the host and the client, and always the
  monospace one: VibeOffice Mono.
- **The host draws everything**, as now. A few orthogonal remote commands
  (fill, copy, text) describe a change when that is cheaper than pixels,
  as RDP's drawing orders do; everything else goes as pixel tiles.

Why: a typed character in a built-in terminal costs tens of bytes instead
of kilobytes, a scroll costs one copy and a line of text, and a built-in
app costs a few MB of the host's memory instead of a GTK app's 30–60 MB.
Ordinary apps (VS Code, Firefox, LibreOffice) keep streaming pixels.

## The font

One family, **VibeOffice Mono**: Droid Sans Mono for Latin, Greek and
Cyrillic, with Droid Sans Fallback merged in for Hangul, kana and the CJK
ideographs (Google, Apache License 2.0).

- **Sources:** Debian's `fonts-droid` 20111207+git-1 (Droid Sans Mono) and
  20101110+git-3 (Droid Sans Fallback, the last with Hangul), downloaded
  from snapshot.debian.org at build time and checked by SHA-256, like the
  static build's sources. Font files are build products and are never
  committed.
- **Changes:** the Fallback is scaled from 256 to 2048 units per em and
  merged under Droid Sans Mono; its characters get exactly two cells (twice
  the Latin advance), centred, so the font is a true dual-width monospace.
  The vertical tables are dropped and the font is renamed. Hinting is kept:
  with antialiasing off, FreeType's hinting is what keeps small text crisp.
  The name table says what the font was made from, as section 4 of the
  licence asks; the licence text ships with the binaries' notices.
- **Two forms:**
  1. **TrueType,** for ordinary apps. The host writes the file to
     `~/.cache/rdehost/fonts/` (the runtime is often RAM) and the session's
     fontconfig makes it the default monospace and the fallback for every
     character the system's fonts lack, so apps show CJK text even on a
     host with no fonts installed. Apps' own sans-serif choices stay.
  2. **A strike,** for the host's drawing and the client's TEXT command:
     the glyphs rendered once at build time by FreeType, hinted, one bit
     per pixel, at 14 px. It is embedded in both binaries, so both sides
     draw identical pixels. The strike file's SHA-256 is its version. A
     28 px strike can follow for scale 2 (HiDPI).
- **Layout is a grid.** Every character takes one cell or two (CJK), so
  the UI kit lays out in cells, like a terminal with real pixels: no
  kerning, no shaping, left to right.

## draw-v1, a windows-v1 extension

HELLO lists `draw-v1` and carries `"draw_font": "<strike SHA-256>"`. The
host accepts it only if its own strikes have that hash.

**DRAW (18), media:** sequenced and acknowledged by APPLIED like
WINDOW_TILE. Header `!IIH`: `window_id`, `content_epoch`, `op_count`, then
the operations, applied in order to the window's canonical storage
(RGB332, plus A8 for windows with alpha):

| Op | Body | Effect |
| --- | --- | --- |
| 1 FILL | `!HHHHBB` x, y, w, h, colour, alpha | Every pixel of the rectangle gets the colour (RGB332) and alpha. |
| 2 COPY | `!HHHHhh` x, y, w, h, dx, dy | Moves the rectangle by (dx, dy), as if through a temporary buffer. |
| 3 TEXT | `!hhBBH` x, y (the top-left of the first cell), colour, alpha, length, then UTF-8 | Pixels where a glyph's bit is set get the colour; the rest stay. Characters advance by their cells. |

Rectangles and text are clipped to the window. A character the strikes
lack draws as the replacement box.

**Rules:**

- The host draws every change into the window's canonical pixels first. A
  command is only another encoding of the cells it changes.
- A command may be sent only when every cell it reads is in sync on the
  client (sent, and unchanged since). COPY reads its source; TEXT reads
  the cells it draws over; FILL reads nothing.
- After the command, the cells it wrote are in sync, and the host's XOR
  bases for them are the new canonical pixels.
- Otherwise, or when tiles would be smaller, the host sends tiles. Clients
  without `draw-v1` always get tiles.

Built-in apps record commands as they draw. Later, the host can also find
COPY (scrolls) and FILL (solid cells) in ordinary apps' pixels.

**How the host applies the rules** (`delivery.rs`, `drawn` and
`send_draw`): a window's commands collect into one batch, which starts
only when every cell of the window is in sync, and is dropped (for tiles)
when anything is drawn without a command or the batch passes 64 KiB, as a
hidden window that keeps drawing would. A batch goes as one DRAW; over
4 KiB, its cells are encoded as tiles too and the smaller wins. After it,
the cells it wrote take the window's pixels as their XOR bases, and the
client marks a cell as a base only where one command covered it whole.

## The UI kit (`rdui`)

- **Look.** Solid areas, one accent colour, all text in VibeOffice Mono
  14 px; headings stand out by colour and space, not size. Colours are
  RGB565 constants in `rdui::theme`, with a role each (text, muted text,
  line, strong line, panel, accent, selection, danger, and the shell's
  three). The canvas turns them into the attachment's format: RGB332
  today, through `rdproto::color::rgb332`, so tiles and commands agree.
  Layout is in cells; rows and bars are a cell plus padding. Icons
  (`widgets/icon.rs`) are a few fills each, so they cost commands, not
  pixels.
- **Model.** Each app keeps its own state, handles events (key, pointer,
  wheel, resize, focus, timer) and redraws what changed. The kit draws
  through a canvas that writes the pixels and records the commands.
  Scrolling content scrolls with COPY and draws only the new lines.
- **Widgets:** label, button, text field, text area, list with columns,
  scroll bar, tool bar, menu (a popup window), and dialogs (message,
  confirm, enter a name, open and save). Keyboard focus moves with Tab;
  Enter and Escape answer dialogs.
- **Windows.** Built-in windows are host windows in the compositor's list,
  with the same stacking, focus, SCENE and budgets as Wayland windows, but
  no Wayland client. They draw their own title bar (title, minimize,
  maximize, close) in the kit's style.
- **Isolation.** A panic in a built-in app is caught at the app's event
  boundary: its windows close, the user gets a notice, and the desktop
  runs on.
- **Clipboard:** text, through the compositor's selection, so built-in and
  Wayland apps copy and paste between each other.
- **Input methods** (`ime-v1`): a focused text field or text area tells
  the host where its cursor is, and the client's own input method types
  into it with chosen text, exactly as for Wayland apps.

## The built-in apps

- **Terminal.** A PTY running the user's login shell, and a VT emulator
  from an existing, licence-checked Rust crate. A grid of 14 px cells;
  a changed run of cells is a FILL for the background and a TEXT; a scroll
  is a COPY; 256 colours map to RGB332. Target: a key echo under 100 bytes.
  Right-click copies and clears a selection or requests a clipboard paste.
  A mouse-reporting application receives the click itself. For multiple
  lines or more than 4096 UTF-8 bytes, the terminal holds one clipboard
  snapshot until the user approves a scrollable preview. Numbers distinguish
  actual lines from soft wraps. The PTY keeps draining while grid painting
  waits. Focus loss and viewer detachment discard the pending text.
- **Notepad** (`rdapps::notepad`, built). Plain UTF-8 text: open, save,
  save as, find, undo. Files up to 16 MB; other files are refused with a
  message. It keeps a file's line endings and byte-order mark, saves
  through a private temporary file and a rename, and asks before closing
  unsaved changes. It checks the file identity, length and timestamps from
  open or overwrite confirmation again before replacement. A conflict
  keeps the editor dirty so Save as can preserve the edits. The check
  cannot lock out an external writer racing the final rename. New files
  use exclusive creation. The view scrolls sideways, as a
  programmer's editor does.
- **File manager** (`rdapps::files`, built). A list (name, size,
  modified), folders first, folders to navigate, open (UTF-8 text in the
  notepad, other files with the system's default app), new folder, rename,
  copy, move, delete with a confirmation, and a terminal in the folder. No
  thumbnails and no trash. The file manager and chooser omit non-UTF-8
  names and report that omission. Copies stage in a private folder on the
  destination filesystem. Copy, move and rename publish with
  `RENAME_NOREPLACE`, including when the existing name is a dangling
  symbolic link. Copy, move and delete run on a worker thread
  that touches only the file system and wakes the host through `App::fd`,
  so a large tree never stalls the desktop. Escape cancels.
  In the file list, Ctrl+V and Paste ask the viewer to send its copied
  files here. Transfer to Client asks the viewer to save one regular file.
  The app passes the remote path through `Context::files` and refreshes on
  `Event::FileFinished`. The location field keeps ordinary text paste.

They start from the bar (H4), from `autostart` as `["builtin:terminal"]`,
or with `rdehost launch builtin:<name> [path]`. Each window is its own
instance, and all of them run in the host process (the user, 2026-10-27),
so another window costs only its canvas. Each app opens another: the
notepad with New or Ctrl+N (empty), the file manager with Ctrl+N (the
same folder) or Open in new window (a folder), the terminal with
Ctrl+Shift+N (the shell's current folder).

**Windows.** A built-in window is in the compositor's list like any other:
stacking, focus, minimize, maximize, and moving from its title bar. Its
outer 4 px resize it; the app gets the new size when the button is
released (each size is a new epoch, so a live resize would resend the
window many times). Keys go through the session's keymap, so `text` is
what the layout types; while it has focus, no Wayland surface does. A
second press within 400 ms and 4 px is a double click; one wheel notch is
one line. Copy sets the session's clipboard; paste reads it, from Wayland
apps through a pipe. A panic in an app closes its window and is logged.

## Code layout

| Crate | Path | Used by |
| --- | --- | --- |
| `rddraw`: strikes, canvas (fill, copy, text) on RGB332/A8 | `draw/` | host and client |
| `rdui`: widgets, layout, events | `server/rdui/` | host |
| `rdapps`: the terminal, notepad and file manager, each an `rdui::App` | `server/rdapps/` | host |
| built-in windows: events in, canvas out | `server/rdehost/src/builtin.rs` | host |
| the font build | `fonts/build.py`, `make fonts` | both builds |
