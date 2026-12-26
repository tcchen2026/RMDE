Smithay is vendored from upstream revision `712d565b4b8bf34a136f42b39fcbf729ab635d3f` with five changes in `smithay.patch`:

- Host-owned Xwayland startup and child reaping: upstream needs a way to construct client data without a Smithay-owned child and to disconnect it without a second waiter.
- Xwayland surface lifetime: upstream needs to remove destroyed surfaces from the serial map, releasing their captured pixels and stale associations.
- X11 responsiveness: upstream needs `X11Surface::send_ping` for clients advertising `_NET_WM_PING` and an `XwmHandler::pong` callback carrying the replying window and timestamp.
- Clipboard transfer lifetime: upstream needs `X11Wm::drop` to unregister its incoming/outgoing clipboard, primary and DND transfer sources and its X11 source before releasing the WM id.

- Idle Xwayland shutdown: upstream needs to negotiate XFixes 6 and set `ClientDisconnectFlagTerminate` on the WM connection when available, so that it does not prevent `-terminate` from stopping an idle server.

Drop this copy and restore the upstream Cargo patch once Smithay provides all five. Unused workspace applications, examples and benches are omitted.

alacritty_terminal is vendored from crates.io, version 0.26.0, with two changes in `alacritty_terminal.patch`:

- Packed history: a line that leaves the screen keeps its text and how that looks, and no cells until someone reads or writes it. A blank line has none either. Upstream needs a compact form for `Row`, a use for it in `Grid::scroll_up`, `Grid::resize`, `Storage` and `Term::swap_alt`, and `Grid::pack` for lines that were read and screens that nobody sees.
- Coloured cells in a widened row: upstream needs `Row::grow` to mark the cells there are as occupied. Otherwise the next reset leaves the background of an earlier one behind.

Drop this copy once upstream packs its history. The recorded sessions in `tests` are omitted. Run them in a full copy of the crate when the patch changes.
