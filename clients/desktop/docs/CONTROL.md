# WebSocket control channel

The control channel lets tests, agents and tools observe and drive a running
`rdeclient`. It works with or without a window (`--headless`).

In a multi-window macOS process, `--control-file` belongs to the first
desktop only. Bringing another window forward never redirects control.
Closing the controlled session removes its endpoint. Other windows
continue independently. A controlled process exits when the last window
closes. A normal GUI launch stays in the Dock.

## Security

Anyone with the token sees and controls the remote desktop, so:

- It is off unless `--control-file PATH` is given.
- It listens only on `127.0.0.1`, on an ephemeral port. There is no option
  to bind elsewhere.
- At start, `rdeclient` publishes `PATH` atomically and exclusively. It
  writes a temporary file with mode 0600 in the same directory, then
  `link()`s it to `PATH`, which fails if `PATH` exists. It contains
  `{"url":"ws://127.0.0.1:PORT/","token":"<64 hex>","pid":N}`. It is
  deleted on exit, including on SIGINT, SIGTERM, SIGHUP and SIGQUIT.
- The handshake must carry `?token=<token>` in the request path. A wrong or
  missing token gets HTTP 401 before the upgrade; a request that isn't a
  WebSocket handshake is closed. Pending handshakes are handled
  concurrently: at most 16, each with a 1 s deadline. A 17th evicts a pending
  connection that hasn't sent a byte, or else the oldest. So idle or slow
  connections can't lock out the controller. The comparison is
  constant-time. The token comes from the OS random source.
- One control connection at a time. A second one gets HTTP 409. With a valid
  token, the host first waits up to 100 ms for a just-closed connection to
  release the slot.
- Control requests never end the session. When the input queue lacks room,
  the reply is the error `input queue full`, and `type` queues all of its
  characters or none.

The token, not the Origin header, protects against web pages in a local
browser. Origin is not checked, so a future browser tool can connect.

## Messages

All messages are JSON text frames. Requests carry an integer `id`; the reply
echoes it:

```json
{"id": 1, "op": "status"}
{"id": 1, "ok": true, "state": "attached", ...}
{"id": 2, "ok": false, "error": "not attached"}
```

| op | Fields | Reply |
| --- | --- | --- |
| `status` | | `state` (`connecting`, `attached`, `closed`), `width`, `height`, `generation`, `media_frames`, `bytes_received`, `reason`, `ssh_log`, `field`: the text field taking input (ime-v1), as `rect` (desktop coordinates) and `purpose`, or null |
| `snapshot` | | `png` (base64 of the composed desktop), `width`, `height`, `media_frames`, `media_sequences` (last applied sequence on each lane, keyed by lane number as a string), and `frame_ms` (time of the latest applied frame on the same clock as `queued_ms`). All are sampled under the same lock as the pixels. PNG encoding happens after the lock is released. |
| `pointer` | `x`, `y`, optional `button`, `pressed` | Without `button`: a move. With it: a button transition at x, y |
| `key` | `key` (evdev), `pressed` | `queued_ms`: when the key was queued, on `rect_wait`'s clock. A release of a key that isn't down is dropped |
| `wheel` | `x`, `y`, `dx`, `dy` (120 per notch) | Error if the host lacks `wheel-v1` |
| `type` | `text` (printable ASCII and `\n`) | Press and release per character, US layout, Shift as needed |
| `text` | `text` (UTF-8, 1..1024 bytes, no control characters) | Sends it as the input method would (ime-v1), to the field in `status`. Error if the host lacks `ime-v1` |
| `release_all` | | |
| `refresh` | | |
| `desktop_size` | `width`, `height` (640..3840 by 480..2160, even) | Asks the host to resize the desktop (scale 1); `status` shows the size once DESKTOP arrives. Error if the host lacks `resize-v1` |
| `clipboard_set` | `text` | |
| `clipboard_get` | optional `timeout_ms` (5000) | `text` |
| `wait` | `idle_ms`, or `media_frames`; optional `timeout_ms` (30000) | When no media frame arrived for `idle_ms`, or `media_frames` is reached. Error if closed or timed out. |
| `rect_wait` | `x`, `y`, `width`, `height` (at most 4096 pixels), optional `hash` (16 hex digits, FNV-1a-64 of row-major RGB), optional `timeout_ms` (30000) | Waits until the rectangle changes from when the wait was registered, or until it has `hash`. Replies with `frame_ms` (the client's monotonic milliseconds since the session started, for the media message that made the match), `media_frames`, `bytes_received` and `hash`. One wait at a time. For latency tests without PNGs. |
| `lanes` | | The screen lanes (lanes-v1): `active` (the lane number, or null), `connected` (lane numbers with a WELCOME), `switches` (spares made active), `failures` (logins that failed since the last success). |
| `close` | | Detaches the controlled session after replying. Other macOS windows stay open. |

Input ops reply after queueing, not after the host applied them. Use `wait`
before `snapshot`.

The client also pushes one event, without `id`, whenever the state changes:

```json
{"event": "state", "state": "closed", "reason": "replaced"}
```

In headless mode, the process keeps running after the session closes, so the
reason stays readable. It exits on `close`, on SIGINT, SIGTERM, SIGHUP or SIGQUIT (unless the
signal was ignored at start, as under `nohup`), or when the control
connection drops after the session closed.
