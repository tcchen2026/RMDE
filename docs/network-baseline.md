# Network baseline — 2026-10-27

Historical measurements. Paths to logs and raw data refer to local test
artifacts outside the source distribution. Commit IDs refer to the original
development history.

Measured in the development workspace with the static x86_64 Rust host and headless
Rust client over SSH to bear (UID 1001): windows-v1/RGB332, 1920×1080,
10 MB/s host ceiling, gtk-eight, two xfce4-terminal windows and storm.
The results (`../server/results/netsim/r4-baseline/`) contain 160 workload
records across all eight netsim profiles, seeds 1 and 2, with W1–W3 tested
with text antialiasing off and on. This is a baseline with the gaps below.

The interrupted harness produced 93 records. The resumed harness produced
67: LAN run 2 AA-off W3/W5/W6/W7 and AA-on W1–W3; all run-2 workloads for
Wi-Fi, vps-100, vps-300, slow-300, slow-128 and satellite. Both weak runs
are original. Resume metadata, references and proxy counters are under
`resume-ujg4m4w7/`; workload JSON remains in each profile's run directory.
Both environment files record identical host, client and scroll-source
hashes. The offline audit (`../server/results/netsim/r4-baseline/audit.json`)
verifies that all 298 original evidence files, including the 93 records,
are unchanged and derives RSS from the complete raw intervals.

The table covers the [performance targets](guide.md#goal), with
antialiasing off. Latencies are pooled nearest-rank p95 from two runs:
40 samples per typing target or line scroll, 20 per page scroll. W1/W6 use
the slower p95 of terminal A and Notes; attach uses the slower of two
attempts. Timing cells show **measurement / limit**, in milliseconds.
Bytes are downstream RDH1 bytes, excluding SSH overhead. RSS pairs are
host/client maximum increases across the two 60-second runs.

| Workload | Target | vps-100: 100 ms, 1 MB/s | vps-300: 300 ms, 1 MB/s | slow-128: 300 ms, 128 KB/s |
| --- | --- | --- | --- | --- |
| W1: key to glyph | RTT + 50 ms | **FAIL** 199 / 150 | **FAIL** 437 / 350 | **FAIL** 418 / 350 |
| W2: typing beside output | RTT + 50 ms | **FAIL** 239 / 150 | **FAIL** 796 / 350 | **FAIL** 1,019 / 350 |
| W3: one-line scroll | RTT + 50 ms at 1 MB/s; +100 ms at 128 KB/s | **FAIL** 383 / 150 | **FAIL** 984 / 350 | **FAIL** 1,374 / 400 |
| W3: line-scroll bytes, p95 | Under 5 KB at 1 MB/s | **FAIL** 61,661 B | **FAIL** 61,661 B | 61,661 B; no byte target |
| W3: full-screen page scroll | RTT + 200 ms at 1 MB/s; +1 s at 128 KB/s | **FAIL** 450 / 300 | **FAIL** 1,447 / 500 | **FAIL** 2,107 / 1,300 |
| W4: all visible windows drawn | RTT + 1.5 s at 1 MB/s; +5 s at 128 KB/s | **PASS** 1,436 / 1,600 | **FAIL** 3,466 / 1,800 | **PASS** 4,073 / 5,300 |
| W6: typing beside storm | Other windows keep the typing target | **FAIL** 684 / 150 | **FAIL** 1,149 / 350 | **FAIL** 1,380 / 350 |
| W6: storm continues updating | Reduced update rate | **PASS** 0.191–0.194 frame equivalents/s | **PASS** 0.0689–0.0699 frame equivalents/s | **PASS** 0.0439–0.0455 frame equivalents/s |
| W6: resources | Bounded resources; R4 also requires flat RSS for 60 s | **FAIL** RSS flatness: +512/+2,688 KiB | **FAIL** RSS flatness: +384/+3,072 KiB | **FAIL** RSS flatness: +256/+4,480 KiB |
| W7: five-second blackout | Session survives | **PASS** 2/2 | **PASS** 2/2 | **PASS** 2/2 |

- The observer includes PNG generation, transfer and decoding: snapshot work per step has a median of 36 ms in W1 and 488 ms in W6. Latencies are conservative snapshot-observed bounds; client CPU includes this work. GPU scanout was not measured.
- W4 starts at client launch, including SSH setup, and draws four mostly cleared windows (about 71 KB). It does not establish attach time for a populated editor desktop.
- A line scroll costs about 59.0 KB median with AA off and 67.6 KB with AA on, about 15% more. No codec or protocol behaviour was changed for this baseline.
- Across all profiles, storm delivered 0.015–1.840 full-window equivalents/s, computed from tile area rather than coherent source frames. Host CPU averaged 1.46–6.41% of one core; client CPU 20.67–29.75%. Queue and unapplied-byte peaks stayed at or below 64 KiB.
- Raw 60-second samples show host RSS increases of 0–512 KiB and client increases of 1,408–4,480 KiB; peaks were 24.35/51.81 MiB. Client RSS was flat in every final 30 seconds; some host runs still added up to 256 KiB then. This fails R4's flatness check without establishing a leak; original `resources` summaries cover only the last 50 seconds, so use `audit.json` for comparisons.
- All 16 five-second blackouts resumed, 5.04–5.73 s after blackout start. During all 16 fifteen-second blackouts the host detached at 10.21–10.62 s and the client closed at 15.07–17.87 s; desktop identity and app PIDs survived all 32 cases.
- Two-run AA-off quiet-typing medians differ by at most 15.2%; storm rates by at most 10.9%. Loss-sensitive tails vary: slow-128 terminal typing p95 was 402/927 ms, and satellite line-scroll p95 794/1,899 ms. vps-300 page-scroll medians differ by 50.5%; two seeds do not establish precise tail estimates.
- Original W5 has 14 pixel-reference timeouts in six records; Wi-Fi replay confirmed a one-level blue difference in a GTK decoration against a reference from another desktop. Resumed W5 uses references from the current desktop and matched 28/28 switches. Its single-run p95 is 393/977/925 ms for vps-100/vps-300/slow-128; no complete two-run W5 comparison is claimed.
- Wi-Fi run 2 AA-on W2 timed out on its first glyph after 25 s; the other 19 characters were not attempted. Its cause remains unresolved. Overall, 3,550 of 3,565 attempted pixel observations matched; 15 timed out and 19 planned observations are absent. All 16 cold attaches completed.
- This covers real Wayland apps and a headless client on local x86_64 with simulated links. Storm scrolling, GUI scanout, hardware ARM performance and real WAN behaviour remain unvalidated. Bear's absent original config was restored and its usual demo restarted; no additional bear runs were made for this report.

## HP: rectangle observer and the first adaptive estimator

The observer baseline (`../server/results/netsim/hp-observer-baseline/`)
keeps R4's fixed pacing but timestamps matching pixels in canonical client
storage, without PNG requests during typing. The HP matrix (`../server/results/netsim/hp-after/`)
uses that same observer and adds pacing-v1. Both use the four profiles below,
two seeds, W1/W2/W4/W6 with AA off, and W1/W2 with AA on. Timing remains
pooled nearest-rank p95, taking the slower typing target for W1/W6; W4 is
the slower attach. This measures storage delivery, not display scanout.

The baseline has 45 of 48 records: slow-128 run 2's W6 warm-up timed out,
and its AA-on W1/W2 were not attempted. HP has all 48 records, with four
W6 failures (both seeds on each slow link). Matrix exit 0 means the harness
finished recording outcomes; it does not mean every workload passed.
The retained groups contain 1,180 baseline and 1,120 HP typing samples,
all matched. Each failed HP W6 has no completed typing group; those absent
observations are not counted as passes.

| AA-off workload | Profile | Observer baseline (ms) | HP (ms) | HP limit (ms) | HP outcome |
| --- | --- | ---: | ---: | ---: | --- |
| W1 | vps-100 | 137 | 125 | 150 | Pass |
| W1 | vps-300 | 357 | 361 | 350 | Miss by 11 |
| W1 | slow-300 | 604 | 356 | 350 | Miss by 6 |
| W1 | slow-128 | 399 | 369 | 350 | Miss by 19 |
| W2 | vps-100 | 140 | 172 | 250 | Pass |
| W2 | vps-300 | 792 | 662 | 450 | Miss by 212 |
| W2 | slow-300 | 916 | 891 | 450 | Miss by 441 |
| W2 | slow-128 | 884 | 869 | 450 | Miss by 419 |
| W4 | vps-100 | 1,441 | 1,656 | 1,600 | Miss by 56 |
| W4 | vps-300 | 3,480 | 3,682 | 1,800 | Miss by 1,882 |
| W4 | slow-300 | 3,857 | 4,217 | 3,300 | Miss by 917 |
| W4 | slow-128 | 4,122 | 4,357 | 5,300 | Pass |
| W6 | vps-100 | 274 | 2,708 | 250 | Miss by 2,458 |
| W6 | vps-300 | 968 | 2,974 | 450 | Miss by 2,524 |
| W6 | slow-300 | 1,070 | Failed both runs | 450 | Viewer detached |
| W6 | slow-128 | 1,140 (one run) | Failed both runs | 450 | Focus step failed |

HP's W2/W6 allowance is RTT + 150 ms, as its job specifies; the earlier
R4 table uses the guide's stricter typing allowance. AA-on W1 baseline →
HP is 136 → 129, 376 → 363, 386 → 363 and 376 → 364 ms in profile order.
AA-on W2 is 143 → 165, 778 → 859, 897 → 909 and 862 → 968 ms. Only
vps-100 meets these HP typing limits with AA on; the slow-128 baseline
AA-on figures have one seed.

| Storm profile | Observer baseline (B/s) | HP (B/s) | HP throughput target |
| --- | ---: | ---: | --- |
| vps-100 | 374,179–375,632 | 995,960–996,062 | No minimum specified |
| vps-300 | 132,305–137,340 | 997,268–1,000,649 | Pass: at least 800,000 |
| slow-300 | 99,805–102,443 | No completed interval | Fail: at least 200,000 |
| slow-128 | 86,179 (one run) | No completed interval | No minimum specified |

The 1 MB/s storm links fill, but their queues grow. HP's sampled rate is
6.94–10 MB/s, with up to 2,792,102 bytes sampled in flight and a lifetime
peak of 2,798,722 bytes. The vps-100 minimum RTT rises from 102 to 1,886 ms;
vps-300 rises from 286 to 1,614 ms. In the old estimator, APPLIED bunches
can create high rate samples, and after ten seconds queued RTTs replace
the path minimum. A 0.75 backoff from that inflated estimate still
overruns the link. This is a source-based explanation; HP did not record
individual ACK arrival times. HP2 adds that trace and replaces the sampler.

Both slow-300 W6 failures report `not attached`, at 37.3/37.1 s with
8.23/8.10 MB received. Slow-128 reports `title click did not focus A`, at
34.7/28.3 s with 5.52/3.55 MB. Their streams end in partial frames.
The queue growth is consistent with the host's ten-second APPLIED timeout;
the retained host log now confirms `apply_timeout` in all four failed
desktops. The last sixteen fixture desktops in that log match the matrix's
profile/AA order and contain exactly these four timeouts. Evidence:
`tmp/hp-retained-apps.log`, mapped in `tmp/hp-detach-audit.json`.

Quiet typing on the 300 ms profiles misses by 6–19 ms, consistent with
the profile jitter and up to a 40 ms active media wait; there is no
per-input host trace to separate those costs. W2 remains 212–441 ms over
target, with no retained flow telemetry for those intervals to separate
encoding, scheduling and link-queue costs. W4 also regresses:
WELCOME alone takes 2.99–3.21 s on the 300 ms links, already exceeding
vps-300's 1.8 s total target, followed by the small-flight pixel delivery.
Host pacing cannot remove SSH setup time. HP2 measures the effect of
64 KiB initial flight separately from that setup floor.

Aggregation: `python3 -B tmp/hp-compare.py`, producing
`tmp/hp-comparison.json`. The existing detached HP postchecks finished:
`make e2e` passed 8 checks and `make gui-test` passed 14, both exit 0.
Their logs are `tmp/hp-e2e.log` and `tmp/hp-gui-test.log`.

The Lead subsequently changed W4's target clock to start at WELCOME.
The table above retains HP's original total-attach measurement; HP2's
comparison uses time after WELCOME and gives the total alongside it.

## HP2: delivery samples, ProbeRTT and ACK aggregation

The sender now snapshots delivered bytes and send/ACK times when each
media frame finishes writing. Rate samples use the longer send or ACK
interval, and intervals shorter than the minimum RTT are discarded.
Initial flight is 64 KiB. ProbeRTT limits flight to 16 KiB after a stale
ten-second minimum, then holds after draining for at least 200 ms and a
fresh round trip. Equal RTT samples cannot indefinitely reset that timer.

The required first vps-300 W6 trace used a separate GNU debug executable
with temporary stderr logging. It completed without a workload error;
its 60.35-second storm interval delivered **138,718 B/s**, with A/Notes
p95 **934/882 ms**. The whole final attachment recorded 1,182 APPLIEDs in
76.95 seconds: median inter-ACK gap **41.84 ms**, p95 **237.94 ms**, maximum
**1,226.90 ms**; 95 gaps were at least 100 ms and 127 below 1 ms. Grouping
ACKs separated by at most 1 ms gives batches up to **8 ACKs / 95,213 B**.
These debug measurements diagnose ACK timing; the release comparisons
are recorded separately below.

Since the trace exceeds the Lead's 100 ms threshold, the sender also adds
the largest recent excess acknowledged above estimated delivery to its
flight limit, over ten rounds. Credit still bounds the result, and
ProbeRTT's 16 KiB cap takes precedence. This follows the
[BBR ACK-aggregation calculation](https://datatracker.ietf.org/doc/html/draft-ietf-ccwg-bbr-06#section-5.5.9).
The extra flight covers bytes whose ACKs were held back; its memory and
queue allowance is measured, rather than fixed at a larger initial credit.

Synthetic results use a serialized 1 MB/s link, 40 ms media passes, and
complete ACK withholding between the indicated batch boundaries. They
measure the final ten seconds after sixty seconds of convergence:

| Base RTT / ACK batch | Rate estimate (B/s) | Delivered (B/s) | Peak flight (B) | Extra ACK allowance (B) |
| --- | ---: | ---: | ---: | ---: |
| 100 / 40 ms | 1,011,200 | 973,619 | 196,608 | 41,472 |
| 100 / 200 ms | 1,003,520 | 962,355 | 387,072 | 200,704 |
| 300 / 40 ms | 1,003,520–1,004,800 | 928,768 | 432,128 | 41,728 |
| 300 / 200 ms | 1,003,520 | 899,072 | 598,016 | 200,704 |

Without the allowance, the 100/200 ms case delivered 77,210 B/s. A
sampler-only test drives a busy link independently of its ACK clock and
passes the 0.8–1.25× estimate bound in all four cases. The controller
checks separately bound the extra flight, its ten-round expiry, credit,
ProbeRTT precedence, startup, and recovery after a link-speed change.
All 28 library tests pass (`tmp/hp2-aggregation-unit.log`).

Trace artifacts: capture and workload (`../server/results/netsim/hp2-ack-trace/`),
`daemon.log` in that directory, and `tmp/hp2-ack-summary.json` generated by
`tmp/hp2-analyze-acks.py`. The logging patch was removed after building the
trace executable. No production diagnostic flag was added.

### HP2 release results and the cancelled matrix

The Lead stopped the full matrix on 2026-10-27 to prioritize lanes-v1.
HP2 is reviewed from its tests and the completed four W6 runs (`../server/results/netsim/hp2-w6/`):
one seed per profile, AA off, **160/160 glyph observations matched**,
with no workload failures or viewer detachments. The earlier baseline
and HP columns below pool two seeds where available; HP2 has one and is
not an equally sized comparison. All times are canonical-storage p95,
taking the slower of A and Notes, not display scanout.

| W6 profile | Observer baseline (ms) | HP (ms) | HP2 (ms) | Limit (ms) | HP2 miss (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| vps-100 | 274 | 2,708 | 367 | 250 | 117 |
| vps-300 | 968 | 2,974 | 951 | 450 | 501 |
| slow-300 | 1,070 | Both runs failed | 943 | 450 | 493 |
| slow-128 | 1,140 (one seed) | Both runs failed | 860 | 450 | 410 |

| Storm profile | HP2 (B/s) | Link used | Throughput outcome | Peak lifetime flight (B) |
| --- | ---: | ---: | --- | ---: |
| vps-100 | 926,749 | 92.7% | No minimum specified | 444,140 |
| vps-300 | 470,889 | 47.1% | 329,111 B/s below 800,000 | 694,951 |
| slow-300 | 86,214 | 34.5% | 113,786 B/s below 200,000 | 330,433 |
| slow-128 | 93,890 | 73.4% | No minimum specified | 390,071 |

HP's multi-megabyte queue is gone: the largest lifetime flight here is
694,951 B, against HP's 2,798,722 B. Sampled minimum RTT stays at
101–124 ms on vps-100 and 282–680 ms across the 300 ms profiles;
there is no sustained climb into seconds. The measured cost is lower
storm throughput: vps-300 improves on the observer baseline's
132–137 KB/s, but misses 80% utilization; slow-300 is also below its
100–102 KB/s observer baseline.

The old simulator applies a 600 ms recovery delay to every lost segment
on the 300 ms profiles, holding later bytes of that connection. The
vps-300 attachment recorded 118 downstream and three upstream stalls in
72.8 s. Loss stalls also bunch APPLIEDs and trigger the retained 50 ms
delay backoff; during its steady interval the pacing rate was
341–719 KB/s. These are source and counter evidence for the remaining
latency and throughput misses, not a per-keystroke attribution. T1 will
separate fast retransmit from tail loss, and the lanes probe will measure
the benefit of keeping small echoes off the bulk connection.

Across these four 60-second intervals, host CPU was 1.14–2.35% of one
core and client CPU 0.33–1.04%. Client RSS was flat throughout. Host RSS
grew by 512 KiB on vps-100 (128 KiB in the final 30 s), 128 KiB on
vps-300 (flat in the final 30 s), and zero on both slow links. This does
not establish universal RSS flatness or real-WAN performance.

The partial matrix (`../server/results/netsim/hp2-after/`) retains nine
records, marked `CANCELLED.json`; it is **not a completed matrix**.
Its single AA-off seed gives W1/W2 p95 of 128/437 ms on vps-100 and
360/747 ms on vps-300. W1 misses by 10 ms only on vps-300; W2 misses by
187/297 ms. Jitter/media scheduling can explain the small W1 excess;
W2 still shares the simulator's loss stalls with bulk output, without
an input trace to separate those costs. W4 passes on both: 414/553 ms
after WELCOME, or 1,528/3,568 ms including SSH. Slow-link W1/W2/W4 and
all second seeds are unmeasured. The extra completed vps-100 W6 has
274 ms p95, showing the tail variability even with the same seed.

The workspace checks recorded for this version are **97 host tests
passed, three long churn tests filtered**, including **28 library
tests**, and `make netsim-test`: **12 harness tests plus four echo
profiles passed**. The release host/client and static x86_64/ARMv6
builds passed. The earlier full churn run preceded the final allowance
change. New e2e/GUI postchecks did not run after cancellation; the older
8/14-check passes above belong to HP. T2's matrix and postchecks will
validate the combined change.

Cancellation sent SIGTERM to the wrapper and experience process, which
ran its restoration handler. Bear's saved absent config was restored,
the restarted demo was then stopped as requested, and a process check
found no bear host/fixture, matrix, experience or netsim processes left.
The wrapper's EXIT trap wrote 0 despite cancellation; the harness's
actual 143 exit and explicit cancellation record are authoritative.
Evidence: `tmp/hp2-cancel*.json`, `tmp/hp2-four-summary.json`,
`tmp/hp2-partial-summary.json`, and `tmp/hp2-comparison.json`.

## T2: control and screen lanes after review

The T2 matrix (`../server/results/netsim/t2-after/`) at `fe3cbfc` completed
all **48 records and 1,280/1,280 glyph observations**, with no workload
errors. Weak W6 (`../server/results/netsim/t2-weak/`) also completed,
**40/40 glyphs**, and exercised three screen-lane switches. The intended
traffic split is not reliable yet: the captures show typing updates on
screen and, in several runs, a continuously busy storm stuck on control.
Those routing failures remain unresolved.

The matrix uses HP2's options: four profiles, seeds 1 and 2, W1/W2/W4/W6
with AA off and W1/W2 with AA on. It includes HP2's estimator and T1's
shared-link/fast-retransmit simulator. HP2's four W6s used one seed and
the older loss model; its cancelled matrix has only partial W1/W2/W4
coverage. These are unequal comparisons. Latencies below are pooled
nearest-rank p95, taking the slower A/Notes target for W1 and W6. W4 is
the slower attach after WELCOME. They measure canonical pixels, not
display scanout.

| AA-off profile | W1 / limit (ms) | W2 / limit (ms) | W4 / limit (ms) | W6 / limit (ms) |
| --- | ---: | ---: | ---: | ---: |
| vps-100 | 148 / 150 | 495 / 250 | 374 / 1,600 | 201 / 250 |
| vps-300 | 363 / 350 | 564 / 450 | 499 / 1,800 | 574 / 450 |
| slow-300 | 357 / 350 | 606 / 450 | 615 / 3,300 | 755 / 450 |
| slow-128 | 361 / 350 | 483 / 450 | 715 / 5,300 | 764 / 450 |

W1 passes on vps-100 and misses by **13/7/11 ms** on the other profiles.
W2 misses by **245/114/156/33 ms**. W6 passes on vps-100 and misses by
**124/305/314 ms** on the 300 ms profiles. All W4 targets pass; the slower
total attach times, including SSH, are 1,641/3,664/3,715/3,776 ms.
AA-on W1 p95 is 125/363/370/358 ms (misses 0/13/20/8 ms); AA-on W2 is
457/454/568/576 ms (misses 207/4/118/126 ms).

Against HP2's partial matrix, vps-100 W2 worsened from 437 to 495 ms;
vps-300 improved from 747 to 564 ms. Quiet typing changed by +20/+3 ms,
and attach after WELCOME improved by about 40/55 ms. HP2 did not measure those
workloads on the two slow profiles. The small W1 excesses are compatible
with profile jitter and media scheduling; this run has no per-input host
trace to separate them.

| W6 profile | HP2 p95 (ms), one seed | T2 p95 (ms), two seeds | HP2 storm (B/s) | T2 storm (B/s), seeds 1 / 2 |
| --- | ---: | ---: | ---: | ---: |
| vps-100 | 367 | 201 | 926,749 | 918,763 / 941,677 |
| vps-300 | 951 | 574 | 470,889 | 617,771 / 398,580 |
| slow-300 | 943 | 755 | 86,214 | 214,005 / 213,623 |
| slow-128 | 860 | 764 | 93,890 | 99,572 / 87,593 |

Slow-300 now exceeds its **200,000 B/s** target in both runs. Vps-300
still misses **800,000 B/s** by 182,229 and 401,420 B/s. Its large
between-seed variation also limits conclusions from two runs. T1's
separate vps-300 run kept HP2's binaries but used the new simulator:
681 ms p95 and 465,956 B/s. T2 with that same seed gives 577 ms and
617,771 B/s. Thus the 951-to-574 ms comparison includes both simulator
and lanes changes; it is not a lanes-only improvement.

Storm rates count accepted WINDOW_TILE bytes between two atomic snapshot
sequence maps. Their intervals are 60.98–61.16 seconds; the separate CPU
and RSS sampler covers 60 seconds. Discarded old-lane bytes are excluded.
Frame equivalents count tile area, including replacements, rather than
coherent source frames. This differs from HP2's single-stream byte-offset
boundaries.

### Routing explains a remaining gap

The following counts use those same accepted prefixes and reproduce every
recorded storm-byte total exactly. In **all eight main-matrix W6 runs**,
every measured A/Notes tile went on the screen lane.

| Profile | Storm bytes on control, seed 1 | Seed 2 |
| --- | ---: | ---: |
| vps-100 | 30.1% | 23.3% |
| vps-300 | 18.1% | 1.2% |
| slow-300 | 100% | 100% |
| slow-128 | 100% | 0% |

`Stream::media` chooses a window's lane before removing unchanged cells,
so the four-cell test counts dirty candidates, not just changed output.
It also keeps sending on the old lane when that window's last frame is
unacknowledged, advancing the boundary it is waiting to drain. A busy
window can stay on control after screen connects. Both mechanisms need
review: echoes can still share bulk's TCP stream, or wait behind a full
aggregate flight without the control allowance. W2 uses the same routing
rule. The captures establish the W6 routing failure; they do not assign
each W2/W6 tail to an individual loss, queue wait or encoding pass.

Evidence: `tmp/t2-routes.json`, generated by `tmp/t2-routes.py`, and
`tmp/t2-comparison.json`, generated by `tmp/t2-compare.py`. No production
source was changed during these measurements.

### Weak switching and resources

Weak uses 300 ms RTT, 32 KB/s downstream, 3% loss, and four-second
blackouts every 60 seconds. The sample begins with host `lanes.switches`
at 2 and ends at 3. Its control capture contains LANE closures for
**1, 2 and 3**, at 60.776, 120.710 and 180.805 seconds after WELCOME.
Each precedes the new lane's first media frame: lanes **2, 3 and 4** all
start at sequence 1 with a replacement tile, without XOR. The third
switch occurs during the 60-second resource sample; a new spare, lane 5,
then connects. A fourth LANE closes lane 4 during cleanup and is not a
switch. None of the eight normal-profile W6 samples switches.

Weak's A/Notes p95 is **604/1,352 ms**, maximum **4,843 ms**; the session
stays attached and all glyphs match. Storm delivery is **16,200 B/s**.
The interactive-window reference matches after 4.59 s, but warm-up's
first storm window-equivalent takes **158.45 s**, including SSH. This is
evidence of continued updates and switching despite the long warm-up.
The three blackouts, host counter changes, LANE messages and spare
WELCOME are retained in `tmp/t2-weak-audit.json` and its linked capture.

Across the main matrix's W6 intervals, host/client CPU is
**1.28–2.65% / 0.55–1.32%** of one core. Host RSS grows 0–512 KiB and
client RSS 0–128 KiB; the largest final-30-second host increase is
256 KiB, while the client's final 30 seconds are flat in all eight runs.
Peak lifetime flight is **686,101 B**, versus HP2's 694,951 B. Weak adds
128 KiB to each process, with both flat in its final 30 seconds. These
measure the daemon and client, excluding the additional SSH processes,
and do not establish universal RSS flatness.

### Validation and artifacts

The detached script is `tmp/t2-matrix.sh`; logs and exit files are
`tmp/t2-{build,matrix,weak,e2e,gui-test,verify}.{log,exit}`.
Release host/client and static x86_64/ARMv6 builds passed. The two capture
regressions passed (`tmp/t2-capture-reviewed.log`), and post-matrix
`make e2e` passed **9 checks**, including three SSH connections and exact
pixel replay (`tmp/r3-e2e-7t8xu_a3/`). `make gui-test` passed **14 checks**
(4 UI and 10 viewer checks), including actual GUI pixels, resize and
manual reconnect (`tmp/gui-ui-h6k08al5/`, `tmp/r3-e2e-_a3v59zg/`). The
script finished at 06:10:08 UTC with exit 0; the final scheduled inspection
was at 06:24:40. `tmp/t2-frozen-tree.json` and `tmp/t2-final-tree.json`
confirm unchanged measured source and binary hashes through the postchecks.
The weak run's environment records the later `a7a393c` HEAD (the Lead's
unrelated rdui/rdapps commit); its host, client and simulator hashes match
the main matrix's measured binaries and scripts.

The matrix and weak run each verified restoration of bear's saved absent
config. Final inspection confirmed bear is detached and no experience,
netsim or test runner remains (`tmp/t2-cleanup.json`).
The full review used commit `fe3cbfc` and predates this report. Real
password-authenticated SSH, hardware ARM, real WAN and physical display
latency remain unvalidated. The Lead's known changed-password gap also
remains: an answer entered for a lane stays pending, so a later lane can
ask again.

## T3: changed-cell routing and draining before a move

The retained W6 records (`../server/results/netsim/t3-w6-final/`) complete
**eight runs and 320/320 glyph observations**. Their captures put **zero
measured storm bytes on control**, and all **320 first matching glyph
updates on control**. T2 put every A/Notes tile on screen, and sometimes
left the storm on control. Routing is corrected; the latency and storm
throughput targets are not all met. A later replacement attempt also
exposed a separate daemon panic during attachment timeout cleanup.

These runs use T3's `6cb21ab` file contents, the same T1 shared-link
simulator, four profiles, seeds 1/2, and AA off. The comparison pools
nearest-rank p95 and takes the slower A/Notes target, as T2 did. It
measures canonical pixels, not physical scanout.

**Load caveat:** seed 1 ran during the Lead's 08:36–08:46 UTC builds and
short tests. Seed 2's successful resume ran after those, at 08:55–09:02.
Neither runner recorded start/end uptime or CPU affinity: they predate
the new machine-sharing rule. The intended quiet seed-1 replacement
started at 09:11 while another project's CPU stress was active. Its
09:12 snapshot has load averages **14.34/10.64/7.93**, above 4; it produced
no new timing record. The directory `t3-w6-quiet` therefore contains only
copies of the completed seed-2 records, with their provenance. It is not
an additional completed matrix. These results do not isolate T3's timing
impact from machine load, and no further run is repeated just for load.

| W6 profile | T2 p95 (ms) | T3 p95 (ms) | Limit (ms) | T3 storm B/s, seeds 1 / 2 |
| --- | ---: | ---: | ---: | ---: |
| vps-100 | 201 | 240 | 250 | 939,669 / 937,688 |
| vps-300 | 574 | 577 | 450 | 679,593 / 782,261 |
| slow-300 | 755 | 636 | 450 | 185,478 / 176,287 |
| slow-128 | 764 | 677 | 450 | 102,720 / 53,782 |

W6 meets the vps-100 target; the three 300 ms profiles miss by
**127/186/227 ms**. Seed 2 alone gives **252/577/636/612 ms**. Vps-300
storm delivery improves against T2's 617,771/398,580 B/s but still misses
800,000 B/s by 120,407/17,739. Slow-300 falls below its 200,000 B/s target
by 14,522/23,713; T2 exceeded it in both runs. Slow-128's second seed also
loses throughput. The reliable traffic split does not imply a universal
performance improvement.

| Profile | W2 T2 / T3 p95 (ms) | W2 limit (ms) | Quiet W1 T2 / T3 p95 (ms) | W1 limit (ms) |
| --- | ---: | ---: | ---: | ---: |
| vps-100 | 495 / 212 | 250 | — | — |
| vps-300 | 564 / 490 | 450 | 363 / 370 | 350 |
| slow-300 | 606 / 616 | 450 | — | — |
| slow-128 | 483 / 407 | 450 | 361 / 358 | 350 |

W2 (`../server/results/netsim/t3-w2/`) matches **160/160 glyphs in eight
records**. It now meets the target on vps-100 and slow-128; vps-300 and
slow-300 still miss by 40/166 ms. W1 (`../server/results/netsim/t3-w1/`)
matches **160/160 glyphs in four records**. Quiet typing changes by
**+8 ms** on vps-300 and **−3 ms** on slow-128, missing their targets by
20/8 ms. Two seeds do not establish a systematic cause for the small
vps-300 regression; this is not evidence of zero regression. W1/W2 were
completed before the reported overlapping builds and are not repeated.

### Routing evidence and cost

The four-cell threshold stays. A separate diagnostic W6 on vps-300,
seed 1, correlated every key with its changed-cell pass: A changed
**one cell ×14, two ×6**; Notes changed **two ×18, four ×2**. All 40
selected control without a drain wait. The diagnostic binary/logging is
excluded from timings (`tmp/t3-trace-analysis.json`).

Production classification stops after five changed cells, already enough
to require screen, and preserves the 8 ms CPU budget. It keeps no extra
pixel cache; it may reread up to five changed cells to encode them.
Moving a window pauses it for its remaining old-lane acknowledgement,
about one RTT. The no-screen behavior is unchanged.

Routing totals reproduce each record's accepted storm-byte count exactly.
The glyph analysis independently replays the canonical window pixels,
matches each reference hash, and checks that its first capture follows
the queued key and precedes the reported observation. Whole-window byte
counts still include screen traffic; the per-key matching updates are all
on control. Evidence: `tmp/t3-routes.json` and `tmp/t3-echo-routes.json`.

### Resources and retained failures

The W6 resource intervals span 60.002–60.005 s; accepted-byte intervals
span 60.505–60.595 s. Host/client CPU is **1.05–2.78% / 0.38–1.52%** of
one core. Host RSS changes by 0–512 KiB, client by 0–128 KiB; their largest
final-30-second increases are 256/128 KiB. Peak lifetime flight is
**892,672 B**, versus T2's 686,101 B. Five switches occur during the
sampled intervals, with another before slow-128 seed 1; T2's eight normal
W6 samples had none. These measurements exclude the extra SSH processes
and do not establish universal memory flatness.

The earlier `t3-w6` JSONs retain seven successful runs (280/280 glyphs)
and one vps-100 seed-1 calibration failure. Their captures and W1's
captures were deleted by the Lead's 08:13 cleanup; the JSONs remain.
The first capture replacement stopped at 57 resource samples. Its monitor
slept a second after every query, accumulating query time. The fix
schedules one-second samples from the first sample; no threshold, typing
observer, simulator or measured host/client binary changed. An 80 ms
query regression fails at 57 samples before the fix. `make netsim-test`
then passed **27 tests plus the simulator self-test**. W1/W2 used the
previous monitor; retained final W6 used the corrected cadence.

The later seed-2 start hit a five-second status-query timeout. Its four
completed seed-1 records were retained; `--resume` completed only the
four missing seed-2 records. Both stages' e2e postchecks passed **9**.
Source and measured-binary hash comparisons passed, including the final
failed replacement's postcheck.

The 09:11 replacement failed during calibration: `daemon.rs:486` indexed
a lane removed earlier in the same timeout sweep when its controller
expired. This killed bear's host and prevented automatic config
restoration; e2e then failed preflight on the dead socket. An isolated
unacknowledged-SCENE/two-lane probe reproduced exit **101**. The original
bear config is now restored and its desktop restarted detached.
Evidence is retained in `tmp/t3-daemon-panic`, `tmp/t3-panic-before.log`
and `tmp/t3-recovery.json`. The Lead approved the guard in master. It now skips IDs removed by an
earlier detach; all four focused lane tests pass, including a new
control-timeout/active/spare regression that also reattaches afterwards.
Both static builds pass (x86_64 **3,797,024 B**, ARMv6 **3,248,588 B**).
The isolated probe now passes with the rebuilt x86 host, and `make e2e`
passes **9** checks on a freshly restarted bear running that binary.
The first restart helper raced the old daemon's shutdown and failed with
`Connection reset by peer`; its resumed helper waited for socket removal
before starting. Both logs remain. Final cleanup confirms bear detached,
its original absent config restored, and no test viewers or netsim runners
(`tmp/t3-final-bear.json`). These postchecks use cores 4–7 at nice 19 and
record start/end uptime, all below load 4. Measured runs predate the guard;
no new performance measurement is claimed for it.

### Validation and artifacts

The three routing regressions failed against T2 as expected, then all
**39 window tests passed**. The first full test attempt passed 29 host
units, one capture test and 39/40 lifecycle checks; its throughput test
measured 103,027 B/s against a 108,800 B/s floor while churn ran. Alone it
passed at 128,185/994,791 B/s. The requested shared lock now separates it
from the three churn tests, without changing thresholds. The full host suite with the lock passed **110** (29 unit, one capture,
40 lifecycle, one native GTK and 39 window), including the throughput
and all three churn checks together. Recovery e2e passed **9**. Both
ran on cores 4–7 at nice 19 and recorded start/end uptime; their start
15-minute load exceeded 4 and is flagged in `tmp/t3-*-load.json`.

Native GTK passed **1**, reference tests **15**, composition checks
**600**; release host/client and static x86_64/ARMv6 builds passed.
Normal-environment `make client-test` passed **82**, including the earlier
SIGHUP and lane-login-close failures. The SIGHUP failure came from
`nohup`'s inherited ignored signal; the normal full-suite result is in
`tmp/t3-client-normal.log`. There is no new ARM hardware or Apple
validation in T3.

Preserve these capture roots until review: `tmp/r3-e2e-3ferd76v`
(W6 seed 1), `tmp/r3-e2e-b9wuyeyz` (W6 seed 2),
`tmp/r3-e2e-hphir3c_` (W2), and `tmp/r3-e2e-1chii6pv` (failed
replacement). Comparison data is in `tmp/t3-comparison.json`; stage logs,
exit files, hash manifests and load evidence are under `tmp/t3-*`.


## L1: cross-lane samples and short write bursts — 2026-10-28

L1 is **not accepted; the Lead's review requires another correction**.
The first implementation and measurements have failed performance gates.
The focused run passes vps-300's 450 ms typing limits
but misses both on slow-128. The full matrix completes all 160 records;
W6's measured CONTROL queue stays below 100 ms on the four main profiles,
but reaches 502–507 ms on weak. Storm throughput falls 83–87% on vps-300
against T3. The full host suite passes 165 checks as bear, and both static
builds pass. Final results and the startup queue peaks are below.

### The overestimate in a real W6 trace

A diagnostic vps-300 W6 (`../server/results/netsim/l1-sampler-trace-2/`) used
shadow-v1 commit `5e1150e` with temporary sampler logging, the existing shared
link simulator, seed 1 and AA off. During 60 seconds, 41 of 1,628 accepted
samples exceeded 1.1 MB/s on the 1 MB/s link. The largest counted **561,870
bytes over 345.329 ms: 1,627,056 B/s**. Its timing reference had just advanced
on a 127-byte CONTROL acknowledgment while older SCREEN data remained
unacknowledged and 564 ms old. Later acknowledgments counted those older
bytes against the shortened interval.

That ordering occurs in 39 of the 41 high samples. Two smaller samples,
1.145 and 1.179 MB/s, used ordered SCREEN references; this trace does not
isolate their timing effect. APPLIED gaps had median/p95/maximum
**9.95/243.54/491.70 ms**. Control backlog reached **388.8 ms**. Source and
binary hashes stayed unchanged and sampled load stayed below 4. Logging
was enabled, so this run establishes the sampling error rather than a new
performance baseline. Exact events are in
sample-analysis.json (`../server/results/netsim/l1-sampler-trace-2/sample-analysis.json`).

The fix keeps the reference's delivered-byte count and timestamps together
until older traffic on the other lane has been acknowledged. It does not
clamp the estimate to a supposed link capacity. SCREEN flight is bounded by
estimated bandwidth × (minimum RTT + 50 ms), including ACK aggregation,
with the existing 16 KiB floor. Total credit and CONTROL's exemption remain.

### First focused candidate: failed performance

The first focused run (`../server/results/netsim/l1-focused/`) completed
**16 records and 400/400 glyphs**, restored bear's configuration, and kept
its measured source and binary hashes unchanged. Local and remote benchmark
processes used cores 0–3. Start/end load was 0.54/1.47 and never passed 4
in 30-second samples. Results pool nearest-rank p95 across seeds 1/2, taking
the slower A/Notes target for W1 and W6, as T3 did.

| AA-off profile | W1 p95 | W2 p95 | W4 after WELCOME | W6 p95 | Storm B/s, seeds 1 / 2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| vps-300 | 360 ms | 635 ms | 484 ms | 476 ms | 45,036 / 56,696 |
| slow-128 | 359 ms | 675 ms | 741 ms | 1,296 ms | 5,053 / 6,296 |

W1 stayed within 10% of T3. W4 stayed within 10% of T2, the latest retained
W4 comparison; T3 did not rerun it. Both W2 profiles missed 450 ms. W6
missed by 26/846 ms, and its control backlog reached **10.5/511.3 ms**.
Host CPU rose to **69–71%/41–47%**. Storm throughput was unacceptable.

The 5 ms burst cap exposed the writer's one-byte wake threshold: a regression
produced **6,400 writes for 8 KiB**. The corrected writer and poll deadline
wait for the smaller of the next frame and a bandwidth-sized 5 ms burst;
small CONTROL frames need only their own bytes. The regression now requires
at most 32 SCREEN writes and an echo within 2 ms. The eight shared FIFO
cases still pass: maximum queue **47.939 ms**, echo **42.119 ms**, bandwidth
**95.0–103.1%** of capacity. All **53 library tests passed as bear**.

### Batched writer: CPU fixed, performance still fails

The corrected focused run (`../server/results/netsim/l1-batched-focused/`)
completed 16 records and 400/400 glyphs, restored bear's configuration and
kept hashes unchanged. Start/end load was 1.78/1.17, with no sampled load
above 4. Host CPU fell to **6.5–7.4%**.

| AA-off profile | W1 p95 | W2 p95 | W4 after WELCOME | W6 p95 | Storm B/s, seeds 1 / 2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| vps-300 | 364 ms | 543 ms | 481 ms | 431 ms | 53,503 / 46,526 |
| slow-128 | 361 ms | 594 ms | 762 ms | 913 ms | 19,749 / 31,515 |

W1 and W4 stay within 10% of their comparisons. Vps-300 W6 meets 450 ms,
but misses the 350 ms goal by 81 ms. Both W2 profiles and slow-128 W6
fail 450 ms. W6 CONTROL backlog is **12.5/10.4 ms vps-300** and
**177.3/489.4 ms slow-128**. T3 storm throughput was **679,593/782,261 B/s**
and **102,720/53,782 B/s**, respectively: this candidate loses too much.

Screen segments average only **173–324 B**, versus roughly **1.1–1.4 KiB**
in T3. The burst shrinks with the estimate and increases losses per byte.
A 2 KiB minimum alone failed one cold-start model case; the next candidate
also corrected retained write credit and RTT backoff. Exact measured
patches and binaries for these failed candidates are retained
under `tmp/intern-l1/tmp/l1-{first,batched}-focused-build/`.


### RTT rounds and retained write credit

The third focused run (`../server/results/netsim/l1-round-focused/`) uses
SCREEN's minimum RTT per round for delay backoff, a 2 KiB minimum write
quantum, and enough token capacity to retain credit earned after a wake
deadline. A late wake previously discarded that remainder and stalled a
cold model near 409.6 KB/s on a 1 MB/s link. Without SCREEN, the previous
per-ACK backoff and write behavior remain.

All **54 library tests pass as bear**. Across eight FIFO cases, the
estimate is **100.3–101.8%** of capacity, physical queue at most **53.0 ms**,
and echo queue at most **42.5 ms**. The token capacity allows at most
10 ms of estimated bandwidth, with a 4 KiB floor (32 ms serialization at
128 KB/s). The own-flight budget remains unchanged. A cold immediate
SCREEN model still needs the two-minute warmup; normal login also learns
from the initial CONTROL transfer.

Ready CONTROL writes spend tokens before SCREEN. With an adaptive SCREEN
lane, active media gets a 10 ms cadence rather than 40 ms; this trades more
frequent work for lower admission delay. The round-based RTT backoff can
take one round to notice standing congestion. `status` exposes `bw` and
`queue_ms`; the latter is an RTT estimate, not netsim's physical queue.

The real run completed **16 records, 400/400 glyphs**, restored bear's
configuration and kept all hashes unchanged. No sampled load exceeded 4.

| AA-off profile | W1 p95 | W2 p95 | W4 after WELCOME | W6 p95 | Storm B/s, seeds 1 / 2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| vps-300 | 360 ms | 368 ms | 495 ms | 362 ms | 101,714 / 89,569 |
| slow-128 | 360 ms | 599 ms | 719 ms | 516 ms | 51,259 / 49,555 |

W1/W4 stay within the comparison allowance. Vps-300 W2/W6 pass 450 ms,
but miss the 350 ms goal by 18/12 ms. Slow-128 still fails both 450 ms
limits. Host CPU is **4.0–4.2% / 3.3–3.5%**. Against T3, storm throughput
falls about **85–89% on vps-300**, **8–50% on slow-128**. This is a material
throughput cost even though the storm continues updating.

Whole-viewer CONTROL backlog is **10.8/10.4 ms vps-300** and
**250.1/449.3 ms slow-128**. A separate previous-candidate timing trace
places its 204.1 ms peak 3.10 s before SCREEN's WELCOME and 13.10 s before
measurement. Its periodic CONTROL queue samples during measurement stay
below 3.55 ms; these samples are not an exact interval maximum. The Lead
confirmed that the 100 ms gate applies to W6's measured interval with
SCREEN connected. The full matrix records every CONTROL queue event;
its exact interval, whole-viewer and startup maxima are reported below.

The slow-link diagnostic (`../server/results/netsim/l1-round-loss-probe/`)
matched **120/120 glyphs**. All nine echoes above 450 ms coincide with
CONTROL's own loss recovery. Four lost downlink segments arrive within
**0.6–3.0 ms** of the visible glyph after roughly **600 ms** recovery.
The other five tails follow uplink loss; the glyph appears **150–228 ms**
after recovery. Queue time at those lost segments is only **1–26 ms**.
This identifies CONTROL head-of-line delay that a SCREEN flight cap cannot
remove. The additional logging makes this diagnostic evidence, not a
replacement performance baseline; the focused p95 failures stand.
Events and their timing matches are retained in
loss-analysis.json (`../server/results/netsim/l1-round-loss-probe/loss-analysis.json`).

### Full matrix: completed, with latency and throughput costs

The full matrix (`../server/results/netsim/l1-final-full/`) ran detached
from **2026-10-27 23:10:53 to 2026-10-28 01:00:18 UTC**, on cores 0–3.
It uses shadow-v1 commit `5e1150e` plus the five-file L1 patch in
`tmp/intern-l1`; sources, host/client binaries, fonts and the queue
recorder remained unchanged. Start/end one-minute load was **0.59/1.20**;
the maximum sampled load was **3.07**, below 4. Bear's config was restored,
its desktop was unattached, and no matrix viewer, bridge or netsim remained
at the 01:05 handoff to the Lead.

All **160/160 workload records** completed, including **2,560/2,560 typed
glyphs**, **960/960 scroll observations**, **64/64 switches**, **16/16
attaches** and **32/32 blackout recoveries**. This confirms observations
completed; it does not turn missed latency limits into passes. Timing is
pooled nearest-rank p95 across seeds 1/2, taking the slower A/Notes target
for W1/W6 and the slower attach for W4. Units are milliseconds.

Arrows compare **T3 → L1**, except W4, whose retained comparison is **T2**
because T3 did not repeat W4. T3 has W1 only on vps-300 and slow-128;
unavailable comparisons are omitted. Native apps, the shell, decorations
and themes changed between T3 and this run, so the comparison includes
those changes as well as L1's pacing.

| AA-off profile | W1 p95 | W2 p95 | W4 after WELCOME | W6 p95 |
| --- | ---: | ---: | ---: | ---: |
| LAN | 22 | 22 | 211 | 26 |
| Wi-Fi | 24 | 32 | 214 | 31 |
| vps-100 | 122 | 212 → 281 | 374 → 363 | 240 → 158 |
| vps-300 | 370 → 360 | 490 → 371 | 499 → 480 | 577 → 356 |
| slow-300 | 365 | 616 → 638 | 615 → 580 | 636 → 613 |
| slow-128 | 358 → 364 | 407 → 569 | 715 → 787 | 677 → 614 |
| satellite | 608 | 840 | 676 | 1,100 |
| weak | 449 | 640 | 2,793 | 1,041 |

Vps-300 W2/W6 pass 450 ms, but miss the 350 ms goal by **21/6 ms**.
Both slow profiles still fail 450 ms, and vps-100 W2 misses its 250 ms
interim limit by 31 ms. W2 changes against T3 are **+32.8%, −24.2%,
+3.6%, +39.9%**, in the four main profiles' order; latency did not improve
universally. W1 stays within 10% where T3 data exists. Full-matrix
slow-128 W4 is **787.303 vs 715.006 ms: +10.111%**, or **0.796 ms beyond
the 10% line**. The focused W4 passed; this borderline full-run regression
is retained without rounding it into a pass.

### W6 queue, rate and resource evidence

Every cell below is **seed 1 / seed 2**. Queue figures are milliseconds
of netsim CONTROL downlink backlog, measured from every queued segment.
The gate uses the measured interval with SCREEN up. Startup is explicitly
the portion before SCREEN's WELCOME; it is included in the whole-viewer
maximum.

| Profile | Measured with SCREEN | Startup before SCREEN | Whole viewer | Storm B/s |
| --- | ---: | ---: | ---: | ---: |
| LAN | 0.0 / 0.0 | 0.0 / 0.0 | 0.0 / 0.0 | 5,734,752 / 5,715,885 |
| Wi-Fi | 10.3 / 18.3 | 23.7 / 32.5 | 23.7 / 32.5 | 2,421,935 / 2,421,604 |
| vps-100 | 49.1 / 41.8 | 71.3 / 43.1 | 71.3 / 43.1 | 894,230 / 894,430 |
| vps-300 | 4.5 / 2.6 | 10.3 / 10.6 | 10.3 / 10.6 | 113,894 / 99,528 |
| slow-300 | 18.3 / 17.3 | 59.8 / 54.6 | 59.8 / 54.6 | 102,610 / 83,216 |
| slow-128 | 46.1 / 32.3 | 251.6 / 475.4 | 251.6 / 475.4 | 61,329 / 48,154 |
| satellite | 3.2 / 3.1 | 17.7 / 17.7 | 17.7 / 17.7 | 255,336 / 215,747 |
| weak | **506.9 / 501.8** | 545.1 / 545.1 | 545.1 / 545.1 | 15,870 / 20,069 |

All eight W6 intervals on the four main profiles pass 100 ms. The storm
keeps updating in every profile. Against T3, its bytes/s fall **4.8/4.6%**
on vps-100, **83.2/87.3%** on vps-300, **44.7/52.8%** on slow-300, and
**40.3/10.5%** on slow-128. T3 delivered **679,593/782,261 B/s** on
vps-300 and **102,720/53,782 B/s** on slow-128. The vps-300 cost is large
despite the shorter queue and improved W6 latency.

Satellite's SCREEN arrives **1.576/0.574 s after** measurement starts;
the entire measured intervals peak at **14.7/13.0 ms**, while their
SCREEN-up portions peak at **3.2/3.1 ms**. Other profiles have SCREEN
before measurement, active in every status sample. Weak still has a
large measured queue, with an active SCREEN on both sides of each peak
(`tmp/l1-weak-lane-peaks.json`); its cause is not isolated by this run. These data
do not establish a short queue on every link.

Sampled `bw` maxima across the two seeds are **1.086 MB/s** on vps-100,
**0.212 MB/s** on vps-300, **0.222 MB/s** on slow-300 and **0.121 MB/s**
on slow-128, against capacities 1/1/0.25/0.128 MB/s. Wi-Fi still reaches
**7.485 MB/s on a 6.25 MB/s link (+19.8%)**; the correction is not evidence
that every real sample stays within the model's 10% margin. Weak's
maximum is **31,060 B/s**, below its 32,000 B/s capacity, despite its queue.

W6 host CPU on the four main profiles is **14.1–14.2%, 4.1–4.4%,
3.9–4.2%, 3.5–3.6%** of one core, respectively. Across all profiles,
host/client CPU ranges are **3.1–41.3% / 0.4–12.6%**; peak RSS is
**23.03/49.29 MiB**. Largest 60-second RSS increases are **512/268 KiB**;
host still adds up to 256 KiB in a final 30-second interval, while client
RSS is flat in every final 30 seconds. This is not a strict flat-RSS pass
or evidence of a leak from a one-minute run.

### Scroll, switching, antialiasing and outages

Scroll and switch columns are AA off; timing is milliseconds, byte
figures are downstream RDH1 bytes. AA-on W3 and all raw distributions
are retained in `tmp/l1-final-full-all-workloads.json`.

| Profile | W3 line / page p95 | W3 line / page bytes p95 | W5 switch p95 | AA-on W1 / W2 p95 |
| --- | ---: | ---: | ---: | ---: |
| LAN | 112 / 228 | 67,051 / 160,776 | 98 | 22 / 25 |
| Wi-Fi | 590 / 508 | 66,414 / 160,457 | 104 | 24 / 36 |
| vps-100 | 673 / 650 | 66,249 / 160,457 | 343 | 123 / 135 |
| vps-300 | 2,777 / 4,056 | 67,051 / 160,457 | 952 | 364 / 359 |
| slow-300 | 3,436 / 4,258 | 67,405 / 160,457 | 972 | 365 / 418 |
| slow-128 | 3,035 / 4,329 | 66,304 / 160,575 | 929 | 365 / 457 |
| satellite | 3,625 / 4,501 | 67,288 / 160,457 | 692 | 608 / 619 |
| weak | 8,100 / 8,274 | 72,015 / 160,693 | 557 | 750 / 818 |

The original scroll latency and 5 KB line-byte goals remain missed on
the named WAN operating points. With AA on, W3 line/page p95 is
**792/622 ms vps-100, 2,459/3,745 ms vps-300, 3,100/5,047 ms slow-300,
4,159/5,165 ms slow-128**. No codec improvement is claimed.

All 16 five-second and 16 fifteen-second blackouts recovered, preserving
desktop identity and app PIDs. Recovery occurred **0.081–0.585 s** and
**0.131–0.946 s** after the respective blackout ended. No host detach or
client closure was observed; the original baseline's fifteen-second
detach behaviour was not reproduced.

### Validation and review artifacts

The final unchanged candidate passed `make host-test` as bear: **54 library,
43 window/model, one SHM, one native GTK, 58 lifecycle, one snapshot and
seven guard checks (165 total)**. `make netsim-test` passed **32 tests
and four profile self-tests**. `make host-static` built x86_64 and ARMv6.
Builds/tests used cores 4–7 at nice 19; no ARM hardware, GUI scanout or
real WAN validation was performed. No new `make e2e` or `make gui-test`
result is claimed for L1.

Final patch: `tmp/l1-review.patch`, matching `tmp/intern-l1` on `5e1150e`.
Test/build logs: `tmp/intern-l1/tmp/l1-round-{host-checks,static-build}.log`
and `tmp/intern-l1/tmp/l1-netsim-shell.log`. Full matrix hashes, uptime,
config restoration and cleanup are in
`l1-final-full/{run,restore,handoff}.json` (`../server/results/netsim/l1-final-full/`).
Offline analysis: `tmp/analyze-l1-full.py`, `tmp/compare-l1.py` and
`tmp/l1-final-full-{all-workloads,comparison}.json`. Preserve the capture
directories referenced by these records and the earlier diagnostic
records through review. The CONTROL-loss diagnostic explains its own
nine slow echoes; it is not a per-echo diagnosis of the full matrix.

### Lead review: capacity collapse reproduced; first correction still fails

The collapse trace (`../server/results/netsim/l1-collapse-trace/`) reproduces
the low rate with every ACK's round, flight limit, sample and backoff state.
Median SCREEN flight occupies about 96% of its cap. Of 1,954 non-ProbeRTT
SCREEN ACKs, 1,948 samples are below the estimate; 1,928 of those are not
marked app-limited. As old maxima expire, these lower samples shrink both
the estimate and the flight cap. Backoff is active for only 4.08 of 59.94
seconds, and decline continues without it. SCREEN RTT's median is 324 ms,
while minimum RTT can be 258.6 ms: the old 50 ms allowance leaves only
308.6 ms for flight, before replenishment waits. An ordered-jitter FIFO
model reproduces 183–196 KB/s on a 1 MB/s link **without packet loss**.

The ACK-headroom focused attempt (`../server/results/netsim/l1-headroom-focused/`)
uses `59aef00`, retains delayed-ACK headroom outside that flight allowance,
reduces upward probing and reserves a 3% pacing margin for sample noise.
All 57 library tests and both static builds pass. Nine steady-state FIFO
cases stay below 60 ms queued, but the new jitter case still needs much
longer than ten seconds to discover capacity.

The real focused attempt completes all 20 W1/W2/W3/W4/W6 records, two seeds
on vps-300 and slow-128, with unchanged hashes and load below 4. Vps-300
W2/W6 is **363/460 ms**, W3 line/page **2,153/3,177 ms**, sampled bandwidth
**204–507 KB/s**, and storm **335,943/264,592 B/s**. CONTROL queue maxima
are **2.42/2.28 ms**. Thus W2 and queue pass, while capacity, throughput,
scroll and W6 fail the Lead's review gates. Bear was restored. The full
matrix has not been repeated; cold-start recovery is the next correction.

L1 startup-recovery follow-up (`l1-cold-focused`, 2026-10-28): 20 records, all 400 typing observations, 120 scroll steps and four attaches matched; unchanged hashes and load below 4. The vps-300 storm reaches 880,263/867,364 B/s, but W6 p95 is 543 ms, measured CONTROL queues 311/169 ms, sampled bandwidth 524–1,124 KB/s, and W3 line/page p95 2,343/3,708 ms. W2 is 355 ms. W1/W4 remain within 10% of their T3/T2 baselines. Slow-128 W2/W6 are 547/623 ms; measured queues 104/91 ms. This candidate is **not accepted**; no full matrix. Evidence: `server/results/netsim/l1-cold-focused/{review-gates,completion-detail,run,handoff}.json`.


The next candidate, rebased onto W10 (`7a541ae`), passes **64 library
tests as bear**. Its finite-scroll regression uses a 72 KiB initial
desktop, ±40 ms ordered jitter and thirty 64 KiB redraws; the prior code
fails at 1,180 ms, the correction completes every redraw within 860 ms.
The correction carries an app-limited marker across source gaps, bounds
SCREEN startup probing, and resumes normal gain after ProbeRTT before
its ACK clock refills. It retains the sampler correction and CONTROL-first
writes. Startup now grows more slowly; the existing 3% pacing margin
also trades throughput for queue room. No extra benchmark warmup is used.

The jitter model reaches 1.054 MB/s after ten seconds; in its steady
interval it stays at 0.979–1.015 MB/s, with 22.9 ms maximum queue and
13.4 ms echo wait. The eight fixed-delay models stay below 49 ms queued;
a startup SCREEN ACK stall peaks at 74.1 ms. These are model results,
not real-link acceptance. `make host-test` now passes 173 Rust checks, one snapshot, three bear-runner
checks and 15 account guards; both static builds and 32 simulator checks
plus four live profiles pass. The focused matrix started at 05:26 UTC,
with load 4.66 flagged (`tmp/intern-l1/tmp/l1-w10-validate.log`); real-link
acceptance is still pending.

The W10 focused run (`l1-sparse-focused`, 05:26–05:41 UTC) finished all
20 records, 400 glyph observations, 120 scroll steps and four attaches,
with unchanged source and binary hashes. It **fails the review gates**:

| Metric | vps-300 | slow-128 |
| --- | ---: | ---: |
| W2 / W6 p95 | 358 / 578 ms | 417 / 549 ms |
| W3 line / page p95 | 5,239 / 3,603 ms | 1,926 / 2,208 ms |
| W6 storm, seeds 1 / 2 | 820,885 / 787,606 B/s | 116,504 / 117,034 B/s |
| Measured SCREEN-up CONTROL queue, seeds 1 / 2 | 38.8 / 192.7 ms | 111.0 / 115.5 ms |
| Pre-SCREEN startup CONTROL queue, seeds 1 / 2 | 10.9 / 11.1 ms | 208.1 / 471.4 ms |

W1 and W4 stay within 10% of their T3/T2 baselines on both profiles.
Vps-300 bandwidth ranges from 283,139 to 1,093,360 B/s, with per-seed
medians of 1.014–1.016 MB/s. The remaining low samples are cold discovery:
the first 9–10 measured seconds stay below 850 KB/s. Both storm rates
pass the 80%-of-T3 gate. CONTROL loss recovery overlaps five of the six
vps-300 W6 echoes above 450 ms; one has no such overlap. This observation
does not waive any gate or explain the scrolling regression.

Load started at 4.66, ended at 3.62, and peaked at 6.12; the run is flagged
above four. Config was restored, the test desktop stopped, and no viewer
or netsim remained before releasing the account lock. Preserve
`tmp/intern-l1/tmp/r3-e2e-y9cy9x_3/` and the run's
`{review-gates,completion-detail,loss-analysis,run,handoff}.json`.
The full matrix has not been repeated.

The next focused attempt (`l1-bulk-focused`, 06:10–06:25 UTC) batches
compressed SCREEN writes and limits extra ACK flight to 50 ms. All 20
records complete with unchanged hashes, but **capacity collapses again**:
vps-300 bandwidth is 296–537 KB/s and storm throughput is
334,788/254,498 B/s (seeds 1/2). W2/W6 p95 is 362/500 ms and W3
line/page is 3,403/2,651 ms. W1/W4 pass their 10% comparison gates.
Measured SCREEN-up CONTROL queues are 2.94/2.50 ms on vps-300 and
41.7/45.7 ms on slow-128; slow-128 W2/W6 is 587/516 ms. All five
vps-300 W6 echoes above 450 ms overlap CONTROL loss recovery.

Pre-SCREEN startup CONTROL maxima, kept separate from the measured
interval, are 14.1/10.2 ms on vps-300 and 257.5/452.4 ms on slow-128
(seeds 1/2). Captures are in `tmp/intern-l1/tmp/r3-e2e-cd3l9l7x/`.

The candidate is rejected: the short queue comes at too much throughput
cost. Both static builds passed, bear's config was restored, the test
desktop stopped and no viewer/netsim remained before unlocking. Load
1.88 → 2.49 peaked at 4.75, flagged above four. Evidence is in
`server/results/netsim/l1-bulk-focused/`; its patch and binaries are in
`tmp/intern-l1/tmp/l1-bulk-measured-build/`. No full matrix was repeated.

`l1-clock-focused` (06:40–06:53 UTC) restores full ACK headroom, bounds
upward probe time and batches SCREEN writes for up to 20 ms. After
discovery it reserves a 10% pacing margin. All 20 records complete,
unchanged, but the candidate **still fails**:

| Metric | vps-300 | slow-128 |
| --- | ---: | ---: |
| W2 / W6 p95 | 355 / 561 ms | 500 / 604 ms |
| W3 line / page p95 | 1,431 / 2,185 ms | 1,817 / 2,262 ms |
| W6 storm, seeds 1 / 2 | 873,063 / 205,043 B/s | 107,236 / 96,073 B/s |
| Measured SCREEN-up CONTROL queue, seeds 1 / 2 | 266.7 / 4.44 ms | 88.3 / 37.9 ms |
| Pre-SCREEN startup CONTROL queue, seeds 1 / 2 | 14.2 / 11.0 ms | 219.1 / 447.5 ms |

W1/W4 remain within 10%. Vps-300 bandwidth ranges from 216,328 to
1,216,286 B/s, with divergent medians of 1,151,762 and 239,506 B/s.
Only four of its eight W6 echoes above 450 ms overlap CONTROL loss
recovery. Load was 1.78 → 1.13, peak 2.69. Both static builds passed;
config/process/desktop cleanup completed before unlocking. Evidence is in
`server/results/netsim/l1-clock-focused/`, captures in
`tmp/intern-l1/tmp/r3-e2e-89w_q967/`, and frozen patch/binaries in
`tmp/intern-l1/tmp/l1-clock-measured-build/`. No full matrix.

The two-seed `l1-sampling-trace` diagnostic (GNU release with temporary
per-ACK logging, finished 07:13 UTC) confirms the remaining discovery
instability. Both records and 80 glyph observations completed unchanged.
W6 p95 is **399 ms**, but throughput is **825,900/187,795 B/s** and
measured SCREEN-up CONTROL queues are **167.27/4.62 ms**. Pre-SCREEN
startup queue peaks are **10.24/10.27 ms**.

Under the Lead's clarified bandwidth gate, seed 1 takes **at least
13.46 s** from first SCREEN data to 85% capacity and never ends discovery
in this capture. Its measured status median is **1.087 MB/s** (range
0.293–1.180 MB/s); no estimate drops below 0.869 MB/s after reaching 85%.
Seed 2 ends discovery at only **185 KB/s** and settles at a **226 KB/s**
median (range 0.189–0.239 MB/s). Both fail the clarified gate. The first
SCREEN ACK incorrectly counts a plateau against the earlier CONTROL
peak, while source gaps repeatedly erase seed 1's plateau count.

Load was **2.06 → 2.96, peak 4.42**, flagged. Config/desktop/process cleanup
finished before releasing bear's lock. Evidence:
`server/results/netsim/l1-sampling-trace/`, including
`clarified-bandwidth-gates.json`, `queue-analysis.json` and `handoff.json`.
Capture: `tmp/intern-l1-next/tmp/r3-e2e-b5k7gnrn/`. This diagnostic is not
an accepted focused or full matrix.


After rebasing onto C16 **ea79c22**, `l1-feedback-trace` measures W6 on
**medium / RGB565**, two vps-300 seeds, AA off. All 80 glyphs match;
hashes are unchanged and cleanup completes at 09:15:45 UTC. Storm bytes
are **619,502 / 677,882 B/s**, above 80% of each T3 seed. Capacity discovery
still fails: seed 1 never reaches 85% (steady median **806,227 B/s**),
while seed 2 takes **26.37 s** (steady median **892,555 B/s**, later
minimum **815,863 B/s**). Measured CONTROL queues are **134.23 / 17.01 ms**;
startup peaks **12.15 / 12.02 ms**. Terminal/Notes typing p95 is
**698 / 379 ms**. Load stays below four (**1.22 → 1.22**).

The Lead's C16 clarification uses medium for vps-300 and low for slow-128;
medium W3 p95 limits are **1,083/1,592 ms**. Recent ACK aggregation may
exceed the 50 ms flight allowance, provided the measured CONTROL queue
stays below 100 ms. This diagnostic is still failed, not a focused or full
acceptance matrix. Evidence: `server/results/netsim/l1-feedback-trace/`
(`clarified-review.json`, `sender-analysis.json`, `loss-analysis.json`,
`handoff.json`); frozen source and binaries are in
`tmp/intern-l1-next/tmp/l1-feedback-trace-preserved/`.


`l1-ingress-trace` keeps the same candidate and adds SSH-input timing.
One medium vps-300 W6 seed completes unchanged, 40 glyphs, load 1.46 →
1.41. It never reaches 85%; steady bandwidth is **430,124 B/s**, storm
**348,828 B/s**, and measured CONTROL queue **219.02 ms** (startup
44.51 ms). Terminal/Notes p95 is **1,208/362 ms**. Cleanup completed at
09:36:08 UTC before releasing bear. The queue spike follows about half
a second with no SCREEN bytes entering the proxy, then 232 KB in 50 ms;
the host kept writing 335–535 KB/s during the gap. Its source is under
investigation, not attributed to host overspeed. Evidence and exact
measured binaries: `server/results/netsim/l1-ingress-trace/` and
`tmp/intern-l1-next/tmp/l1-ingress-trace-preserved/`.


### Independent lane samples: W6 diagnostic, 2026-10-28

On RMDE base **f8464c7**, `l1-lane-sampling-trace` adds an independent
rate sample for each lane and uses the maximum of those and the shared
sample. It never adds lane estimates. A deterministic changing-rate test
with a stalled CONTROL ACK improves from 342–507 KB/s to 981 KB/s;
balanced and sequential lane traffic both remain at 1 MB/s. The extra
sample stamp costs 48 bytes per outstanding media frame on x86_64.
The main library run is 85 passed / 1 failed; recurring-loss discovery
remains failed. This is a diagnostic, not an accepted matrix.

| W6, vps-300 / medium | Seed 1 | Seed 2 |
| --- | ---: | ---: |
| Time from first SCREEN data to 85% capacity | 29.38 s | 24.31 s |
| Steady bandwidth median | 1,003,516 B/s | 973,133 B/s |
| Minimum after reaching 85% | 850,997 B/s | 860,050 B/s |
| All measured bandwidth samples | 350,913–1,150,506 B/s | 359,206–1,068,500 B/s |
| Storm throughput | 744,224 B/s | 741,083 B/s |
| Measured CONTROL queue peak | 143.28 ms | 35.85 ms |
| Pre-SCREEN startup CONTROL queue peak | 12.19 ms | 12.16 ms |

All 80 glyph observations match. Terminal/Notes p95 across both seeds is
399/393 ms, passing 450 ms. Both throughput and steady-estimate gates
pass, but discovery and seed 1's queue still fail. There is no added
warmup and no repeated full matrix. Load stays below four (2.21 → 1.23),
hashes are unchanged, and bear's config, desktop and processes are
cleaned before lock release at 13:28:18 UTC.

Evidence: W6 report (`../server/results/netsim/l1-lane-sampling-trace/clarified-review.json`),
discovery timing (`../server/results/netsim/l1-lane-sampling-trace/discovery-state-analysis.json`)
and cleanup (`../server/results/netsim/l1-lane-sampling-trace/handoff.json`).
Keep `tmp/intern-l1-next/tmp/r3-e2e-b9qp_ycp/` and the exact sources and
binaries in `tmp/intern-l1-next/tmp/l1-lane-sampling-trace-preserved/`.


### L1 wrap-up: one focused comparison, 2026-10-28

The complete pacing candidate is rejected under the Lead's wrap-up rules.
Both builds use **c4811af**, the same preserved client, two seeds per link,
AA off, medium on vps-300 and low on slow-128. The comparison completed
**40/40 records and 800/800 typing observations**, with no workload errors,
changed source/binary hashes or load above four. Bear's config was restored
and each stage stopped its desktop; all four cleanup checks passed.

Values below are master → candidate. Typing uses the slower target's p95
across the two seeds, as in the prior reports. Attach reports both the
time after WELCOME and the total including SSH/WELCOME.

| Link | W2 p95 ms | W6 p95 ms | W3 line/page p95 ms | Attach after WELCOME / total p95 ms |
| --- | ---: | ---: | --- | --- |
| vps-300 | 386 → 642 | 456 → 636 | 2607/2307 → 1523/1949 | 517/3633 → 542/3522 |
| slow-128 | 590 → 608 | 761 → 635 | 1873/2222 → 1655/2101 | 742/3725 → 793/4236 |

Candidate vps-300 storm throughput was **646,210 / 561,762 B/s**, against
T3's **679,593 / 782,261 B/s**: seed 2 falls below the 80% allowance.
Slow-128 kept **106,048 / 110,484 B/s**, above its T3 allowance.
The candidate's measured CONTROL queue median was **0.82 ms** on vps-300
(peak **93.25 / 24.96 ms**) and **11.19 ms** on slow-128 (peak
**98.78 / 75.89 ms**). For vps-300, the median of per-run maxima was
**59.10 ms**. Startup peaks before the first SCREEN transport traffic
are recorded separately in each W6 record. The maximum one-minute machine load was **3.58**.

Discovery remains a known gap: vps-300 seed 1 first observed 85% capacity
at **16.85 s** from initial SCREEN transport activity (an upper bound,
with one-second status samples after warmup); seed 2 never reached 85%
during its measured minute. Master has no `bw` status field, so its
discovery observation is unavailable. These observations are not rejection
gates; typing and storm throughput already reject the candidate.

Only the sampler fixes and their regressions will be retained. The SCREEN
pacing/flight-budget/write-scheduling experiments and `probe-v1` are
excluded. The sampler-only patch is being validated separately; the full
matrix has not run on it yet.

Evidence: `server/results/netsim/l1-wrapup/comparison.json`, per-stage
`run.json` and `handoff.json`; `tmp/l1-wrapup/` contains build/test logs
and both preserved static hosts plus the client. Per-run JSONs reference
their capture directories under `tmp/intern-l1/tmp/`; preserve them.

The retained sampler-only patch on **b9d4f1c** passes `make host-test`
(**194 Rust tests, 16 account guards, 1 snapshot, 3 runner tests**) and
`make netsim-test` (**35 harness tests and the simulator self-test**).
Four regressions fail when the old sampler behavior is restored, then
all **69 library tests** pass with the fix. Evidence:
`tmp/intern-l1-sampler/tmp/validation/`; review patch:
`tmp/l1-sampler-only-review.patch`. These are correctness checks; no
performance result is claimed for the reduced patch before its full matrix.
