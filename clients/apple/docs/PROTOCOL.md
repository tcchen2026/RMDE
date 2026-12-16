# RDH1 / windows-v1 — audited client wire contract

This document describes the paused Swift client and the original fixtures.
Use the [active protocol](../../../server/docs/WINDOW_PROTOCOL.md) and
[shared Rust wire types](../../../proto/src/wire.rs) for the current
desktop clients. Integers below are **big endian** and the cell size is 64×32.

## Important server-document correction

The earlier handoff prose called a SCENE window entry 25 bytes. Its actual Python format `!IIiiHHB` is **21 bytes**. This client and generated golden fixtures use 21. Do not change the running server to match the typo.

## Framing

16-byte header `!4sBBHII`: `RDH1`, version=1 (u8), kind(u8), flags=0(u16), sequence(u32), payload_bytes(u32). Maximum payload 131072. TCP/SSH chunk boundaries are unrelated to frames.

Kinds: HELLO=1 WELCOME=2 legacyTILE=3 APPLIED=4 COMMAND=5 REPLY=6 REVOKED=7 PING=8 PONG=9 CLIPBOARD=10 ERROR=11 SCENE=12 WINDOW_TILE=13. This client negotiates only windows-v1; unsupported legacy frames are rejected.

## HELLO / WELCOME

HELLO JSON: version=1, action=attach, render_mode=windows-v1, max_bps (4096..10000000), credit_bytes=32768 (8192..65536), window_cache_bytes=96MiB (16..512MiB).

WELCOME contains generation, session_id, render_mode, pixel_format=RGB332, width, height, window_tile=[64,32], max_bps, window_cache_bytes. Client bounds output to 320..3840 x 200..2160 and refuses a server cache allowance above its requested cap.

## SCENE

Payload: revision(u32), count(u32), then `count` entries:

`id(u32), epoch(u32), x(i32), y(i32), width(u16), height(u16), alpha(u8)`.

Complete bottom-to-top snapshot; absent IDs are removed. Max 128 windows. Dimensions 1..8192. Coordinates -32768..32768. Nonzero id/epoch, alpha 0 or 1. Same id+epoch preserves dimensions and alpha interpretation. Revision and media sequence are monotonic. Cache cost is `sum(w*h*(5+alpha))`.

## WINDOW_TILE

17-byte prefix `!IIHHHHB`: id,epoch,x,y,w,h,encoding. x aligned64, y aligned32; w/h must be the exact full cell or clipped edge size. Bytes are RGB332 or interleaved `(RGB332,A8)`; alpha is premultiplied in the sender's pixel interpretation.

Encoding: 0 raw replacement; 1 independent LZ4 replacement; 2 raw XOR; 3 independent LZ4 XOR. Decoder output length is exactly w*h*(1+alpha), at most 4096. XOR is illegal before a base for that cell. No LZ4 frame container or shared history.

SCENE and WINDOW_TILE share the consecutive media sequence, starting at 1. Accept every canonical delta in order. The shader/presentation may lag or coalesce GPU uploads, not skip canonical operations.

## APPLIED and commands

APPLIED uses header sequence=latest successfully decoded media sequence and JSON generation. Send cumulative ACKs promptly, not once per screen refresh. ACK does not mean GPU scanout; it means canonical data is accepted in bounded storage.

COMMAND has its own increasing header sequence and JSON `{generation, op, ...}`:
- pointer: kind=move/button, global x/y, button272/273/274, state0/1.
- key: Linux evdev key (0..767), state0/1.
- budget: max_bps.
- state, refresh, detach.
- clipboard_set: UTF-8 text, no NUL, <=65536 encoded bytes.
- clipboard_get.

Only selected commands such as state/budget produce REPLY. Clipboard setting and refresh do NOT provide an ACK to await before input. Ctrl+V after clipboard_set is ordered on the channel but toolkit offer delivery still needs real-app tests.

No wheel, native Unicode text, remote IME/preedit, file transfer, audio or cursor image message is presently defined. Do not invent command names and describe them as supported.

PING contains generation; PONG keeps the attachment alive. Existing server heartbeat timeout is 30s and apply timeout 10s. Client heartbeat is 10s, no-response timeout45s. REVOKED or EOF ends this controller without reconnecting automatically.

## Clipboard

CLIPBOARD JSON fragments: generation,id,offset,total,b64; total <=65536, strict sequential offsets and consistent ID/total, final bytes must be UTF-8 with no NUL. Empty text is valid. A compatibility complete `text` form is also accepted within the same bounds.

## Transport

SSH subsystem `rdhost`, or fixed remote exec of an absolute path plus `serve-stdio`. No PTY. Server stdout is RDH only, stderr is separately and continuously drained. Never reconnect automatically after another controller takes over. max_bps is RDH application-byte policy, not strict Ethernet/IP/TCP/SSH wire bandwidth.
