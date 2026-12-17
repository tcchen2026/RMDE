# The RMDE desktop

RMDE runs its own shell on the Linux host. Window management lives in the
compositor. The UI kit draws the taskbar, Start menu and notices in
[`server/rdapps/src/shell.rs`](../server/rdapps/src/shell.rs).

## Principles

1. **The shell is drawn by the host, as draw commands.** The taskbar, the
   Start menu, window menus, toasts and the log-off question are built-in
   windows (`docs/NATIVE.md`): they travel as draw-v1 commands, not
   pixels, so a redraw costs bytes, not kilobytes. Every client gets the
   same shell without any shell code of its own. A click on the shell
   shows its effect after one round trip.
2. **The host owns window management.** Raise, minimize, maximize and
   close happen on the host; the next SCENE shows them. Moving a window
   locally, before the host confirms, waits for a later version.
3. **The cursor is local:** the client draws it, and the host sends its
   shape on change (`cursor-v1`, `server/docs/WINDOW_PROTOCOL.md`).
4. **Calm visuals.** The desktop uses a small set of solid colours,
   rectangular window frames and no animations. Optional glass is composed on the
   client. Windows cast a soft shadow, right and
   below, which the client draws, so it costs no bytes. The built-in apps, GTK 3 and 4
   apps (the RMDE GTK theme) and KDE apps (the RMDE colour scheme) share
   one palette and one frame. Colours are 16-bit (RGB565), the medium and
   high profiles' format; the low profile maps them to the nearest of 256
   by a table that keeps greys grey (`docs/NATIVE.md`). The desktop is a
   deep blue; the shell and the terminal are charcoal.
   Text smoothing follows the connection profile: off for low, medium
   and huge latency (fontconfig and toolkit settings, with full hinting),
   which saves 15–30% of bytes, and on for high. Apps take it when they
   start. Apps also get calm defaults (no cursor blink, no animations)
   through a defaults layer that the user's own settings override
   (`server/docs/HOST.md`).
5. **Standard apps.** Editors, VS Code, terminals and browsers run
   unchanged, because the host is a real Wayland server.
6. **One user, one desktop, one viewer, as in RDP.** The desktop survives
   disconnects. The sign-in dialog offers to resume a background desktop,
   take over an active one, log off and start over, or cancel. The previous
   viewer learns why it was disconnected and how to use separate Linux
   accounts for simultaneous desktops.

## The taskbar

A bar along the bottom of the desktop:

```text
[RM] [F] [T bear@host: ~] [N notes.txt — Notepad]              ▂▄▆ 42 ms   21:47
[DE]                                                                2026-10-27
```

The charcoal taskbar starts with RMDE's hand-drawn mark. R and M sit above
D and a mint E. The pinned apps follow. Each window button shows its app
icon and title. The kit draws each icon with a few fill commands. Built-in
apps have their own icons. Other apps get an icon from the categories in
their desktop entry (terminal, files,
browser, code, text editor, office, pictures, sound and video,
settings), or a plain window. A window finds its entry by its app ID,
which is the desktop file's name or its `StartupWMClass`. The active window's
button is lit and underlined across in the accent; the others have a short
grey underline.

- It is docked: full width, above normal windows, never given keyboard
  focus, and it follows the desktop's size. Maximized windows stop above
  it.
- **Start** opens the Start menu.
- **Pinned apps** follow Start as icons alone, 48 pixels wide: Files and
  Terminal until the user pins others. A click opens the app; a right
  click offers its name, to open it, and Unpin from taskbar. While a
  pinned app has windows, their buttons take its place, so nothing shows
  twice (above, Terminal is pinned and open). A right click on an app in
  Start, or a window's menu, pins or unpins it. The host keeps the pins
  in `~/.config/rdehost/taskbar.json`.
- **Window buttons** appear in the order the windows first opened. Each
  main window shares its button with its dialogs and tool windows. A click
  brings the group forward and focuses its topmost window. Clicking the
  active button minimizes the group. The right-click menu offers Minimize
  or Restore, Maximize or Restore Size, Pin to taskbar or Unpin from
  taskbar, Force Quit… (only for a window that doesn't answer pings),
  and Close.
- **Tray:** three bars for the round trip (green below 150 ms, amber
  below 400 ms, red above; grey while detached), its milliseconds, and the
  host's time over the date. The round trip redraws only when its colour
  changes or it moves by a quarter and by 5 ms: each redraw is acknowledged and gives
  a new sample, so redrawing every change would never let the desktop
  idle.
- **Show desktop:** a thin strip at the right end, past the clock, does
  what Windows+D does: it minimizes every window, or brings them back.

## The Start menu

Charcoal like the taskbar: a search field on top, categories on the left,
their apps on the right with their icons, and two actions along the bottom.

- **Categories:** "RMDE Built-in Apps" first (Terminal, Files,
  Notepad), then the freedesktop main categories under friendly names
  (Accessories, Internet, Sound & Video, ...), then Other.
- **Search:** typing searches every app by name, generic name, keywords
  and id. Arrows choose, Enter or a click launches, Escape or a click
  elsewhere closes the menu.
- **A right click on an app** offers Open, and Pin to taskbar or Unpin
  from taskbar; Start stays open.
- **Apps** are the host's desktop entries that apply: not `NoDisplay` or
  `Hidden`, nor excluded by `OnlyShowIn` and `NotShowIn` (the desktop's
  name is `RemoteDE`). The host resolves the `Exec` line itself; no
  command runs arbitrary programs. An entry with `Terminal=true` runs in a
  built-in terminal. Installed or removed apps appear about a second
  later.
- **Log off…** on the left warns that unsaved work will be lost. Confirming
  ends the desktop and its applications.
- **Disconnect…** on the right explains that the desktop and applications
  keep running in the background. Confirming closes only the viewer.
  Escape or Cancel dismisses either confirmation.

## Managing windows

As on Windows:

- **Alt+Tab** shows the same window groups as the taskbar, including
  minimized groups, most recent first. Switching back to an application
  brings its dialogs forward with it. The switcher highlights the previous
  group first.
  Tab moves on, Shift+Tab and the arrows move either way. Releasing Alt
  switches to the lit window, Enter does too, and Escape keeps the current
  one. Apps never see the Tab; they see Alt go down and up, so none keeps
  it held.
- **The Windows key**, pressed and released alone, opens the Start menu or
  closes it. **Windows+E** opens Files, and **Windows+D** minimizes every
  window; pressed again while they all are, it brings back the ones it
  minimized, the active one on top. Other combinations reach the app.
  Both keys reach the desktop whenever the client sends key combinations
  (its "Apply key combinations" setting; by default in full screen).
- **Alt+F4** asks the active window to close, just like its × button.
  Closing a dialog leaves its owner open. The application can still ask
  about unsaved work. An open shell menu, Wayland popup or recognized
  X11 menu takes precedence over the application window. Over the bare
  desktop Alt+F4 asks to log off.
- **Double-clicking a title bar** maximizes the window or restores it.
- **Dropping a window at the screen's top edge** maximizes it; at the
  left or right edge, it takes that half of the screen. It keeps its old
  size in mind: dragged out again, a maximized or snapped window gets that
  size back under the pointer, at the same point across its title bar.
  A snapped window follows the desktop's size, and resizing it by its
  border makes it an ordinary window again. While the pointer is at an
  edge, a pane tinted with the accent shows under the window where it
  will land; it is a built-in window with alpha, drawn with two fills.
- **Windows+Left and Windows+Right** snap the active window to that half,
  **Windows+Up** maximizes it, and **Windows+Down** puts a maximized or
  snapped window back, or else minimizes it. Apps don't see these arrows.

## Notices

The desktop tells the user when something goes wrong that they can fix, or
that they should know about:

- an X11-only app started without Xwayland installed;
- an app that couldn't start or crashed at startup;
- a window refused because the viewer's cache limit was reached;
- the link limiting the requested speed.

Toasts appear at the top right for five seconds. They move down to keep
the active window's title bar and close button accessible. Each shows
a level badge (i, ! or ×). Click a toast to close it. The host
also implements `org.freedesktop.Notifications` on the session bus, so app
notifications (a build finished, a new mail) appear the same way.

## Window decorations

The RMDE frame has square corners and a white title bar with the app's icon
and title at the left, and flat minimize, maximize and close buttons, 46
pixels wide, at the right; close turns red under the pointer. A
one-pixel border goes round it in the accent blue, grey while another
window has the focus, and the client's shadow sets it off the desktop.
The border is thin, so the pointer resizes from a band around it: 6
pixels outside, 4 inside, and 16 along each corner; the cursor shows
the direction. On a maximized RMDE frame the buttons reach the top
edge, and clicking the top-right corner closes the window. A window
stays active while its menu
is open, as on Windows: the toplevel keeps xdg's activated state, and
its frame and taskbar button stay lit.

- **The host draws it** for every app that lets it: Qt apps ask through
  `xdg-decoration`, and GTK 3 and 4 windows without header bars (Thunar,
  xfce4-terminal) through KDE's server-decoration protocol, since the host
  prefers server-side frames. The frame is four thin built-in windows
  under the app's: the title bar, and the three other sides, so nothing
  hidden is stored or sent. Its title moves the window, the band around
  it resizes it, and its buttons act on it. A dialog can be maximized,
  snapped or closed independently. Minimizing it hides the whole group
  so the taskbar can bring it back. When opening a window or shrinking
  the desktop, RMDE allows space for the frame. If the application needs
  more room than is available, the close button stays in view.
- **The built-in apps** draw the same frame with the kit.
- **Glass effects** are optional and off by default. When enabled, the
  viewer softens the backdrop inside the 30-pixel caption, adds a
  translucent tint with soft light from the upper left and a fine highlight
  along the top edge, then displays the original icon, text and buttons.
  Notepad and Files extend the blur into their command bars. Terminal
  uses a near-black tint behind the grid and fills the space below and
  beside partial cells in both modes. Explicit terminal colours and
  selections stay opaque. The one-pixel border stays square. Reconnecting
  with another setting updates existing windows too.
- **GTK windows with header bars** draw their own title bar, which
  the RMDE theme styles to match. Their border falls outside the window geometry,
  which RMDE doesn't keep, so they have none. Apps built on libadwaita
  keep their own style, since libadwaita doesn't load themes.
- **The shadow.** Every window, menu and toast casts a soft black shadow,
  12 pixels to the right and below, fading in at the top and left ends.
  The client draws it (`shadow-v1`, `server/docs/WINDOW_PROTOCOL.md`), so
  it costs no bytes and an app's own shadow, cropped by the host, isn't
  missed. A host-drawn frame and its window cast one shadow. The taskbar
  and maximized and full-screen windows cast none.
