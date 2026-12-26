# Codec evaluation

## Typing and scrolling over slow links (2026-12-26)

The [slow-link test](../clients/desktop/tests/experience.py) ran again with
the codec of the sections below: over local SSH through the simulator with
300 ms RTT, 30 ms of jitter each way and 0.5% loss at 1 MB/s or 1% at
128 KB/s, with seeds 1 and 2 and RGB565 on both links. The desktop has
1920×1080. Lines and pages come from `less` in a maximized Xfce terminal.
Times go from the key to the frame in the client's storage. Each entry is the
median and p95 of both seeds, 40 samples or 20 pages.

| | 1 MB/s, ms | 128 KB/s, ms | Bytes at 1 MB/s |
| --- | ---: | ---: | ---: |
| Typing in a terminal | 318 / 357 | 320 / 356 | 127 / 167 |
| Typing in an editor | 311 / 345 | 307 / 357 | 125 / 130 |
| Typing beside continuous output | 319 / 367 | 316 / 425 | 618 / 899 |
| A line | 327 / 361 | 333 / 381 | 378 / 530 |
| A page | 401 / 679 | 388 / 707 | 3,546 / 6,262 |
| A line, AA on | 333 / 619 | 335 / 369 | 400 / 617 |
| A page, AA on | 385 / 656 | 402 / 721 | 3,376 / 6,142 |

The bytes of typing beside output include that output. In the
[runs of 2026-12-15](#application-and-link-checks) a line took 1,886 bytes and
a page 7,479 at p95, and 2,632 and 12,672 with AA on.

At the median a line comes within 35 ms of the RTT and a page within about
100 ms. The long times at p95 come from lost segments, each of which stalls TCP
for 300 or 600 ms here. Seed 1 lost none on the way down at 1 MB/s, and there
a page took 429 ms at most. Other work kept the machine at a load of 10 to 25
meanwhile.

### Video beside typing

One 1280×720 window of noise repaints at 60 Hz, as in
[W6 of 2026-12-17](#typing-alongside-continuous-motion), with VP8 on and RGB565.
A terminal lies over a corner of it. The host now knows that this one is
opaque, so the noise shows as an L. The video took the largest rectangle in
that, and the cells beside it went as exact tiles and used up the link. Now it
may cover hidden cells too. It also comes back when it has paused, which failed
on a slow link, because the app could only draw one frame for each complete
repair.

| Link | Version | Windows/s | Tile packets | Key p95 of the slower window, ms |
| --- | --- | ---: | ---: | ---: |
| 100 ms, 1 MB/s | Release of 2026-12-17 | 5.94 | 0 | 123 |
| | Before this fix | 2.69 | 8,402 | 132 |
| | Now | 5.99 | 0 | 127 |
| 300 ms, 128 KB/s | Release of 2026-12-17, three runs | 5.33, 6.17, 6.09 | 0, 0, 87 | 588, 407, 442 |
| | Before this fix | 0.26 | 1,058 | 379 |
| | Now, four runs | 8.01, 5.62, 6.02, 5.74 | 0, 0, 0, 0 | 348, 459, 364, 455 |

The first three runs of both versions went by turns on the same busy machine.

## Less memory for Terminal and for windows without alpha (2026-12-26)

This isn't about the codec, but Terminal took by far the most memory. Its
library stored every column of every line with 24 bytes, in history too, and
there are 5,000 lines of that in each tab. The
[patched copy](../server/vendor/README.md) packs a line to its text and how
that looks when it leaves the screen. The screens of hidden tabs, and the
second screen that programs like Vim use, are packed as well.

A window whose app sends alpha but shows none is stored without it, as those
that declare themselves opaque already were. Xfce's terminal is one.

What the static x64 host has for itself in one session at 1920×1080:

| Step | Before | After |
| --- | ---: | ---: |
| Files, Notepad and Terminal | 4.1 MB | 3.9 MB |
| 6,000 lines of output in Terminal | 15.5 MB | 4.7 MB |
| That window maximized, and 6,000 lines more | 46.0 MB | 9.0 MB |
| Two more tabs with 6,000 lines | 110.4 MB | 10.3 MB |
| An Xfce terminal on top, maximized | 116.8 MB | 14.9 MB |

The digests of kept cells are found through 16-bit chains now and no longer
through a hash map, which takes 0.16 MB instead of 0.6. Before this section and
the next one, the last row was 135.2 MB.

Output in Terminal costs 0.2 µs more for each line. Packing again after a
scroll takes 5 to 12 µs. 3,000 random sessions with 2.6 million lines read the
same as with the original library.

## One copy of each window's pixels (2026-12-26)

The host kept the pixels of an app's window twice, the second time as what the
viewer had, and those of a built-in window also in its canvas. Now there is
[one copy](../server/docs/HOST.md#compositor) and a mark for each cell that
the viewer shows as it is. Only before such a cell changes do the viewer's
pixels go aside. The wire format is the same.

What the static x64 host has for itself, without the pages of the program
file and what it shares with apps, on a desktop of 1920×1080:

| Step | Before | After |
| --- | ---: | ---: |
| A viewer and the taskbar | 1.8 MB | 1.4 MB |
| Files, Notepad and Terminal | 9.8 MB | 4.1 MB |
| A maximized Xfce terminal adds | 12.4 MB | 6.4 MB |

What the stream has for one window of about 1920×1080, as the least, the
median and the most of the 23 recordings below:

| | RGB565 before | RGB565 after | RGB332 before | RGB332 after |
| --- | ---: | ---: | ---: | ---: |
| Between steps | 4.1, 4.6, 4.9 MB | 0.5, 0.5, 0.6 MB | 2.4, 2.6, 2.9 MB | 0.5, 0.5, 0.6 MB |
| At any time | 5.1, 5.8, 6.2 MB | 1.8, 3.4, 5.1 MB | 2.9, 3.3, 4.1 MB | 2.9, 3.2, 3.4 MB |
| A pass, on top | 1.2, 1.9, 4.7 MB | 0.7, 0.7, 1.5 MB | 1.0, 1.3, 2.7 MB | 1.9, 2.2, 2.7 MB |

A pass takes more in RGB332 now, because it has to convert the pixels it
learns from. RGB565 pixels are read where they are. Over all recordings the
host needs 2% more processor time in RGB565 and 3% more in RGB332, as the
least of six rounds each.

## What packets teach in windows-v1 (2026-12-26)

Joint cells used to start from an empty model in every packet. Now a packet
[goes on](../server/docs/WINDOW_PROTOCOL.md#joint-cells) with what the last one
in its slot has taught: patterns, colours and the odds of every decision. The
replay is that of the next section, with four more recordings, of Chinese text
in a browser and a terminal. Nothing was tuned on those. The link has 1 MB/s,
both columns keep cells, and every frame matched.

| Capture | RGB565 before / after | RGB332 before / after |
| --- | ---: | ---: |
| Terminal | 164,792 / 115,525 | 164,753 / 114,702 |
| Terminal, AA on | 198,967 / 123,110 | 172,478 / 119,355 |
| Terminal flood | 672,158 / 449,182 | 674,088 / 450,906 |
| Editor | 119,295 / 99,732 | 94,477 / 76,588 |
| Editor, AA on | 203,521 / 134,598 | 123,311 / 93,220 |
| File manager | 30,709 / 25,870 | 25,453 / 21,936 |
| Browser | 701,240 / 620,983 | 312,100 / 274,559 |
| Browser, AA on | 764,943 / 643,686 | 332,452 / 286,498 |
| Photograph | 841,009 / 787,497 | 260,692 / 253,760 |
| LibreOffice Writer | 155,520 / 115,663 | 147,903 / 110,359 |
| LibreOffice Writer, AA on | 345,423 / 175,445 | 234,389 / 156,846 |
| LibreOffice Calc | 108,290 / 72,240 | 102,473 / 67,170 |
| LibreOffice Calc, AA on | 139,696 / 80,991 | 108,085 / 71,730 |
| Chromium | 326,474 / 276,006 | 190,882 / 154,349 |
| Chromium, AA on | 386,803 / 295,236 | 212,177 / 165,233 |
| xterm | 86,889 / 66,841 | 87,877 / 66,492 |
| xterm, AA on | 149,511 / 96,312 | 121,004 / 88,003 |
| PDF viewer | 800,449 / 367,125 | 384,634 / 219,752 |
| PDF viewer, AA on | 804,487 / 368,741 | 375,445 / 218,883 |
| Chromium, Chinese | 483,845 / 374,484 | 346,663 / 256,503 |
| Chromium, Chinese, AA on | 1,276,878 / 691,817 | 669,749 / 387,503 |
| Terminal, Chinese | 388,354 / 199,616 | 389,652 / 200,185 |
| Terminal, Chinese, AA on | 1,796,271 / 464,134 | 833,257 / 283,842 |
| All | 10,945,524 / 6,644,834 | 6,363,994 / 4,138,374 |

That is 39% less in RGB565 and 35% less in RGB332. Some steps, as the mean for
RGB565:

| Step | Samples | Before | After |
| --- | ---: | ---: | ---: |
| Typing in the terminal | 73 | 90 | 70 |
| Typing in the terminal, AA on | 73 | 123 | 75 |
| Terminal page, AA on | 10 | 9,025 | 5,178 |
| Typing in the editor, AA on | 49 | 385 | 243 |
| Editor page, AA on | 6 | 10,543 | 6,177 |
| Typing in Writer, AA on | 50 | 1,120 | 569 |
| Writer page, AA on | 5 | 24,305 | 10,297 |
| Terminal page, Chinese | 6 | 40,617 | 19,041 |

**Memory** decides the sizes, because the host mostly runs on a VPS with 256 to
512 MB. The states don't belong to windows. There are at most two of 0.5 MB,
however many windows there are, and the packets of all windows use them in
turn. In exchange, coding reads the viewer's pixels where they are and no
longer copies them. The most that a pass takes on top of what the stream keeps
fell from 18.0 to 4.8 MB, most of which is the new page itself.

**Time.** For the 1,324 frames of all captures the host took 11.3 s of one core
of a Ryzen 7 9850X3D instead of 11.8, and the client's model 4.4 s instead of
5.8. No small processor was measured.

What the choices are worth, over all captures in RGB565 and without limits on
time, where the committed coder before this took 8,733,527 bytes:

| Choice | Bytes |
| --- | ---: |
| 2^16, 2^17 or 2^18 patterns (0.2, 0.4 or 0.8 MB) | −21, −25 or −28% |
| Learning from up to 64, 256 or 1,024 old cells | −16, −21 or −26% |
| Two windows by turns in one slot, not in two | 0 to +6% |

The middle row is from an earlier version with larger tables. Wide contexts help
where there are only two colours, narrow ones elsewhere, so the model looks at
41 pixels or 11. Naming colours by number in the tables would halve them, but
highlighted code has too many colours for that.

The test decoder in C was written from the specification alone. It decoded
every packet of all 23 captures in both formats and ended with the same
pictures.

## Kept cells in windows-v1 (2026-12-26)

The viewer now [keeps cells](../server/docs/WINDOW_PROTOCOL.md#kept-cells)
that stayed on the screen, and the host brings them back when a window
shows them again. The replay is that of the next section with a clock: 200
ms pass after a key or a wheel notch and 1.2 s after anything else. Both
columns have joint cells, for a link of 1 MB/s. Every frame matched.

| Capture | RGB565 before / after | RGB332 before / after |
| --- | ---: | ---: |
| Terminal | 180,105 / 164,255 | 179,895 / 164,606 |
| Terminal, AA on | 216,726 / 197,891 | 184,351 / 171,757 |
| Terminal flood | 668,723 / 671,147 | 668,079 / 671,719 |
| Editor | 206,180 / 119,932 | 147,389 / 92,324 |
| Editor, AA on | 331,009 / 199,433 | 193,143 / 124,264 |
| File manager | 31,856 / 30,561 | 26,229 / 25,353 |
| Browser | 1,814,448 / 699,075 | 728,888 / 311,105 |
| Browser, AA on | 1,966,495 / 765,247 | 772,138 / 330,049 |
| Photograph | 1,089,973 / 840,955 | 338,812 / 260,862 |
| LibreOffice Writer | 159,893 / 156,156 | 153,200 / 149,333 |
| LibreOffice Writer, AA on | 353,787 / 338,819 | 240,809 / 233,115 |
| LibreOffice Calc | 141,402 / 107,135 | 133,783 / 99,818 |
| LibreOffice Calc, AA on | 168,691 / 133,954 | 131,912 / 102,513 |
| Chromium | 373,884 / 325,204 | 235,928 / 189,266 |
| Chromium, AA on | 469,134 / 378,590 | 269,406 / 209,430 |
| xterm | 107,806 / 87,512 | 107,068 / 86,622 |
| xterm, AA on | 176,028 / 149,383 | 141,975 / 120,587 |
| PDF viewer | 795,066 / 757,285 | 370,946 / 371,085 |
| PDF viewer, AA on | 792,788 / 776,620 | 370,768 / 365,068 |

All of them together took 31% fewer bytes in RGB565 and 24% fewer in
RGB332. The gain comes from going back to tabs, pages and sheets that were
there before. Where nothing returns, as in the flood, keeping costs under 1%.
Recalled cells need no coding: over all RGB565 captures the host's time
fell from 9.2 to 8.4 s and that of the client's model from 4.7 to 3.5 s.

## Joint cells in windows-v1 (2026-12-26)

[WINDOW_TILE encoding 8](../server/docs/WINDOW_PROTOCOL.md#joint-cells)
now codes the changed cells of an update together, with a model that
predicts each pixel. It replaces the colour masks and pattern patches
measured further down, which are gone. At this time each packet still decoded on
its own: it could learn from pixels that the viewer has, but no state
survived it.

The replay takes 588 frames from nine captures of whole windows of about
1920×1080: a terminal, an editor and a browser, each with antialiasing on
and off, a file manager, a photograph and a terminal flooded with
output. It runs them through the host's window stream and the client's
model without a network and compares every pixel after every frame. All
of them matched. Bytes include the RDH1 and tile headers and leave out SSH.
These are for a link of 1 MB/s:

| Capture | RGB565 before / after | RGB332 before / after |
| --- | ---: | ---: |
| Terminal | 257,040 / 180,105 | 262,907 / 179,895 |
| Terminal, AA on | 933,520 / 216,726 | 524,408 / 184,351 |
| Terminal flood | 685,689 / 668,723 | 680,617 / 668,079 |
| Editor | 718,062 / 206,180 | 347,486 / 147,389 |
| Editor, AA on | 2,060,324 / 331,009 | 693,282 / 193,143 |
| File manager | 67,675 / 31,856 | 56,029 / 26,229 |
| Browser | 4,296,790 / 1,814,448 | 1,564,822 / 728,888 |
| Browser, AA on | 5,275,521 / 1,966,495 | 1,940,385 / 772,138 |
| Photograph | 2,761,931 / 1,089,973 | 919,421 / 338,812 |

The model's constants were tuned on the terminal, editor, browser and
photograph captures. To see whether they fit just those, `capture.py`
then recorded five other apps with other fonts, colours and content. They
gained as much, again at 1 MB/s:

| Capture | RGB565 before / after | RGB332 before / after |
| --- | ---: | ---: |
| LibreOffice Writer | 530,081 / 159,893 | 435,339 / 153,200 |
| LibreOffice Writer, AA on | 1,889,607 / 353,787 | 1,111,447 / 240,809 |
| LibreOffice Calc | 807,853 / 141,402 | 993,748 / 133,783 |
| LibreOffice Calc, AA on | 3,363,766 / 168,691 | 1,292,917 / 131,912 |
| Chromium | 968,983 / 373,884 | 614,147 / 235,928 |
| Chromium, AA on | 3,037,255 / 469,134 | 1,141,471 / 269,406 |
| xterm | 145,708 / 107,806 | 147,393 / 107,068 |
| xterm, AA on | 1,509,137 / 176,028 | 295,687 / 141,975 |
| PDF viewer | 2,667,299 / 795,066 | 1,638,059 / 370,946 |
| PDF viewer, AA on | 2,793,569 / 792,788 | 1,640,677 / 370,768 |

Some kinds of step in the first set, as the mean for RGB565:

| Step | Samples | Before | After |
| --- | ---: | ---: | ---: |
| Typing in the terminal | 73 | 249 | 89 |
| Typing in the terminal, AA on | 73 | 694 | 122 |
| Terminal scrolled by a line, AA on | 27 | 1,620 | 615 |
| Terminal page, AA on | 10 | 63,042 | 8,920 |
| Typing in the editor, AA on | 49 | 1,591 | 421 |
| Editor page, AA on | 6 | 112,430 | 10,842 |

It costs CPU time. On one core of a Ryzen 7 9850X3D the 1,186 frames of
both sets took the host 9.2 s instead of 3.2 and the client's model 4.7 s
instead of 0.6. Neither side was measured on a small processor.

The host weighs this cost against the link and sends single cells where
those should arrive sooner. **On a fast link that takes more bytes than the
previous codec.** At 3 MB/s it affects only the flood, with 2,071,071
bytes. At 10 MB/s it affects most of the captures, here in RGB565:

| Capture | Before | After |
| --- | ---: | ---: |
| Terminal | 257,040 | 1,059,179 |
| Terminal, AA on | 933,520 | 4,235,435 |
| Terminal flood | 685,689 | 2,602,558 |
| Editor | 718,062 | 933,587 |
| Editor, AA on | 2,060,324 | 335,228 |
| File manager | 67,675 | 203,454 |
| Browser | 4,297,118 | 4,959,052 |
| Browser, AA on | 5,301,260 | 4,124,292 |
| Photograph | 2,760,130 | 1,910,028 |

The host then needed 244 ms for the terminal. The replay has no network,
so it can't tell whether the single cells really arrive sooner.

The test decoder in C was written from the specification alone. It read
the packets of all captures, in both formats, with and without alpha and
for windows down to one pixel wide. Both decoders also agreed on some
15,000 damaged packets.

## Software VP8 in windows-v1 (2026-12-17)

The [video extension](../server/docs/WINDOW_PROTOCOL.md#vp8_data-22-and-vp8_end-23)
keeps a fixed window-local rectangle for each prediction chain. An
integration test moved a window 24 times while reversing the order of
damage to two separated columns. The 320×192 region stayed at (64, 0)
with one keyframe. The same test passed on a Raspberry Pi 5 and under
ARM1176 emulation. The full set of 78 window replays passed on the
Pi 5 and on the ARMv6 binary under QEMU. The emulator checks correctness
only.

### Encoder cost

These measurements use one libvpx software thread at CPU-used −8,
42 ms per picture and no lookahead. The input is pre-rendered RGB565.
Times include colour conversion, resizing where indicated, compression
and copying the packet. They exclude application drawing, compositor
capture, SSH, client decoding and display. Each entry is the median of
the runs' per-frame p50 CPU times. The 640×360 inputs use five runs of
48 pictures. Larger inputs use three runs of 24 pictures. Orbit has
moving objects and shadows. Tunnel has moving high-contrast edges.

| Source | Coded | Target kb/s | Pi 5 | Single-vCPU x86-64 VPS |
| --- | --- | ---: | ---: | ---: |
| Orbit 640×360 | 640×360 | 1,920 | 5.64 ms | 5.73 ms |
| Tunnel 640×360 | 640×360 | 1,920 | 5.87 ms | 6.07 ms |
| Tunnel 1280×720 | 1280×720 | 6,500 | 21.64 ms | 24.04 ms |
| Tunnel 1280×720 | 640×360 | 1,920 | 8.90 ms | 8.92 ms |
| Tunnel 1920×1080 | 1920×1080 | 6,500 | 41.35 ms | 51.16 ms |
| Tunnel 1920×1080 | 960×540 | 4,320 | 19.61 ms | 19.58 ms |

At 1080p, CPU-used −16 reduced those native-size medians to 33.26 ms
and 40.01 ms. A 42 ms interval leaves little CPU time for applications
on a single-core machine. RMDE adjusts search effort, cadence and bitrate
before reducing the coded dimensions. Pi Zero hardware was unavailable.

### Bytes including the sharp refresh

A Linux replay passed 48 original shader pictures at 640×360 through the
host's window delivery loop at 42 ms intervals. It used RGB565, a fixed
1,250,000 B/s ceiling, immediate acknowledgements and no SSH framing.
The replay advanced until every final tile matched the source exactly.
Both paths can coalesce updates, so the totals cover the same source
interval with different numbers of pictures delivered.

| Scene | VP8 off, bytes | VP8 on, bytes | Of which final exact tiles | VP8 pictures |
| --- | ---: | ---: | ---: | ---: |
| Aurora | 2,665,391 | 1,079,037 | 147,800 | 38 |
| Orbit | 2,609,072 | 1,038,704 | 84,303 | 38 |
| Tunnel | 1,140,047 | 1,042,147 | 92,949 | 38 |
| Grain | 2,980,399 | 1,394,135 | 461,085 | 37 |

Orbit kept the static top 96 rows out of the video region. Grain is
decorrelated noise. Lower traffic on this input comes with severe
detail loss. At 1,920 kb/s the luma SSIM of a separate 48-picture
encode was 0.379 for Grain, 0.955 for Tunnel, 0.982 for Orbit and
0.986 for Aurora. The comparison used FFmpeg's YUV420p conversion
of the original RGB565 pictures.

A local Firefox test played a 640×360 WebM loop beside static text for
eight seconds. The captured region was 640×384 at (64, 96) in a
1280×758 window. The bottom 24 rows rounded the region to whole cells.
All 182 VP8 pictures shared this rectangle and needed one keyframe.
The sidebar was pixel-identical throughout. After pause, the repaired
image matched a forced refresh. The viewer received 2.62 MB including
repair, compared with 1.62 MB with VP8 disabled and the normal repaint
throttling. Smoother motion can use more bandwidth.

### Slow playback and tile scheduling

An isolated Firefox test played a local WebM into a canvas, first at
420×236 and then at 1470×924. The Linux client used a local bridge and
a 250,000 B/s cap. The table counts complete video pictures and
WINDOW_TILE packets over a fixed playback interval. These runs compare
an earlier VP8 build with the revised static x64 host bundled in the
desktop client. The counts include the initial switch to video. The
exact repair after pause was checked separately against a forced refresh.

| Source interval | Observation | Earlier pictures / tiles | Revised pictures / tiles |
| --- | --- | ---: | ---: |
| 2530 ms | 20 s | 0 / 2695 | 6 / 898 |
| 300 ms | 13 s | 0 / 1645 | 39 / 65 |

In both cases the final video rectangle covered the canvas and the last
quarter of playback needed no additional tile packets. Four more runs
with the native Linux development host reproduced both results for
coverage and steady tile count. The slow source needed several seconds
to qualify. Encoding cannot increase the source frame rate. A separate
regression test enlarges content within one window and checks the new
generation, stable tile count and final pixels. A rising VP8 frame count
alone can hide an undersized region.

A Linux host replay used RGB565 captures of browser, editor and terminal
windows with and without antialiasing, plus files, photos and a terminal
flood. Each capture used four pointer locations and two fixed rates.
The replay advanced in 16 ms steps with a simulated 224 ms ACK delay
and 4 MiB credit. The measured delay ends when the host queues the cell
under the pointer. Network and client display time are excluded.

| Rate | Pointer p95 before | Pointer p95 after | Worst full paint, both |
| --- | ---: | ---: | ---: |
| 131,072 B/s | 352 ms | First pass | 6640 ms |
| 250,000 B/s | 160 ms | First pass | 3552 ms |

In sequential replay at 250,000 B/s, the sum of dirty cells just before
each new picture fell from 101,564 to 32,181. Traffic including final
repair grew from 7.51 MB to 7.99 MB. The counter measures pending exact
work and excludes cells in active video. In particular, the fast terminal
flood stayed lossless and left more cells pending than before. Editor
and terminal sequences used no video. Browser tab changes could still
trigger video. Every final tile base matched its RGB565 source. These
runs submitted pictures every 128 ms, with 48 ms for the terminal flood
and 1900 ms for photos.

A two-window replay paired 1280×1024 crops from the browser, editor and
terminal with a status line changing every 512 ms in a second window.
At 128,000 and 250,000 B/s, with VP8 on and off and a status line one
or eight cells wide, all 528 changes reached the host queue. The longest
wait was 64 ms. Both windows finished with exact tile bases in all 24 runs.

In two SSH W3 runs with 100 ms RTT, 1 MB/s and simulated loss disabled,
the focused window using ordinary screen bandwidth during keyboard
scrolling reduced page delivery p95 from 218 and 209 ms to 153 and 144 ms.
Single-line delivery p95 changed from 131 and 127 ms to 128 and 126 ms.
Each run measured 20 lines and ten pages in Xfce Terminal.

### Typing alongside continuous motion

The [W6 harness](../clients/desktop/tests/experience.py) ran over SSH
with one 1280×720 noise window, a terminal and a text editor. The two
modes used the same Linux host and headless client binaries, Medium
profile and seeds 1 and 2. SHA-256 prefixes were `3eb1d5d0` on the host
and `8e1cf009` on the client, before adding the ARM installers. Rates
cover a 60 s interval after warm-up. The p95 column gives the slower
of the two windows, each with 20 key-to-glyph measurements.

| Network | VP8 | Full-window equivalents/s | Motion KB/s | Host CPU | Key p95, ms |
| --- | --- | ---: | ---: | ---: | ---: |
| 100 ms, 1 MB/s, 0.2% loss | Off | 0.46 / 0.47 | 861 / 869 | 1.1% / 1.1% | 146 / 131 |
| 100 ms, 1 MB/s, 0.2% loss | On | 6.49 / 6.07 | 240 / 223 | 8.1% / 7.5% | 119 / 123 |
| 300 ms, 128 KB/s, 1% loss | Off | 0.04 / 0.05 | 76 / 93 | 0.7% / 0.7% | 365 / 389 |
| 300 ms, 128 KB/s, 1% loss | On | 6.12 / 8.93 | 37 / 48 | 4.8% / 6.3% | 359 / 603 |

Each pair gives the two runs in seed order. The rate counts delivered
destination area, including scaled pictures. On the slower link the
encoder stepped down to 640×360 in both runs. It stayed at 1280×720 on
the faster link. Host CPU is a percentage of one logical core. Peak
host RSS ranged from 45 to 60 MiB during playback and 28 to 29 MiB
with VP8 off. The [typing target](guide.md#goal) was met on the faster
link. Neither mode reliably met 350 ms on the slower link. The small
samples and different loss positions limit comparisons of tail latency.

[Capture verification](../clients/desktop/tests/verify_vp8.py)
reassembled all 1,678 complete VP8 pictures including warm-up and
decoded them with FFmpeg's native VP8 decoder. The separate
`make vp8-test` comparison also checked the decoded YUV planes against
libvpx for a deterministic fragmented sequence.

A follow-up after the tile scheduling changes used the bundled x64
host (`247c3fa85625`) and Linux client (`2cd18079b574`) with seed 1.
Each typing column reports p95 milliseconds from key to glyph. W1 and
W6 report the slower of the two windows. W2 measures typing while a
different terminal prints continuously. W3 measures page delivery.

| RTT and downstream | W1 quiet | W2 output | W6 video | W3 page |
| --- | ---: | ---: | ---: | ---: |
| 100 ms, 1 MB/s, 0.2% loss | 116 | 118 | 119 | 147 |
| 300 ms, 128 KB/s, 1% loss | 356 | 394 | 341 | 406 |

The slower connection still missed the 350 ms typing target in W1 and
W2. W6 delivered 6.0 and 9.4 full-window equivalents/s respectively.
On the slow link the coded size fell to 320×180, trading detail for
cadence. FFmpeg decoded 365 and 567 complete pictures including warm-up.

## Reusing repeated window pixels (2026-12-15)

RMDE now looks for repeated shapes inside the pixels of any window.
For example, two instances of the same shaded letter at different
baselines can use the same definition. A definition can come from a
rectangle already present on the viewer or from literal palette indices
in the current packet. The viewer resolves all sources before applying
any destinations, including when the update covers the source itself.

The host keeps 1024 location hints per participating window (4 KiB).
The hash only suggests coordinates. The host checks the complete
rectangle against the current delivery bases, including alpha. A stale
location, collision, missing base or lost screen lane cannot authorize
an incorrect copy. Definitions expire at the end of the packet. Joint
cells have since replaced this encoding.

### Why use shapes

The Lead compared byte dictionaries with spatial reuse on the same
captured, antialiased terminal pages. The earlier foreground masks
needed a median 30,003 bytes per page in offline replay. Sorting the
palette and keeping a rolling byte dictionary reduced this to 22,093
with LZ4 or 17,062 with Zstandard level 1 in a Python experiment.
The Rust pattern encoder reached 7,770 bytes and needs no persistent
dictionary on the viewer. The dictionary experiment used the existing
mask packet boundaries. A preliminary shape-finding experiment ended
under high load (4.02). No timings from that experiment are used.

### Exact replay

The Lead replayed 31 terminal frames in each mode through the Linux
release host library, using full damage and RGB565 with opaque A8.
The source was the captured 1918×1006 window in the W3 workload. Two
other sequences used 11 captured 800×600 window images each. They
contain one initial frame and ten wheel steps per app. The independent
Python decoder checked canonical bytes after each update. All 84
frames matched. Each comparison uses the same input pixels, includes
frame headers and excludes SSH. The terminal baseline uses the column
masks at `57f7f30`. For Kate and Firefox the comparison uses the previous
delivery code at `0081c57`, before pattern reuse.

| Action | Samples | Median bytes before / after | p95 bytes before / after |
| --- | ---: | ---: | ---: |
| Terminal line, AA off | 20 | 1,017 / 1,017 | 1,886 / 1,886 |
| Terminal page, AA off | 10 | 6,020 / 4,654 | 10,361 / 7,331 |
| Terminal line, AA on | 20 | 2,405 / 2,011 | 3,285 / 2,632 |
| Terminal page, AA on | 10 | 30,003 / 7,770 | 53,886 / 12,693 |
| Kate wheel | 10 | 1,913 / 1,911 | 2,741 / 2,735 |
| Firefox wheel | 10 | 2,977 / 2,916 | 3,247 / 3,247 |

One-minute load started and ended at 2.73 for the final terminal replay
and 2.67 for the app comparison. A first prototype preferred patterns
for dense regions and increased Kate's p95 to 2,996 bytes. Comparing
the actual compressed lengths before sending fixed that regression.
The gains vary with the workload. Existing vertical copies already
handle much of a wheel step. The host still uses ordinary cells for
busy photographic regions and never relies on font identity in this
path.

In the ten antialiased pages, 13,169 of 15,638 placements used
previously stored pixels. These counts come from the captured stream.
The counting step ran under high load (5.13). It measures no timing.

### Application and link checks

The 1 MB/s and 128 KB/s runs use local SSH, medium and low respectively,
300 ms RTT, 30 ms jitter in each direction, seed 1 and 0.5% and 1%
segment loss. W3 uses a maximized Xfce terminal paging through the host
source with `less`. The observer checks the whole desktop above the
taskbar. It records both the application of the matched frame to client
storage and the end of the PNG round trip. Neither measures scanout.
Ten page samples make the nearest-rank p95 the slowest page.

The final W1–W4 runs used the matching x86-64 release builds (SHA-256
prefixes `7017e69508` for the static host and `46133c3a40` for the
client). Both completed all 60 typing observations and 30 scrolling
observations per link. Load went from 1.15 to 0.93 on medium and 0.85
to 1.00 on low. Antialiasing was off.

| Workload | 1 MB/s medium | 128 KB/s low |
| --- | ---: | ---: |
| W1 terminal / editor input p95, ms | 345 / 331 | 352 / 340 |
| W2 typing during output p95, ms | 429 | 366 |
| W3 line p95 bytes | 1,886 | 1,850 |
| W3 page p95 bytes | 7,479 | 7,407 |
| W3 line p95 delivery / PNG, ms | 355 / 393 | 354 / 391 |
| W3 page p95 delivery / PNG, ms | 369 / 417 | 411 / 445 |
| W4 attach after WELCOME, ms | 74 | 78 |

On low, the slowest line took 982 ms through the PNG observer. W4 used
mostly cleared windows. SSH and WELCOME took another 2.84 and 2.94 s.
The single-line byte goal and both page latency goals passed in these
runs. Medium line latency exceeded the 350 ms limit. Typing during
output exceeded 350 ms on both links. A single seed cannot establish
latency guarantees.

With antialiasing on, W3 ran separately on medium. The 30 observations
all matched. The table tracks successive builds under the same link
settings, including the PNG observation time. Each also contained
scheduling changes. The offline comparison above isolates the encoders.

| Build | p95 bytes, line / page | Page p95 ms | Load at start / finish |
| --- | ---: | ---: | ---: |
| Four colours per patch (`be906626a4da`) | 6,689 / 252,403 | 3,043 | 2.80 / 1.91 |
| Shaded masks (`efb74e42575b`) | 3,285 / 64,997 | 2,028 | 3.53 / 2.37 |
| Pattern reuse (`7017e69508`) | 2,632 / 12,672 | 436 | 1.00 / 1.09 |

The final shaded line took 357 ms to client storage and 393 ms through
PNG at p95. Page delivery to storage took 384 ms. A previous run with
antialiasing off split one page into 352 packets when recently busy
cells lost their grouping. The host now groups those cells separately
and charges the resulting packets against their existing allowance.

Before the final adjustment to grouping frequently repainted cells,
both links completed four window switches and all 40 W6 glyph matches
during 60 seconds of continuous repainting. W6 terminal and editor p95
were 539 and 358 ms on medium, 621 and 386 ms on low. Both missed the
350 ms goal. The background window delivered 269,800 and 81,315 bytes/s.
Client RSS stayed flat. Host RSS grew 636 and 288 KiB during these
minutes. The 5 and 15 second blackouts preserved both sessions and their
applications. Load went from 2.53 to 2.88 on medium and 2.97 to 1.64 on
low. **High load** reached 5.13 during the low run.

On private Linux desktops, AbiWord, Chromium, Firefox ESR, the GTK 4
entry fixture, Kate, LibreOffice Writer, Thunar and VS Code returned the
expected ASCII input, mixed Chinese and ASCII paste and Chinese text
commits. All reattached to the same session. Chromium and VS Code used
the launcher's defaults. The browser menus now stay open. VS Code drew
its menu in the main window.

The separate process audit rejected two additional runs when a root
`mount` child of `fusermount3` registered a temporary portal at Firefox
or Chromium startup. The audit rules remain unchanged. One Firefox
refresh comparison also caught a change to the background tab's 16×16
icon while the document pixels matched. After a longer browser startup
wait all ten Firefox windows matched their forced refreshes. Waiting
for a full second of inactivity timed out before sampling Kate.
With the original 240 ms idle check, all ten Kate comparisons matched.

## Raster scrolling in windows-v1 (2026-12-15)

H5s uses the existing DRAW COPY on raster windows and adds palettes
directly to WINDOW_TILE. The host has no application list and needs
no glyph information from the app. Only exact matches of canonical rows
are copied. The tile encoder compares the palette against the ordinary
raw or LZ4 bytes for both replacement and XOR. Each message still
participates in the window's lane ordering, pacing and recovery.

### Measurement method

The Lead used Linux x86-64 release builds and isolated Wayland desktops
under the test account. The baseline was `8a49f90`. A headless desktop
client connected through the local stdio bridge with both screen lanes.
Each observation counts all received RDH1 bytes between a key or wheel
event and the settled image. It includes intermediate repaints and any
concurrent shell traffic. It excludes SSH and TCP overhead.

- Xfce Terminal was maximized at 1920×1080 with `less` displaying the host's
  `daemon.rs`. Each of 20 presses of j advanced one line.
- Kate opened a private copy of the same file. Firefox ESR opened a
  local HTML document containing numbered lines of that source. Each
  received ten wheel notches (120 units) and used an 800×600 content area.
- On the terminal, compare the window's content before and after each
  step against the baseline. In the other apps the private path and UI
  state vary across launches. Compare the result of each incremental
  update against an explicit full refresh of the same window. Refresh
  traffic is outside the measured interval.

### Local results

| Workload | Steps | Mean bytes before | Mean after | p95 before | p95 after |
| --- | ---: | ---: | ---: | ---: | ---: |
| Xfce Terminal, medium | 20 | 85,589 | 1,279 | 89,923 | 2,408 |
| Xfce Terminal, low | 20 | 76,360 | 1,230 | 79,746 | 2,364 |
| Kate, medium | 10 | 31,621 | 2,320 | 37,793 | 3,318 |
| Firefox, medium | 10 | 55,155 | 9,548 | 62,244 | 17,080 |

The terminal matched all 42 baseline images, including the first frame
on each profile. Kate and Firefox matched all 20 full refreshes.

In separate checks with the same binaries, VS Code 1.150.0, Chromium
and LibreOffice Writer returned the expected text after typing, pasting
and committing Chinese text through the client's control channel. VS Code
and Chromium used `--ozone-platform=wayland`. AbiWord still returned
empty clipboard text, as it did before the change. All four reattached
to their original sessions.

These are short samples. The p95 is nearest rank, which is the maximum
for ten steps. **High load** affected the baseline (one-minute load above
four). The final local run started at 3.35 and ended at 2.82. These byte
counts include concurrent activity, so small differences across runs are
expected.

### Weak-link W3

The standard `clients/desktop/tests/experience.py` W3 workload ran over
local SSH and the shared link simulator with one seed, antialiasing off
and the release Linux binaries. Both links had 300 ms RTT and 30 ms
jitter per direction. Simulated segment loss was 1% for slow-128 and
0.5% for vps-300. Each step ends when the captured desktop above the
taskbar matches its local reference. This includes snapshot overhead.
All 60 steps matched. One-minute load was 2.82 to 2.78 for slow-128
and 2.74 to 2.65 for vps-300.

| Link and profile | Action | Steps | p95 bytes | Median ms | p95 ms | Target ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 128 KB/s, low | Line | 20 | 1,850 | 358 | 404 | 400 |
| 1 MB/s, medium | Line | 20 | 1,886 | 371 | 430 | 350 |
| 128 KB/s, low | Page | 10 | 45,918 | 959 | 1,615 | 1,300 |
| 1 MB/s, medium | Page | 10 | 46,571 | 931 | 1,595 | 500 |

The line byte goal passed. Both latency goals remain open on each link.
The detector searches vertical shifts up to 256 pixels, so a full page
typically requires fresh tiles. Each link has a different client profile
and one short run. Use these as individual observations.

The figures below the next heading are historical. The November lab's
`v1` column models independent LZ4 cells before H5s. Its `v2` column still
describes the Python prototype. The first round of 2026-10-26 led to RGB565
and the idea of a copy for scrolls.

## windows-v2 lab (2026-11-14)

The user asked for a new codec, free of compatibility. This lab compares
today's codec with candidates on what real apps draw, and its reference
encoder is the design's.

### Method

- **Corpus** (`server/tools/codec_lab/capture.py`): real apps in a private
  Xvfb at 1920x1080, with the host's fontconfig (RMDE Mono,
  antialiasing off, full hinting), the RMDE theme and GTK settings, driven
  by xdotool. Each scenario is one maximized window (under xfwm4, whose
  24-pixel title bar is in the frames) and a list of **settled** frames:
  the screen once it stops changing after each key or wheel notch. Frames
  are rounded to RGB565 as the host's capture does. The `-aa` scenarios
  have text smoothing on, as the high profile.
- **Candidates** (`lab.py`): each sends the first frame whole, to a grey
  window, and then every change. Bytes include a 16-byte RDH1 header per
  message; SCENE, SSH and TCP are left out for all alike.
  - **v1** is today's codec on RGB565: a message per changed 64x32 cell,
    33 bytes of headers, LZ4, the smaller of XOR and replacement. (C
    liblz4 here; the host's `lz4_flex` differs by a few bytes.)
  - **cells, one zstd stream** is the least redesign: v1's cells, packed
    through a palette, one message per update, one zstd stream, after
    v2's scroll detection.
  - **v2** is `codec2.py`, the reference encoder: real bytes, zstd level 3
    with long-distance matching and an 8 MiB window, UPDATEs of at most
    64 KiB before compression. **Every update is decoded again and
    compared with the frame**, pixel for pixel; with photos on, every
    pixel outside the PHOTO rectangles. A rectangle goes as a PHOTO only
    if it has more than 96 colours and under a quarter of it is flat
    ground, so the editor's scenarios have none; PHOTOs are at most 512
    by 128 pixels.
- **Not measured:** CPU time (the encoder is Python); windows with alpha;
  what a live session sends between settled frames (animations, partial
  repaints), which both codecs would pay for; built-in apps, whose
  commands are already small. The apps ran on X11 here and run on Wayland
  under the host.

| Scenario | Steps | What happens |
| --- | ---: | --- |
| terminal | 123 | xfce4-terminal: typing two commands a key at a time, their output, 12 one-line scrolls, `less` (15 lines, 6 pages down, 3 back), `nano` (typing, 4 pages), `clear`, `seq 1 300`, `cat` |
| flood | 31 | The terminal fed base64 of random bytes, a frame every 100 ms |
| editor | 85 | Kate with two Rust files: 12 wheel notches, a new line, typing 50 characters, 6 pages, 8 caret moves, 6 tab switches, undo |
| files | 10 | Thunar on icon folders: two folders opened and left, 12 wheel notches |
| browser | 51 | Firefox: a long page of text with a photograph, and a dashboard with a table, a gradient and two photographs; 29 wheel notches, 5 pages, 7 tab switches, the find bar |
| photo | 3 | Three photographs, each filling the window, then the first again |

### Results

Bytes for each whole scenario:

| Scenario | v1 | cells, one zstd stream | v2 | v2, photos at quality 60 | v1 / v2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| terminal | 7,204,288 | 315,411 | 108,453 | | 66 |
| terminal-aa | 9,898,423 | 970,664 | 115,264 | | 86 |
| flood | 10,770,476 | 1,561,580 | 187,741 | | 57 |
| editor | 2,526,118 | 255,170 | 147,024 | | 17 |
| editor-aa | 3,257,908 | 448,272 | 246,736 | | 13 |
| files | 1,465,860 | 57,051 | 38,533 | | 38 |
| browser | 16,385,094 | 1,284,511 | 1,082,311 | 421,229 | 15, or 39 with photos |
| browser-aa | 19,144,279 | 2,254,198 | 1,175,108 | 512,714 | 16, or 37 with photos |
| photo | 4,842,731 | 1,821,761 | 1,396,274 | 612,806 | 3.5, or 8 with photos |

Mean bytes for one step:

| Step | v1 | v2 |
| --- | ---: | ---: |
| Terminal: a key's echo | 617 | 75 |
| Terminal: scroll one line | 145,777 | 166 |
| Terminal: a page of command output | 170,927 | 3,884 |
| Terminal: a page down in `less` or `nano` | 138,479 | 6,470 |
| Terminal: a page back in `less` (seen before) | 121,154 | 527 |
| Terminal: leaving `less` or `nano` (the old screen returns) | 245,458 | 1,232 |
| Terminal flooded: a frame | 345,361 | 5,998 |
| Editor: a typed character | 1,381 | 134 |
| Editor: one wheel notch (three lines) | 61,666 | 764 |
| Editor: a page down | 92,644 | 6,589 |
| Editor: switch tab | 130,056 | 4,956 |
| Editor: first paint | 181,058 | 33,237 |
| Files: open a folder | 93,574 | 6,938 |
| Files: one wheel notch | 187,772 | 1,706 |
| Browser: one wheel notch | 374,752 | 2,556 |
| Browser: a page down | 219,788 | 5,485 |
| Browser: switch tab (photographs) | 530,370 | 64,667; 22,991 with photos at quality 60 |
| Browser: first paint (a photograph) | 878,492 | 531,000; 161,546 at quality 60; 114,087 at quality 50 and half size |

The [target for a one-line scroll](guide.md#goal) is under 5 KB.

### What each part is worth

Totals again, with one part of v2 taken away or changed (`lab.py --all`):

| Variant | terminal | terminal-aa | editor | editor-aa | browser |
| --- | ---: | ---: | ---: | ---: | ---: |
| v2 | 108,453 | 115,264 | 147,024 | 246,736 | 1,082,311 |
| without shapes | 329,282 | 1,631,475 | 257,922 | 687,467 | 1,293,069 |
| without shapes that have their own colours | 109,540 | 1,631,504 | 142,062 | 687,696 | 1,082,688 |
| without the stream | 340,780 | 297,649 | 897,833 | 1,106,663 | 4,946,864 |
| deflate (32 KiB window) for zstd | 116,489 | 123,474 | 254,483 | 362,162 | 2,672,529 |
| zstd level 1 | 115,908 | 127,226 | 160,443 | 279,505 | 1,178,132 |
| zstd level 1, 1 MiB window | 115,908 | 127,215 | 160,439 | 279,503 | 1,555,335 |

Tried and dropped:

- **A context model.** An adaptive arithmetic coder that predicts each
  pixel from the equalities of twelve neighbours, estimated from exact
  counts, needed 20,589 bytes for the page of terminal output that packed
  cells in a zstd stream sent in 20,683 (an earlier capture of the same
  scenario). No gain for far more CPU, and no memory of a page seen
  before.
- **Predicting photograph pixels** from their neighbours before zstd: 15
  to 20% smaller on two photographs, 12% larger on the third.
- **Long-distance matching** is kept: without it the photograph shown
  again costs about 400 KB instead of almost nothing, because zstd's
  ordinary tables have forgotten data 4 MB back.

- **`ruzstd` in the viewer.** Version 0.8.3 releases decoded bytes only
  beyond its window while a frame is open, and a lane's frame stays open.
  libzstd through the `zstd` crate decoded the reference encoder's stream
  piece by piece in a Rust check (`tmp/codec-lab/zstd-check/`), and
  cross-built for Windows.

Photographs, one 1920x1080 frame each (bytes, and PSNR against the RGB565
frame):

| | Exact, zstd | JPEG q60 4:4:4 | JPEG q60 4:2:0 | WebP q60 | JPEG q60 at half size |
| --- | ---: | ---: | ---: | ---: | ---: |
| Orchard | 539 K | 131 K, 37.3 dB | 101 K, 36.5 dB | 50 K, 37.7 dB | 30 K, 27.9 dB |
| Tree | 762 K | 181 K, 34.8 dB | 142 K, 33.8 dB | 89 K, 35.4 dB | 43 K, 26.0 dB |
| Wallpaper | 524 K | 90 K, 39.7 dB | 65 K, 39.0 dB | 20 K, 40.8 dB | 20 K, 28.9 dB |

### Findings

1. **A desktop is flat ground and small shapes that come back.** Shapes
   are worth 3 times on plain text and 14 times on smoothed text, on top
   of everything else. No font and no help from apps is needed: the same
   code found Kate's glyphs (Qt), Firefox's and Thunar's icons.
2. **Smoothed text stops being expensive.** In v1 it costs 37% more than
   plain text (terminal); in v2, 6%. Smoothing is off below the high
   profile only because of bytes, so that default can be revisited.
3. **A scroll is a copy**: 166 bytes for a terminal line, 764 for three
   lines in an editor with its exposed strip.
4. **The stream is worth about 3 to 6 times,** and it must remember megabytes:
   deflate's 32 KiB loses most of it on tab switches. With it, the bytes
   of operations for a page seen before match as one long run, so going
   back costs a few hundred bytes without any cache in the protocol.
5. **Photographs need PHOTO.** Exact, they are half a megabyte a screen in
   any lossless form tried. JPEG at quality 60 is a quarter of that, and
   WebP half of JPEG.
6. **RGB332 has no place left.** C16 measured v1's 16-bit colour at 7 to
   10% more bytes than its 256 colours; v2's 16-bit sessions are 13 to 86
   times smaller than v1's, photographs aside.
7. **What v2 doesn't fix:** dense, many-coloured, non-repeating content.
   Kate's minimap (tiny text in a hundred colours) costs 20 KB when a
   line is inserted above it, and an exact photograph stays large.

### Run it

```sh
make fonts                                   # once: the corpus uses build/fonts
server/tools/codec_lab/capture.py            # all scenarios; add --aa for smoothed text
server/tools/codec_lab/lab.py                # the four main candidates
server/tools/codec_lab/lab.py --all terminal editor
server/tools/codec_lab/codec2.py             # the reference codec's self-check
```

The corpus and the tables go to the ignored `tmp/codec-lab/`. The tools
need numpy, OpenCV, Pillow and zstandard for Python, liblz4, and the apps
named above.

## Earlier measurements (2026-10-26)

These were the first measurements; codec work then waited for the
end-to-end baseline (R3, R4).

## Method

The Lead wrote the test content: pages rendered by headless Firefox at 1920x1080,
plus a wallpaper photo.

- **App**: a web-app UI with a gradient header, cards, code, a table, a
  photo and a gradient bar.
- **Terminal**: dark monospace text in a few colours.
- **Document**: three columns of serif text.
- **Photo**: `xfce-blue.jpg`, scaled.
- **Deltas** of the app page: one character typed in a text field, and the
  main area scrolled by 48 px.

Each frame is split into the protocol's 64x32 cells, then compressed with
the system liblz4 and libzstd. Whole-frame WebP shows what a mature codec
reaches. The scratch lab is `tmp/codec-lab/` (ignored). The codec job will
make it reproducible.

## Full frame, bytes

| Content | Today: RGB332, LZ4 per cell | RGB888, LZ4 per cell | RGB888, LZ4 stream | RGB888, zstd-3 stream | WebP lossless | WebP q80 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| App | 119 K | 527 K | 502 K | 301 K | 169 K | 76 K |
| Terminal | 146 K | 339 K | 323 K | 85 K | 45 K | 148 K |
| Document | 259 K | 668 K | 575 K | 150 K | 62 K | 242 K |
| Photo | 172 K | 1,928 K | 1,866 K | 945 K | 464 K | 11 K |

"Stream" keeps one compressor context across all cells of the frame.

Quality, PSNR against the source:

| Content | RGB332 | RGB565 | WebP q80 |
| --- | ---: | ---: | ---: |
| App | 26.0 dB | 38.9 dB | 40.1 dB |
| Terminal | 21.0 dB | 39.7 dB | 34.8 dB |
| Document | 31.4 dB | 50.0 dB | 43.0 dB |
| Photo | 22.0 dB | 39.6 dB | 47.5 dB |

Seen at 2x zoom, RGB332 turns the gradient bar into seven hard bands and the
terminal's purple background into brown. RGB565 can't be told from the
source at that zoom.

## Deltas

- **Typing one character:** one cell changes. XOR plus LZ4 sends 68 bytes
  in RGB332 and 131 in RGB888. XOR works well here.
- **48 px scroll:** 707 of 1,020 cells change. XOR plus LZ4 sends 181 KB;
  plain replacement would send 104 KB. The server always uses XOR when a base
  exists (`server/session/windows.py:133`). XOR between shifted content is
  noise, so it is worse than no delta. A copy primitive would send only the
  newly exposed strip.

## Speed

On this x86 machine, per cell: LZ4 2.7 GB/s, LZ4 stream 0.5–2 GB/s,
zstd levels 1 and 3 about 0.5 GB/s. Clients only decode, which is cheaper
still. A small ARM host would be about 20–40 times slower.

## Lossy: how big a unit, and repaint storms

Bytes for the same region, encoded per unit:

| Region | Codec | 64x32 cells | 128x128 tiles | 256x256 tiles | Whole region |
| --- | --- | ---: | ---: | ---: | ---: |
| Wallpaper, 1024x512 | WebP q60 | 21,986 | 5,044 | 3,114 | 2,542 |
| Wallpaper, 1024x512 | JPEG q75 | 171,518 | 30,867 | 15,770 | 11,346 |
| Photo in the app page, 520x324 | WebP q60 | 9,206 | 2,854 | 2,082 | 1,592 |
| Random noise, 1280x720 | WebP q60 | 820,784 | 801,000 | 798,642 | 797,202 |

Per-cell lossy costs 8–11 times as much as larger rectangles. Noise, the
worst case for a window that repaints fully, costs about 800 KB per frame
even with lossy encoding, so about one frame per second at 1 MB/s. At a
quarter of the resolution (320x180, WebP q40) a frame costs 3.9 KB.

## Text antialiasing off

The same pages rendered with fontconfig set to antialiasing off and full
hinting (DejaVu fonts):

| Page | Antialiasing | RGB332, LZ4 per cell (today) | RGB332, zstd stream | RGB888, zstd stream |
| --- | --- | ---: | ---: | ---: |
| App | on / off | 118,724 / 102,236 | 55,755 / 39,457 | 300,856 / 236,507 |
| Terminal | on / off | 146,149 / 116,587 | 38,581 / 31,871 | 84,558 / 61,079 |
| Document | on / off | 258,772 / 221,667 | 94,906 / 68,641 | 149,880 / 122,121 |

Turning antialiasing off saves 15–30%. Typing one character drops from 68 to
45 bytes. The terminal page goes from 1,219 distinct colours to 6, and the
document from 222 to 2. The text stays crisp and readable, like Windows
without ClearType. It is a desktop setting, not a per-connection one,
because apps read it when they start.

## Scroll detection (prototype)

The prototype finds copies without help from apps, from pixels alone:

- For each 64 px column band, it hashes every row of the old and new
  frames.
- It votes for the vertical shift that matches the most non-uniform rows.
- Runs of 8 or more matching rows become COPY rectangles, and adjacent
  bands with the same run merge.
- It applies the copies to the old frame, then sends only the cells that
  still differ, as XOR or replacement, whichever is smaller.
- A wrong guess costs bytes, never correctness, because the residual cells
  repair it.

| Case (RGB332) | Today: XOR + LZ4 + headers | With COPY, LZ4 | With COPY, zstd stream |
| --- | ---: | ---: | ---: |
| App, main area scrolled 48 px | 204,850 B (707 cells) | 1,626 B (3 copies, 5 cells) | 877 B |
| Same, antialiasing off | 175,851 B | 653 B | 287 B |
| Terminal scrolled one line (20 px lines) | 116,322 B (203 cells) | 3,977 B (10 copies, 12 cells) | 2,188 B |
| Same, antialiasing off | 76,280 B | 3,392 B | 1,269 B |
| Typing one character (no copy) | 101 B | 101 B | 57 B |

With fractional line heights (19.5 px, a browser artifact) shifted glyphs
don't match exactly, and the gain drops to 2–4 times. Real terminals and
editors use whole-pixel lines.

**Header overhead:** today each 64x32 cell carries 33 bytes of headers (16
for the frame, 17 for the descriptor). A full 1920x1080 frame is 1,020
cells, so 33,660 B of headers on top of 118,724 B of payload. Codec v2
should batch cells into one message inside the zstd stream, where repeated
descriptors compress to almost nothing.

## Client decoders in pure Rust

To stay a single binary with no C libraries, the client decodes with
pure-Rust crates. Measured here on the app frame (release build, x86):

| Decoder | Input | Time per 1920x1080 frame |
| --- | --- | ---: |
| `ruzstd` 0.8 | 55,755 B zstd-3 stream, RGB332 cells | 7.0 ms (297 MB/s out) |
| C libzstd, for comparison | same | 0.31 ms |
| `image-webp` 0.2, lossy | 9,164 B WebP q60 photo | 13.0 ms |

`ruzstd` is about 20 times slower than C, but a 1 MB/s link delivers a full
frame every 56 ms or so, so decoding stays far below the link. RGB888
frames (three times the bytes) take about 21 ms. The host encodes with the
C libraries, linked statically.

## Findings

1. **RGB332 bands gradients and shifts colours** (21–31 dB), but text stays
   readable. The user accepts that (decision below), so RGB332 remains the
   cheap mode. Full colour is used when the link allows.
2. **The biggest waste is compression scope, not pixel depth.** Independent
   2–6 KB cells can't reuse repeated glyphs. One zstd context per attachment
   makes 24-bit colour cost:
   - about what 8-bit costs today for text (terminal 85 K against 146 K;
     document 150 K against 259 K);
   - 2.5 times as much for the app page.

   LZ4's 64 KB window is too small for this. The protocol already decodes
   every message in order, so a stream context fits it. The context resets
   on each attachment.
3. **Photos need a lossy path.** WebP q80 gives 11 KB at 47 dB, against
   172 KB at 22 dB for RGB332.
4. **Scrolling needs a copy primitive.** At least, send the smaller of XOR
   and replacement for each cell.
5. **Credit caps throughput at credit / RTT.** The default credit of 32 KiB
   allows 320 KB/s at 100 ms RTT, 107 KB/s at 300 ms and 53 KB/s at 600 ms,
   whatever the link speed. Credit should scale with bandwidth times RTT.

6. **Tiles are the right unit for bookkeeping, not for every encoding.**
   Damage tracking, XOR bases, caches, priorities, bounded memory and
   hide/reveal all work well on 64x32 cells. Compression should span cells
   (finding 2). Lossy encoding should cover merged rectangles of 128x128 or
   more. Scrolls need COPY, which a grid can't express.
7. **A repaint storm must be classified, not just paced.** A window that
   changes most of its cells at a high rate gets lossy, downscaled frames at
   a capped rate and a bounded share of the link. The interactive windows
   keep their latency. An exact refresh follows when it calms down.

Whole-screen video codecs (as in Parsec or Moonlight) handle motion well. At
1 MB/s they blur text, they add encoder latency, and a Pi Zero can't run
them, so they are the wrong default for programmers. RDP's modern design is
the same hybrid proposed here: exact text and UI, with lossy coding only
where things move. An H.264 path for storm windows on VPS hosts is a
possible later option.

## Proposal: codec v2 (2026-10-26; superseded by windows-v2)

- Selectable depth: RGB332 on slow links (the default), RGB565 or RGB888
  when the link allows, each with an optional A8 channel and still with XOR
  deltas.
- One zstd stream per attachment and direction (levels 1–3), flushed per
  message. The client decodes with a pure-Rust zstd decoder, so it stays
  one binary.
- For each cell, send the smaller of XOR and replacement.
- Batch cells into one message per window update, inside the stream.
- A window-local COPY for scrolls, detected from row hashes as above, and a lossy encoding for photo-like
  regions (merged rectangles, not cells) that a lossless refresh replaces
  when idle.
- Storm windows: lossy, downscaled, a capped frame rate and a bounded share
  of the link.
- Credit sized from the measured RTT, up to about 1 MiB.

**Targets (user decision, 2026-10-26).** The common host is an x86 VPS. A
Pi Zero-class host must still work. So codec v2 is flexible:

- The client decodes every encoding.
- The host chooses per attachment, from its CPU budget and the measured link:
  - a VPS uses zstd streams and lossy photo cells;
  - a Pi Zero uses cheap modes such as LZ4 and no lossy encoding.
- Negotiation carries the client's list of supported encodings; the host
  picks.

**Colour (user decision, 2026-10-26).** Colours need not be correct, but text
must stay readable. RGB332 is therefore acceptable as the default on slow
links. Blurring transforms (JPEG, WebP) never touch text, because they make
it unreadable at low quality. With one zstd stream, RGB332 frames shrink 2–4
times against today, with no change in quality: app 56 K, terminal 39 K,
document 95 K and photo 72 K, against 119 K, 146 K, 259 K and 172 K.

**Lossy (user decision, 2026-10-26).** Lossy encoding is acceptable. The
host uses it where it saves most: photo-like cells, and any content on slow
links. It then sends a lossless refresh once a cell is idle, so text and UI
end up exact. A lossy cell is never an XOR base; the refresh replaces it.
