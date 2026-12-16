# RDH1 common framing and legacy desktop-v1

The current RMDE host and desktop viewer require [windows-v1](WINDOW_PROTOCOL.md),
including sparse WINDOW_TILE replacements. Use a matching build of both
programs. This page covers the base frame and archived desktop-v1 captures.
For current clipboard operations, file prompts and desktop negotiation use
[the window protocol](WINDOW_PROTOCOL.md#shared-text-clipboard).

Transport is a reliable ordered byte stream: local Unix stream, SSH subsystem stdin/stdout. No extra TLS inside SSH, no custom cryptographic authentication. System sshd is the production authentication boundary. This is NOT standard Wayland wire format or RFB.

## Frame

Network byte order, 16-byte header (`!4sBBHII`): magic `RDH1`(4), version1(u8), kind(u8), flags=0(u16), sequence(u32), payload_len(u32). MAX_PAYLOAD=131072. Reject unknown flags/kind/version, oversize, non-object JSON. Decoder handles arbitrary read boundaries. There is no unbounded scanning through shell banners; binary stdout must be clean.

Base kinds 1..11: HELLO, WELCOME, TILE, APPLIED, COMMAND, REPLY, REVOKED, PING, PONG, CLIPBOARD, ERROR. Non-TILE base payloads are UTF-8 JSON objects. Negotiated extension kinds 12/13 have binary payloads. Error/EOF closes that attachment, not the desktop.

HELLO attach: `{version:1,action:"attach",max_bps:128000,credit_bytes:32768}`. A busy desktop requires the [viewer confirmation exchange](WINDOW_PROTOCOL.md#switching-viewers) before WELCOME. `status`/`stop` management HELLO on trusted same-UID local socket does not create a viewer. WELCOME includes uid/session_id/generation/width/height/tile=64/pixel_format=RGB332/max_bps/credit_bytes/backend/theme/accounting. UID is an observation from server OS, never client identity input.

Every COMMAND/APPLIED/PING has generation equal to active generation; stale writer closed. Only one controller active. Sequence for TILE increases by1; command sequence separately correlates REPLY. Current u32 frame sequence has no wrap negotiation; restart/reconnect before wrap (unexercised long-duration edge).

## TILE

9-byte descriptor (`!HHHHB`): x,y,w,h,encoding. x/y multiples64, w/h in1..64 and within output; right/bottom edge partial. encoding bit0=LZ4, bit1=XOR. Raw or decoded payload exactly w*h one-byte RGB332 pixels. First tile per attachment may not reference missing base. Subsequent XOR is against immediately preceding committed state for that tile. Color quantization `(r & 224) | ((g >> 3) & 28) | (b >> 6)`.

Send independent LZ4 blocks, no cross-tile compressor state. Client advances state when applying bytes. APPLIED header sequence acknowledges all tiles through that seq, body contains generation. Server advances send shadow only once corresponding message enters immutable ordered queue; pending unencoded tiles can coalesce. On replacement discard old connection and all its baselines; new viewer refreshes from current scene.

## Commands

`state`, `pointer` (kind move/button, x,y,button evdev,state), `key` (evdev key,state), `refresh`, `budget` (max_bps), `detach`, `clipboard_set` (UTF8 text), `clipboard_get`. No execute-shell RPC. GUI currently implements common US keymap; scroll/IME/layout expansion pending. Input held set cleared on takeover/detach to prevent stuck modifiers.

## Clipboard

Max UTF8 byte length65536. Set is one bounded inbound JSON. Get replies use CLIPBOARD JSON: generation, id, offset,total,b64. Chunks max1024 decoded bytes, one queued per opportunity, allowing input/image scheduling between chunks. Concatenate bytes then UTF8 decode only when total complete. A new transfer replaces prior pending reply. Replies to obsolete attachment/generation discarded. This is basic text selection, not files/HTML/DnD or complete primary-selection compatibility.

## Backpressure/accounting

Budget=minimum(client request, server per-user config). Actual application output paced by token bucket with a burst of 64 ms of the budget (at least 8192B); already accepted bytes in pipe/sshd/network cannot be recalled. Limit concerns RDH1 output bytes, NOT encrypted IP bytes/retransmits. A second admission bucket avoids producing images that cannot be sent. Background media has 10% budget. Image admission is one burst and the control queue two bursts (8192B and 16384B at the minimum). Credit default32768 and accepted range8192..65536 tracks tile message bytes accepted but not APPLIED; no-ACK timeout10s, activity timeout30s. Credit limits throughput with RTT, so this is not fixed8KiB everywhere.

Input/control also bounded; debug log volume must stay small and stderr continuously drained. No claim that two UIDs or SSH sessions have independent physical link bandwidth. System-level traffic shaping required for strict encrypted-wire cap.
