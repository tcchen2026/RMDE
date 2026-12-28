# Built-in apps, the shared font and draw commands

The font (`make fonts`), the strike, icons and canvas (`draw/`), the UI kit
(`server/rdui/`), the apps (`server/rdapps/`), their windows in the host and
draw-v1 on both sides. Start one with `rdehost launch builtin:terminal` (or
`notepad [file]`, `files [folder]`), or from `autostart`.

`cargo run --example preview` in `server/rdapps/` paints whole desktops of
the real apps to files, flat and with glass, composed by the client's own
code. Use it to review a change to the look; it needs no desktop.

## User decisions

- RMDE has built-in apps, written in Rust and running inside the
  `rdehost` process: a **file manager**, a **terminal** and a **notepad**
  (a plain text editor).
- **A modern, simple desktop, on 16-bit** (2026-10-28: "focus on 16bit but
  also workable on rgb332"). Earlier looks followed Windows 2000, 8 and 10.
  The current one is from 2026-12-26 ("the ui is ugly, especially in glass
  mode"): windows float over a wallpaper with round corners and soft
  shadows; a pale frame carries tools, tabs and side panes, and the content
  sits on a white card inside it; text is smoothed, headings are bold, and
  icons are one family of thin lines with a few coloured ones for files and
  apps. No animations. Colours are RGB565 (`rdproto::color`, `rdui::theme`)
  in every profile.
- **Features** ("features missing"): Files, Notepad and Terminal should do
  what people expect of such apps, not only the least.
- **One font**, shared by the host and the client, and always the
  monospace one: RMDE Mono.
- **The host draws everything**, as now. A few orthogonal remote commands
  (fill, copy, text, round, icon) describe a change when that is cheaper than
  pixels, as RDP's drawing orders do; everything else goes as pixel tiles.

Why: a typed character in a built-in terminal costs tens of bytes instead
of kilobytes, a scroll costs one copy and a line of text, and a built-in
app costs a few MB of the host's memory instead of a GTK app's 30–60 MB.
Ordinary apps (VS Code, Firefox, LibreOffice) keep streaming pixels.

## The font

**RMDE Mono** is a single family with two TrueType files. Droid Sans
Mono supplies Latin, Greek and Cyrillic. Droid Sans Fallback adds Hangul,
kana and CJK ideographs. Both source fonts are from Google under the
Apache License 2.0.

`make fonts` runs [the builder](../fonts/build.py). It checks both
Debian `fonts-droid` archives and their source fonts against pinned
SHA-256 digests. The archives are 20111207+git-1 for Droid Sans Mono
and 20101110+git-3 for Droid Sans Fallback. The builder keeps hinting,
removes overlapping characters and vertical metrics from the fallback
and records the changes in the name tables. Packages include the
license and attribution.

- For ordinary apps, the server installs `rmde-mono.ttf` and
  `rmde-mono-cjk.ttf` in `~/.cache/rdehost/fonts/`. Session fontconfig
  prefers RMDE Mono for `monospace` and uses it as a fallback for
  `sans-serif` and `serif`.
- For drawing commands, FreeType renders the glyphs once at 14 px, with
  light hinting and smoothing, into `rmde-mono-14.rdf`: 4 bits of coverage
  per pixel for one-cell glyphs and 2 for the wide ones. The builder draws
  box and block characters directly so adjacent cells join. The host and
  client embed the same strike and Unicode width ranges. Each character
  takes one or two cells, with no kerning or shaping. Bold and italic are
  made from the same glyphs, in integers, on both sides.

## Icons

`draw/src/icons.rs` holds RMDE's own artwork as paths on a grid of 16 units.
The build rasterizes them at 16, 20, 24 and 32 pixels, in integers. Most take
the colour a command gives; folders, file types and apps have their own.
Like the strike, both sides embed them, so an icon costs nine bytes.

## Drawing commands

[`draw-v1`](../server/docs/WINDOW_PROTOCOL.md#extensions) defines the
commands and their exact pixels. The rules behind them:

- The host draws every change into the window's canonical pixels first. A
  command is only another encoding of the cells it changes.
- A command may be sent only when every cell it reads is in sync on the
  client, or written before it by the same change.
- After the command, the cells it wrote are in sync, and the host's XOR
  bases for them are the new canonical pixels.
- Otherwise, or when tiles would be smaller, the host sends tiles. Clients
  without `draw-v1` always get tiles.

Built-in windows are RGB565 in every profile, and carry alpha only while
the viewer shows glass. Ordinary apps' scrolls also go as COPY, found in their
pixels.

**How the host applies the rules** (`delivery.rs`, `drawn` and
`send_draw`): a window's commands collect into one batch. It starts when
every cell of the window is in sync, or with a command that fills the
window, which needs nothing from before it. The canvas starts every layout
that way, so windows open, resize and reattach as commands, without a
single tile. A batch is dropped for tiles when it passes 64 KiB, as that of a
hidden window that keeps drawing would. Over 4 KiB, its cells are encoded as
tiles too and the smaller wins. A batch goes as one DRAW, or as several parts
when a slow link would never admit it whole; the client shows the parts
together. After the last, the cells they wrote take the window's pixels as
their XOR bases.

## The UI kit (`rdui`)

- **Look.** All text is RMDE Mono at 14 px; headings stand out by weight,
  colour and space, not size. Colours are RGB565 constants in `rdui::theme`,
  with a role each. A `Look` (light frame, paper, dark shell) gives a widget
  its colours, so the same menu or field works on each. `Canvas::surface`
  draws the frame's ground: solid when flat, clear when the viewer shows
  glass. Layout is in pixels from a few shared sizes (rows of 28, tool bars
  of 38, status bars of 26).
- **Model.** Each app keeps its own state, handles events (key, pointer,
  wheel, resize, focus, timer) and redraws what changed. The kit draws
  through a canvas that records the commands, and the host draws those in the
  window's pixels.
  Scrolling content scrolls with COPY and draws only the new lines.
- **Widgets:** button, text field, text area, list with columns, sorting and
  multiple selection, scroll bar, tool bar, status bar, title bar, menu, and
  dialogs (message, confirm, enter a name, open and save). Keyboard focus
  moves with Tab; Enter and Escape answer dialogs.
- **Menus are windows.** An app asks for one with `Context::menu`, and gets
  `Event::Menu` with the answer. The host opens it as a window above the
  app's, so it can reach past the app's edges, and the app stays active
  meanwhile.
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

- **Terminal** (`rdapps::terminal`). A PTY running the user's login shell,
  and a VT emulator from an existing, licence-checked Rust crate. A changed
  run of cells is a FILL for the background and a TEXT; a scroll is a COPY.
  - Tabs, each with its own shell; a new one starts in the current folder.
    Closing one with a program running asks first.
  - A scroll bar, search through the scrollback, and links that open in the
    desktop's browser on Ctrl+click (`http`, `https`, `ftp` and `mailto`).
  - 5,000 lines of scrollback in each tab. A line that leaves the screen
    keeps its text and how that looks. Its cells come back when the view, a
    search or a selection reads them. A full history takes 1–2 MB that way,
    not 11 at 90 columns or 29 at 240. The same goes for the screen of a tab
    that isn't shown.
  - Bold, italic, dim, struck and underlined text, the cursor's shapes, and
    colours that programs set.
  - Selection by character, word, line or block, which scrolls at the edges.
  - Right-click copies and clears a selection or requests a clipboard paste;
    with Ctrl or Shift it opens a menu. A mouse-reporting application
    receives the click itself. For multiple lines or more than 4096 UTF-8
    bytes, the terminal holds one clipboard snapshot until the user approves
    a scrollable preview. Numbers distinguish actual lines from soft wraps.
    The PTY keeps draining while grid painting waits. Changing tabs or input
    fields, losing focus, ending the receiving tab or detaching the viewer
    cancels pending reads and discards the preview. Closing an unrelated
    tab leaves the destination intact.
- **Notepad** (`rdapps::notepad`). Plain text, up to 16 MB.
  - Menus and a tool bar; undo and redo; find and replace with match case,
    whole words and a count; go to line; date and time; line wrap and line
    numbers, remembered between windows; the last six files.
  - It keeps a file's encoding, line endings and byte-order mark, and can
    reopen or save in another of nine encodings. It recognizes the encoding
    of text that isn't UTF-8.
  - It saves through a private temporary file and a rename, and asks before
    closing unsaved changes. A file that changed on disk is loaded again if
    there is nothing to lose; otherwise Notepad asks. It checks the file's
    identity, length and timestamps again before replacement. Approval covers
    only the revision seen when the question opened. Dismissing a reload
    question suppresses repeated prompts for that revision and leaves the
    save check intact. A conflict leaves edits available for Save as.
    The check cannot lock out an external writer racing the final rename.
    New files use exclusive creation.
- **Files** (`rdapps::files`). A list with name, size, date and type, folders
  first, sorted by any column.
  - Back, forward and up; a path bar whose parts are buttons, and which
    takes a typed path with Tab to complete it; a side pane with places,
    bookmarks, the trash and mounted disks; search below a folder.
  - Several files at once: cut, copy, paste, duplicate, compress, extract,
    move to the trash and restore. Rename, properties with permissions, and
    hidden files. A name that is taken asks to replace, keep both or skip.
    The selection follows entry paths through refresh, sorting and history,
    including the unique stored paths in the trash. Archives preserve paths
    relative to the nearest common parent of the selected entries.
  - A file opens in Notepad if it is text, else in the desktop's default app.
    Open with offers the installed apps for its type.
  - A folder follows changes that others make to it. Reading and copying run
    on their own threads and wake the host through `App::fds`, so a slow
    disk or a large tree never stalls the desktop. Escape cancels.
  - The file manager and chooser omit non-UTF-8 names and report that
    omission. Copies stage in a private folder on the destination
    filesystem. Copy, move and rename publish with `RENAME_NOREPLACE`,
    including when the existing name is a dangling symbolic link.
  - Cut and Copy in the file list stay within Files. Only Copy path on a
    single item supplies text. A new copy in another app or on the viewer
    clears the Files clipboard. Ctrl+V pastes from that clipboard if it
    holds files, or asks the viewer to preview an upload.
    Transfer to Client asks the viewer to save one regular file. The app
    passes the remote path through `Context::files` and refreshes on
    `Event::FileFinished`. The path bar keeps ordinary text paste.

Settings live in `~/.config/rdehost/<app>.conf`.

They start from the bar (H4), from `autostart` as `["builtin:terminal"]`,
or with `rdehost launch builtin:<name> [path]`. Each window is its own
instance, and all of them run in the host process (the user, 2026-10-27),
so another window costs only its pixels. Each app opens another: the
notepad with New or Ctrl+N (empty), the file manager with Ctrl+N (the
same folder) or Open in new window (a folder), the terminal with
Ctrl+Shift+N (the shell's current folder).

**Windows.** A built-in window is in the compositor's list like any other:
stacking, focus, minimize, maximize, and moving from its title bar. A
band around it resizes it; the app gets the new size when the button is
released (each size is a new epoch, so a live resize would resend the
window many times). Keys go through the session's keymap, so `text` is
what the layout types; while it has focus, no Wayland surface does. A
second press within 400 ms and 4 px is a double click; one wheel notch is
three lines, and smooth scrolling adds up to whole ones. Copy sets the session's clipboard; paste reads it, from Wayland
apps through a pipe. A panic in an app closes its window and is logged.

## Code layout

| Crate | Path | Used by |
| --- | --- | --- |
| `rddraw`: the strike, icons and drawing commands on canonical pixels | `draw/` | host and client |
| `rdui`: widgets, layout, events | `server/rdui/` | host |
| `rdapps`: the terminal, notepad and file manager, each an `rdui::App` | `server/rdapps/` | host |
| built-in windows: events in, canvas out | `server/rdehost/src/builtin.rs` | host |
| the font build | `fonts/build.py`, `make fonts` | both builds |
