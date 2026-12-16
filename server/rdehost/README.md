# Rust host

## Smithay integration

| Globals | Host work required |
| --- | --- |
| `wl_compositor`, `wl_subcompositor` | Own commit capture, synchronized surface-tree traversal, input/opaque regions, damage mapping, flattening and frame callbacks. No Smithay desktop renderer or retained BGRA shadow. Empty commits do not recopy pixels. |
| `wl_shm` | Read ARGB8888/XRGB8888 through Smithay's SIGBUS guard; quantize damaged pixels directly to RGB332/A8 and release before delivery. Smithay's one SHM-unmap helper starts when a pool is destroyed. |
| `wl_output`, `xdg-output` | Advertise the configured desktop, scale 1 and 60 Hz. Pair output membership insertion with removal on surface destruction; missing removal retained weak surface records during churn. |
| `xdg_wm_base` | Send initial configure on first commit; defer initial maximize/fullscreen configure too. Track window metadata, popup geometry, family stacking, focus and move/resize/popup grabs. Unmap clears focus. Ping before grabs and while handling input; break timed-out grabs. |
| `xdg-decoration` | Always negotiate client-side decoration, without sending the initial configure early. |
| `wl_seat` | XKB evdev codes, negotiated layout with US fallback, keyboard/pointer focus, wheel axis events, and held-input release on detach or takeover. |
| `wl_data_device_manager`, primary selection | Follow keyboard focus for both selections. Cache up to 64 KiB of UTF-8 clipboard text when ownership changes; reoffer it after owner death. Nonblocking clipboard pipes have deadlines and bounded concurrency. Use Smithay's drag-and-drop grab. |
| `wp_viewporter`, fractional scale | Validate and apply crop/destination, buffer scale and all eight transforms during damage mapping/capture. Advertise fractional scale 1.0. |
| `wp_presentation` | Discard presentation feedback: the headless host cannot report physical scanout. Frame callbacks follow source-copy and pacing rules instead. |
| `xdg-activation` | Consume valid activation tokens and focus/raise the requested managed window. |
| Cursor shape | Accept shape and cursor-surface requests. Cursor display is H4; cursor buffers are released after their last read. |
| Relative pointer, pointer constraints | Send relative deltas; activate requested locks/confinement inside the surface's input region. Suppress absolute movement while locked or when confinement would be crossed. Detach deactivates constraints. Cursor-position hints do not warp the viewer's cursor. |
