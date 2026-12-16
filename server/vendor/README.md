Smithay is vendored from upstream revision `712d565b4b8bf34a136f42b39fcbf729ab635d3f` with five changes in `smithay.patch`:

- Host-owned Xwayland startup and child reaping: upstream needs a way to construct client data without a Smithay-owned child and to disconnect it without a second waiter.
- Xwayland surface lifetime: upstream needs to remove destroyed surfaces from the serial map, releasing their captured pixels and stale associations.
- X11 responsiveness: upstream needs `X11Surface::send_ping` for clients advertising `_NET_WM_PING` and an `XwmHandler::pong` callback carrying the replying window and timestamp.
- Clipboard transfer lifetime: upstream needs `X11Wm::drop` to unregister its incoming/outgoing clipboard, primary and DND transfer sources and its X11 source before releasing the WM id.

- Idle Xwayland shutdown: upstream needs to negotiate XFixes 6 and set `ClientDisconnectFlagTerminate` on the WM connection when available, so that it does not prevent `-terminate` from stopping an idle server.

Drop this copy and restore the upstream Cargo patch once Smithay provides all five. Unused workspace applications, examples and benches are omitted.
