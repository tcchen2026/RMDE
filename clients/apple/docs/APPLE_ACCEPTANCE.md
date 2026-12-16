# Apple validation gate (not yet executed)

Build with the exact Xcode/SDK/crypto revisions intended for release. Record version, architecture and signing method. Start with Debug plus Metal API/GPU validation, then repeat performance runs in Release without validation overhead.

## Build and linking

1. Execute `tools/build_xcframework.sh` using verified, security-maintained upstream source trees. Check all five architectures and license outputs.
2. Run `tools/check_apple.sh`: Swift tests, macOS, iOS simulator, iOS device. This also typechecks Apple concurrency/interop that Linux parse checks cannot verify.
3. Check static libssh2/libcrypto resolution and no accidental Homebrew dependency in `.app`. Keep device and Simulator slices separate. Verify the compiled `default.metallib` exists and no source-compilation fallback is used in the shipped app.
4. Sign and launch native macOS, an iPhone and an iPad. Set app icons, identity, legal resources and final privacy/export declarations; those are release work, not provided certificates.

## Correctness and safety

Rebuild the SSH integration test against `rdehost` when Apple work resumes.

- Replay golden.rdh through SceneStore + Metal and compare a GPU capture with golden.bgra; nearest sampling, alpha clamping and source-over rounding may need <=1 byte display tolerance. Canonical window byte comparisons must be exact.
- Repeated resize/epoch transitions while three command buffers are in flight; look for use-after-free, staging overwrites, validation errors or stale validity bits.
- Rapid moves/raises without new tiles; uploaded window pixel bytes should remain zero.
- Layer partial/complete occlusion, clipped negative origins, transparent edges, never-sent cells and re-exposure. No stale base or uninitialized texture contents should leak.
- 1,000 successive XOR updates before one display refresh: final pixels correct, only latest cell uploaded.
- Wrong host pin must reject before user authentication. Do not solve a connection failure by disabling pinning.
- Encrypted OpenSSH subsystem and fixed remote exec against the actual deployment sshd; password and encrypted private-key import; sandbox/local-network permission; Keychain survival/revocation.
- Login from another client: old viewer exits, held keys/buttons are released by the server, no auto-reconnect tug-of-war.
- Hardware keyboards, independent left/right modifiers, non-US layout, auto-repeat, Retina scaling, letterboxing, touch drags, input focus loss. Check Unicode via explicit local text composition/paste, not claimed remote IME.
- Phone/iPad background, lock, permission denial, network switch, sleep/wake and memory pressure. Resume requires deliberate reconnect.

## Performance and energy

Use Instruments Time Profiler, Allocations, Metal System Trace and Energy/Power tools. Record the device model and OS; do not extrapolate Linux timings or Apple's advertised peaks.

Suggested cases (same server and scripted workload):

| Case | Key observations |
|---|---|
| Idle 60 seconds after initial synchronization | RenderCounters.frames should not grow absent changes; only server-heartbeat network activity, no 60Hz idle rendering |
| 1080p text editing at 128000 B/s | decoder CPU, scheduling-to-present p50/p95, allocated bytes, wakeups |
| Cached window drag | no pixel-upload increase; geometry draw cost only |
| Frequent obscured window updates | server sends little or no hidden data; no client redraw loop without messages |
| Several transparent windows | GPU utilization and overdraw; correctness before aggressive culling |
| 32 KiB/s and 150 ms RTT | APPLIED/credit throughput, bounded cache/queues, no missed key release |
| Low Power Mode | redraw cap drops to 15, compare useful-update latency and energy |
| Simulator vs physical device | report separately; simulator is not a mobile-energy result |

The renderer currently redraws the visible canvas when invalidated, even for a small tile. Partial dirty-target rendering, RGB332 lookup tables and shared/unified-memory direct texturing are future experiments, not assumed improvements. Add them only after measuring this baseline.
