# Measured results

## Run 9 — November 27, 2026

The first session on this fork to sustain rendered frame rates above
anything the tracked community forks have published (PortWatch's leaders
sit at 20-22 FPS rendered, November 27, 2026).

### Configuration

- Hardware: Ryzen 9 9950X, RTX 4080 Super 16 GB, 32 GB DDR5.
- Build: diag profile of commit 886e7fa6, translator version 15.
- Launch: `scripts/play.ps1 -Machine auto`, full shader preload first
  (~26k shaders cached, 197 refused), windowed, 3840x2160.
- Frame generation OFF. The overlay's OUTPUT FPS reads RENDER ONLY:
  every number below is genuinely rendered frames.

### Readings (in-game F1 overlay, photographed)

| Moment | Render FPS | 1% low | Frame ms | Submit ms | GPU est ms | Draws | Commit |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Credits sequence | 36.2 | 3 | 27.6 | 26.1 | 12.5 | 384 | 43.5 GiB |
| In-world, night city | 38.1 | 28 | 26.3 (max 28) | 24.9 | 19.6 | 657 | 43.5 GiB |
| Streaming moment | 37.7 | 5 | - | - | - | 498 | - |
| Final reading | 37.7 | 1 | 26.5 | 25.1 | 16.0 | 591 | 46.5 GiB |

Peak rendered FPS observed during the session: **45**.

Session length ~87 minutes, ended by the owner's decision, not a crash.
Final process state: 23.2 GiB private, 46.5 GiB committed.

### The owner's verdict

"Not playable yet, but good enough that I've not seen anyone hit these
numbers."

The frame rate is there. What is not there yet is streaming coherence:
in the streaming moment above the world was absent around the camera and
the 1% low fell to single digits. That is the current work, in order:

1. Texture-queue fairness (first looks no longer starve behind retries).
2. A host-memory budget for the title, set from a measured live curve
   (the title's allocations grow unbounded until the machine's commit
   ceiling; the console's fixed pool is what forces eviction there).
3. Shortening the title-memory pin hold in the texture fill path.

### Method and evidence

Readings are the overlay's own telemetry, captured in photographs of the
screen during the session. The session's final 33 seconds of diagnostic
log (915 lines) are archived with the session notes; from run 10 onward
every session is file-logged in full from launch. Claims here will be
updated with run 10's complete log when it lands.

## Run 10 — November 27, 2026

The first session file-logged in full from launch (380,640 lines,
archived with the session notes), and the first on the build carrying
the title-memory accounting and the shader-correctness fixes
(translator version 16).

### Configuration

- Hardware: as run 9.
- Build: diag profile of commit 32a861c0, translator version 16.
- Launch: `scripts/play.ps1 -Machine auto`, full shader preload first,
  windowed, 3840x2160. Frame generation OFF; every number below is
  genuinely rendered frames.
- Session: 36 minutes, ended on the owner's instruction. No crash.

### Readings (in-game F1 overlay, photographed)

| Moment | Render FPS | 1% low |
| --- | --- | --- |
| Plateau, reading 1 | 40.9 | 30 |
| Plateau, reading 2 | 38.4 | 31 |
| Plateau, reading 3 | 40.1 | 29 |

Peak rendered FPS observed during the session: **44** (owner-reported).
The three plateau readings span ~2 minutes in one area: a sustained
~40 rendered FPS at 3840x2160 with 1% lows at 29-31, where run 9's
in-world reading was 38.1 with streaming moments collapsing the low
to single digits. Final process state: ~24.6 GiB private.

### What the full log shows: the texture-streaming diagnosis

The build counts how long textures take to be shown as the title asks
(`texlate`). Cumulative at session end:

| Path | Count | Mean | Median |
| --- | --- | --- | --- |
| Written -> shown, memory there at first look | 4,321,615 | 230 ms | <100 ms |
| Upload -> new texture shown | 1,469,704 | 71 ms | <66 ms |
| Upload -> sharper level shown | 9,981 | 181 ms | <166 ms |
| Written -> shown, **after waiting for memory** | 22,666 | **16,756 ms** | <8,000 ms |
| **First viewed in part -> shown whole** | 14,195 | **104,000 ms** | <32,000 ms |
| **Memory arrival noticed** (last look away -> upload) | 3,621 | **4,245 ms** | <4,000 ms |

The fill machinery is fast: when a texture's memory is present, it is
shown in ~200 ms; a new texture in 71 ms. The failures concentrate in
the title's streamed textures — the class the camera is looking at.
Those wait on scheduling, not throughput: a waited texture averages
16.8 s to be shown; a texture first shown at partial resolution
averages 104 s to reach full quality; and a waited texture's memory
arrival is noticed 4.2 s late on average, because waiting slots are
re-looked on a timer instead of being woken by the arrival the runtime
already observes. The owner saw the visible end of this: scenery
textures good, the protagonist's textures flat (photographed), with
intermittent flashing.

Nothing in the session is hardware-bound: texture refresh cost 7.7 to
13.9 ms per frame across all threads on a 32-thread CPU, VRAM 9.0 of
14.9 GiB, and 0.0 ms per frame waiting for title memory to hold still.

The work this sets, in order:

1. Texture-queue fairness — first looks served alongside retries.
   (Landed on main after this run, as 31f19d23.)
2. Event-driven wake for waiting slots, and a priority class for
   partly-shown textures to reach full quality — the fix for the
   16.8 s / 104 s / 4.2 s means above; their collapse toward the
   ~200 ms ready class is the success measure.
3. The title-memory budget (run 9's item 2, restated): the census
   still grows unbounded — 30,578 MB of title textures had no host
   copy at session end, from 3,615 MB early. The accounting landed
   for it in this build watches the default allocator; the run shows
   the title routes most allocations through its own allocator hook,
   so the accounting moves to the dispatch layer next, and the budget
   is set from that curve.

Run 9's item 3 (the fill path's pin hold) is demoted by this log:
the measured wait for title memory to hold still was 0.0 ms per frame.

## Runs 11–13 — November 28, 2026

Three measurement runs against run 10's diagnosis. Two candidate
causes were eliminated by A/B, and the wait was then split into the
part before a texture's bytes land and the part after.

### Run 11 — the re-look cadence A/B

Build 7, with waiting slots re-looked at least every 250 ms
(VICTORY_TEXTURE_LOOK_MS=250). Memory arrival noticed collapsed:
4,428 ms mean in run 10 to 820 ms. The wait itself did not move:
Waited 22,529 ms mean, against run 10's 16,756 ms. Verdict: how
often a waiting slot is re-looked is not the cause of the wait.
The run crashed about 11 minutes in-game — the first crash since
the merge. Minidump kept; diagnosis pending.

### Runs 12a / 12b′ — the notice-route A/B

Build 8 (the event-driven wake and the partly-shown priority class
landed). Run 12a ran the default configuration, where arrivals are
noticed through remapping: Waited 24,892 ms mean; first-viewed-in-part
to shown whole improved to 30,017 ms mean, from run 10's 104,000 ms —
the partly-shown class being served first, as designed. Run 12b′
rerouted arrivals through the written path instead
(VICTORY_STREAM_NOTICE=0, VICTORY_PAGE_WRITES=1): 105,112
DirectStorage writes confirmed through that path, and Waited was
24,897 ms. A delta of zero: how a waiting slot learns its memory
arrived is not the cause either. Run 12b′ also crashed about
11 minutes in-game; minidump kept.

### Run 13 — the wait, split

Build 9: the memory accounting moved to the dispatch layer, and the
wait gained stamps dividing each waited sample into time before its
bytes were there and time after. Default configuration, native
3840×2160, frame generation off.

| Measure (cumulative) | Samples | Mean at ~30 min | Mean at ~90 min |
| --- | ---: | ---: | ---: |
| Upload -> ready shown | 3,585,690 | 263 ms | 388 ms |
| Upload -> new texture shown | 1,179,051 | 72 ms | — |
| Written -> shown, **after waiting for memory** | 22,070 | **25,663 ms** | **21,251 ms** |
| First viewed in part -> shown whole | 10,427 | 130,703 ms | 114,602 ms |
| **Waited: before the bytes were there** | 507 → 1,623 | **44,093 ms** | **53,012 ms** |
| **Waited: after the bytes were there** | 507 → 1,623 | **3,202 ms** | **5,420 ms** |

About 91–93% of the stamped wait elapses before the texture's bytes
land; after they land, showing takes seconds at most and usually
milliseconds. The remaining suspect class is the landing path
itself — the title's submission cadence and the DirectStorage
delivery underneath it — and that is where the audit goes next.
One instrument built for this question, the mapping write-lock
wait, is stamped only when the delivery stream log is on; its first
reading comes with the next run.

The session ran **5 hours 34 minutes** in-game and was ended by
choice, with no crash — the longest session recorded on this fork,
and the two ~11-minute crashes of runs 11 and 12b′ did not recur on
this build. The session was unattended (the owner asleep), so there
are no overlay photographs for it. The log's present-rate counter
(presented frames per second — the figure the window caption
shows) read ~120 fps in the menus and settled at ~11 fps in-world,
flat for the full five hours. An earlier version of this section
described that counter as diverging from the panel's rendered
rate; that was a comparison error, corrected here. At the moments
run 10's overlay was photographed, the two agreed (caption 38–39
fps beside panel readings of 38.4–40.9), so the counter stands as
the frame rate: run 13's rate fell to an ~11 fps plateau
(90.9 ms/frame) and stayed there. The same fall closes attended
run 10's present-rate series (31 → 11 fps across its last
buckets) and was observed while the owner was at the machine, so
it is not an idle artifact. What the attended runs establish
stands above: runs 9 and 10 reached and held a ~40 rendered fps
plateau at 3840x2160 with frame generation off — roughly double
the best PortWatch-verified rival figure (20 fps without frame
generation). The late-run fall to the 11 fps plateau is a real,
measured defect; its cause is narrowed to two code-side
candidates (per-frame texture work saturating once the texture
card is full, and host memory pressure past a knee) and is under
active investigation.

Still open from these runs: the flashing textures photographed in
run 10 — a counter for GPU writes declared on placed shadows landed
after run 13 (7a719f5d) and takes its first reading in the next run;
and the memory budget, whose accounting now sits at the right layer
but whose curve is still too sparse to set a cap from.

## Runs 14–24 — November 28, 2026

Eleven sessions on the Series X profile at native 3840×2160, all
file-logged in full from launch. Test machine unchanged: Ryzen 9
9950X, RTX 4080 Super 16 GB, 32 GB DDR5, Windows 11, Direct3D 12.
The day's through-line: run 13's streaming wait was chased down the
landing path, two title-memory guards landed, and the fork became
playable in the owner's hands.

### Run 14 — the queue, measured

Build 12. ~39 minutes in-world, ended at the session cap; no crash.
Five frame-rate polls: presented settled at ~10.7–11.3 FPS (rendered
~10.2–11.1), frame time ~81 ms; host memory 8.5–9.6 GB, under the
fork's 16 GB working cap. The run's stream log held 97,530 requests:
mean request total 5,858 ms, of which enqueue→start was 5,706 ms
(97.4%) and service 152 ms — the wait is queueing, not reading.
BCPack refusals: 1,883, all in the first ~13 minutes of streaming.

### Run 15 — a crash inside the known window

Build 11. Crashed about 12 minutes in-world; one minidump kept. The
dump's signature matches the intermittent fault tracked here as
Family A — an access-violation read at a fixed offset inside a
64 KiB-aligned block, in the C runtime's copy routine — the same
family as runs 1, 4, 11 and 12b′. Before the crash the session sat
in the ~10–11 presented FPS band. Family A remains latent; it is
not fixed.

### Run 16 — first session past the crash window

Build 17, the first carrying the two title-memory guards (G1/G2,
landed that day — see the README's change list). The session ran
past the 11–13-minute window in which runs 11, 12b′ and 15 crashed,
with no crash: the first guarded session to clear it. The stamped
wait split held at ~90% before the bytes land.

### Run 17 — the walk test

Build 17. The scripted walk test completed in-world — the second
clean session on the guards build, and the run that established
walkable free-roam ahead of the owner's hands-on sessions. Wait
split ~93% before the bytes land.

### Run 18 — the split holds

A further measurement session in the run 13 line: the stamped split
of the streaming wait again put ~93% of it before the texture's
bytes land.

### Run 19 — the stream-log overwrite, root-caused

This run's log forensics found why per-request stream lines went
missing in earlier sessions: the lines were written to a file
shared across runs, and a later phase overwrote earlier runs'
lines. Fixed by giving each run its own stream-log file
(`68f2a1b7`); verified in run 20. Its own stamped split was the
highest of the series: ~97.5% of the wait before the bytes land.

### Run 20 — the fix, verified by arithmetic

With per-run stream-log names, the run's stream lines reconcile
exactly: 23,968 lines = 15,720 W lines + 8,248 F lines, nothing
overwritten. Wait split ~93.7% before the bytes land.

### Run 21 — the guards' first long session

Build 17, both title-memory guards in. Full 40-minute session.
Neither guard fired once in the whole log (0/0) — recorded as
measured: the paths they protect were not exercised, not that the
faults are gone. The machine was not the bottleneck: CPU 22.4%
across the session, disk queue mean 35.2, and on the stream side
the read phase accounted for 97.3% of stamped request time while
the wait before it stayed ~97% of the total.

### Run 22 — the split holds again

Another measurement session in the same line: stamped split ~93%
of the wait before the bytes land.

### Run 23 — the owner's playthrough

The owner played this session hands-on: prison prologue, corridor,
the full conversation with the NPC Yolanda, and the exit cutscene,
settling at ~10–11 FPS in real play — the session behind the
README's "Playable" verdict. It also closed a false alarm: a
report that presents had "frozen at 17" was traced to a
power-of-two logging artifact in the present counter, not a stall.
The session ended at its cap while the owner was playing.

### Run 24 — a clean 40 minutes at default configuration

A default-configuration stability run: the full 40 minutes, no
crash, ended at the cap; the presented rate settled at a ~10 FPS
late plateau. Final texture-wait readout: 2,740,049 textures shown
from memory at a 302 ms mean; the waited class held 23,794 samples
at a 26,699 ms mean, with ~93.3% of the stamped wait again before
the bytes land. The session's first save-checkpoint write was
caught and preserved as a checkpoint save for later sessions.

Across runs 13–25, every stamped session puts ~86–98% of the
streaming wait before the texture's bytes land. That consistency
is what moved the work from the fill path to the delivery path —
the queue measurements in runs 29–34 below.

## Runs 25–34 — November 28–29, 2026

Ten sessions (run 26 splits into four lettered attempts) on the
Series X profile at native 3840×2160, all file-logged in full from
launch. Test machine unchanged.

### Run 25 — the 70% save, driven by the owner

~18 minutes in-world free-roam in open-world Leonida on a community
70% save — deployed that evening from the community save share and
verified byte-exact against the source — no crash, ended on the
owner's word. In-world frame rate over 194 samples: **mean 7.6 FPS,
median 6.9**, last-50 mean 5.3 in the densest traffic. Median frame
145.7 ms. This is the honest Series X dense-city figure for this
build generation, and the baseline the current texture-delivery
work is measured against. One visible artifact from this session —
an explosion rendering wrong — was later shown to be
geometry-shaped, not corrupted texture bytes; it is tracked with
the rendering work, not the texture path.

### Run 26a — stalled before the world

The first verification attempt for the sync-class and readback-pool
work never entered the world: after the account-picker press it sat
in a static title state — texture arrivals frozen at exactly 3,889,
generated frame rate 0.0 throughout, process memory collapsing. It
was ended externally after ~23 minutes; no crash. Not a
verification: no in-game sync samples exist in it. The cause
surfaced in run 26b.

### Run 26b — same stall, cause found

The second attempt stalled identically (arrivals frozen at exactly
4,000; one picker press changed nothing). Comparing launch flags
across the night's evidence found a clean correlation: both
stalled runs launched with the Series S console flag, while every
in-world run of the night used Series X. Later runs returned to
Series X and entered the world normally.

### Run 26c — sync classes verified; the pool's off leg; one freeze

In-world on the verified build. The session's copystat intervals
verify the pipeline-sync flag classes in-game: 0 syncs answered
with a full drain, and the cache-only invalidate class answered
with no drain throughout — in that scene, all steady-state sync
traffic was the cache-only class. This run is also the readback
pool's OFF leg (table under run 26d). It froze once, abruptly,
with no minidump and no crash signature; that freeze is
unexplained and remains open.

### Run 26d — the readback pool A/B; the RT builder armed

The same pair A/B-tested the readback pool on the same scene:

| | Landings | Buffers created | Reused | Failures | Allocation total | Worst single |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Pool off (26c) | 2,048 | 2,168 | 0 | — | 3.46 s | 21.6 ms |
| Pool on (26d) | 26,960 | 56 | 28,758 | 0 | 38 ms | 5.0 ms |

Landing throughput roughly tripled. The pool was adopted as the
`scripts/play.ps1` default.

Run 26d also ran with the BVH structure builder armed from launch
(`VICTORY_BVH_BUILDER=1`). The log records the builder engaged —
"structure builder runs: all programs have host pipelines,
pipelines=53" — with repeated structure-store lines through the
session. The owner rated it the best-looking session of the
evening, and the NPC Yolanda rendered as a whole character for the
first time. Some textures still disappeared and reappeared during
the session; the builder's consumers (resolve, ray activation)
were not yet on.

### Run 27 — a crash in the new census instrument, root-caused and fixed

The first run with the API slot census on crashed deterministically
at startup, twice: an access violation reading `0x300000048`, about
two seconds after title start. Root cause: the census's counting
trampoline assumed the first argument register always holds the
interface pointer; for methods that return a struct by value, that
register is the caller's hidden return buffer instead. The fix
gives the census a second trampoline shape that recovers the
interface through the correct register, applied to exactly the
slots that need it. A scan of the whole API surface found three
affected device slots: `0xc8`, `0xd0` and `0x360`. Verified in
run 28V below.

### Run 27b — the census-off A/B

Same stack as run 27 with the census off, everything else
identical: it booted healthy and reached the title — clearing the
stack's other five commits and leaving the census trampoline as
the sole crasher. The session then parked at a static scene
(frame rate flat at the 120 menu cap, texture arrivals frozen at
2,520) and was ended early by decision once its readout was
banked. It contributed 25,552 stream-log requests from its active
window.

### Run 28 — two parked instances, one signature

Two parallel instances left parked at the picker crashed together
~34 minutes in, both with the same fault: an access-violation
write to address 0 inside generated image code
(`victory-image +0x2215c35`). Neither ever entered the world —
texture arrivals never unfroze. Both dumps carry the null-write
signature pinned in the crash work below.

### Run 28V — the filled census, and 40 clean minutes

The verification run for the census fix, with the census, the wait
probe and the ray-tracing census all on. It passed the exact point
that killed run 27 within the first minute and ran the full
40 minutes in-world with **zero crash, panic or Breakpad
signatures** in its 448,091-line log. Final census print,
cumulative for the session:

| Interface | Calls | Slots used |
| --- | ---: | ---: |
| Device | 450,370,258 | 35 |
| Command list | 982,634,787 | 50 |
| Resource | 18,955,743 | 5 |
| Command allocator | 2,489,772 | 3 |
| Command queue | 762,399 | 5 |
| Fence | 344,348 | 2 |
| Root signature | 34,556 | 2 |
| Descriptor heap | 20 | 2 |
| Pipeline state | 53 | 1 |

The three struct-returning device slots that crashed run 27 were
counted safely all session: slot `0xc8` 157,991 times, slot
`0x360` 88,438 times, and slot `0xd0` — `GetCustomHeapProperties`,
the exact call that killed run 27 — 3 times.

The wait probe counted **400,539 waits, every one with comparison
code 7**: a mask-dropping defect in the wait path exists in code,
but it did not fire once in 400,539 waits this session.

The ray-tracing census, with the builder off, is the baseline for
the RT work: the title attempted 1,714,618 builder-stage calls
(0 ran), 13,365,458 resolves (0 ran) and 19,540 ray activations
(0 ran); reads by address were served 309,301 of 309,301. In-world
frame rate across the session's polls: 6.5–10.8 FPS, closing at
7.8–7.9.

### Run 29 — the heap-sync costing

A costing run for the descriptor heap-sync pass (1,514 samples):
pass total median 16.86 ms/frame. The split: asking (taking)
7.76 ms, reading-and-comparing 1.67 ms, making 6.20 ms. The mirror
work proper — reading + making — medians 7.97 ms/frame, above the
5 ms gate set for it, so mechanism work on the pass is justified;
and the asking component is as large as the mirror work itself.
Frame rate slid across the session's polls from the 7.5–9.7 band
to 6.0–7.0. Clean end at the 40-minute cap, zero crash signatures.

### Run 30 — read ordering works; the queue is the wait

The DirectStorage ordering run (merge ordering on; 122,139
requests parsed). Ordering measurably works on its own metric:
total seek distance in started order was 71.6% lower than the
enqueue-order counterfactual on the same requests. It did not
move the wait: queue wait (started − enqueued) averaged 4,271 ms
against 78 ms of service — ~98% of a request's life is spent
waiting to be picked up. Merging shows no evidence of firing at
scale. The log carried no waited-texture summary lines, so no
waited-texture saving is claimed from this run. Peak memory
15.2 GB, under the 16 GB cap. Clean end at the cap.

### Run 31 — the fine-grained sync A/B: ruled out

The same costing with fine-grained sync on (2,572 split samples):
mirror work moved only 7.97 → 7.46 ms while the pass total
regressed 16.86 → 20.82 ms and asking rose to 11.60 ms.
Fine-grained sync does not win, and widening the sync parallelism
is ruled out with it. In-world frame rate held ~4.2–5.1 FPS.
Clean end at the cap, zero crash signatures.

### Run 32 — the asking split, instrumented

An instrumented run built to split the asking cost three ways
(lock hold / journal / kernel query). It settled at ~5–6 FPS and
ended clean at the cap. The first readout pointed at the kernel
write-watch path, but a later audit found the lines quoted were
not the heap-sync split line the instrument was built to read —
so the asking verdict stands open, recorded here as unmeasured
rather than decided.

### Run 33 — the ordering A/B, FIFO leg

Ordering off (FIFO), same build as run 32: 89,601 stream requests
in the log's covered window — queue wait mean 5,315.8 ms, service
mean 168.5 ms. In-world frame rate averaged 7.17 FPS across 342
samples. Clean planned end at the readout, zero crash signatures.
Its stream log covers only the first ~6 minutes in-world, which
matters for the comparison in run 34.

### Run 34 — the ordering A/B, ordered leg; verdict undecided

Ordering on: 113,562 requests — queue wait mean 4,847.5 ms,
service mean 80.4 ms. Against run 33 that is ~9% off the queue
wait, and the multi-second pickup wait survives reordering:
ordering is not the lever for the wait. The two legs covered
different in-world windows (run 33's log ~6 minutes; this run
~17 minutes before its cap), so the ordering verdict is recorded
as undecided pending a matched-window control run. One mid-run
memory poll read 17.7 GB before the reading fell back under the
cap by the final poll. Clean end at the cap, zero crash
signatures.

### Crash work — two more families pinned

Minidump analysis of the parked/menu-session crashes from Nov 29
identified two further signatures, both inside generated image
code and both distinct from Family A and from the run 27 census
defect: a **null write** (access violation writing address 0;
3 minidumps, one faulting instruction) and a **breakpoint**
(exception `0x80000003`; at least 9 minidumps, one faulting
instruction). Signatures are pinned; fixes are in progress.
Family A itself remains latent and unfixed.

## Session — Jake play, default config (Nov 29, ~19:11-19:33 MST)
Build 10155c19 (DP5+DP6 landed, gate green), play.ps1 defaults, game from NVMe (D:).
Menus 120 fps. World load at 19:17 MST collapsed to 0.1-5.9 fps (worst frames 12.8 s, 15.1 s), settling 3-4 fps at 250-390 ms/frame. Texlate mean 2,306 ms, median <500 ms, 90% <16,000 ms — textures seconds late (Jake: "GTA 3" look, top-down feel). Queue 4,281-4,693 slots, 48-59 waiting for memory. Verdict: instruments build is correct, not fast; Tier 0 config never applied. Session killed by Puff after readout captured, on Jake's go.
Also fixed en route: victory.toml game_dir pointed at the G: spinner copy; shader preload crawled ~4 s/file. Now D: (NVMe).

## Session — Jake play, Tier 0 config (Nov 29, ~19:34 MST onward)
Same build; -More: PORT_JOURNAL=1, SKIP_PIPELINES=decal-defrag+heat-haze, TEXTURE_STAGE_MS=16, TEXTURE_CATCHUP=0, CARD_BUFFERS_MIN_KB=256, MAP_THREADS=1.
Visuals materially better (Jake + panel photo: full textured scene). Texlate mean 1,339 ms, median <250 ms, 90% <4,000 ms. Driving fps 1.3-4.6 (Jake: 2-6). Frame split: kernel/guard 96.87 ms, journal/notes 34.13 ms, hold 13.79 ms; guard lock 220.90 ms over 1,106 holds; panel submit 138.1 ms of 175 ms frame; private 31.7 GiB (over cap; PORT_JOURNAL stays off for play). Defects logged in triage: disco arms, sky flashing, black ground banding, car texture churn. Verdict: fidelity lane works; the frame is submit/guard-bound — Brief 66 lane (protect-outside-lock, fault spin, refresh memo) is now the top queue.

## Session — Jake play, FPS build (Nov 29, ~20:14-22:03 MST)
FPS build (uncommitted on 10155c19): PROTECT_OUTSIDE, FAULT_SPIN, REFRESH_MEMO, all default-off, run with Tier 0 config minus PORT_JOURNAL. Exe 26,223,616 B, sha256 0FC06965...
Settled gameplay ~6-7 fps (254 in-world Meter samples, tail 5.6-7.0 fps, 143-177 ms/frame) vs Tier 0's ~4.3 settled mean — real but modest gain. PROTECT_OUTSIDE verified live: 133-134.5 protections/frame outside the lock, 0.8-1.5 fell back. REFRESH_MEMO verified useless in-world: ~6,170 asks/frame, 0 served from the memo, ~5,000 found nothing new the long way at 36-44 ms/frame. Texlate improved: mean 951 ms, median <166 ms, 90% <2,000 ms. Frame decomposition: submit prep dominated by lists' steps 95.1 ms; host copy paths ~92 of a 104 ms main slice (preparing copies 60.0 ms + copy-back 32.0 ms); GPU idle 60.8 ms/frame — the frame is host-CPU-bound. Private 31.0 GiB (over the 16 GiB cap), card 15,065 MB in use vs 15,012 MB budget. Disco speckle on arms persisted.
Session ended in a spin-stall: frame production froze at 03:58:31Z (Meter 254) while host threads kept burning CPU (+172.6 s in 20 s); no crash lines. Stall is the top suspect to dissect before the next build (two of the three fixes are spin paths; both spins are nominally bounded). Jake called dump-then-end at 22:01 MST: the comsvcs full dump wrote too slowly (~14 MB/s, 1.47 GB partial kept at D:\hang-fps-1129.dmp) and was cut so the slot could free; PID 17500 killed 22:03 MST, slot verified free. Windows memory compression checked the same hour: already OFF on this machine — that Whiplash lever is not available here.

## Session — Jake play, PID 35388 (Nov 29 22:17 MST – Nov 30 ~00:09 MST)
Jake-session launch of D:\Victory-4080Super\target\diag\victory.exe against the NVMe game tree (D:\GTA6.Xbox.v1.0.2.1-), command line verified repeatedly by the night queue. NO file log exists for this session — no readout was captured, and no fps is claimed for it. The queue polled it without disturbing it: private bytes oscillated ~32.1–32.8 GiB across the polls (final reading 35,211,309,056 bytes, ~32.79 GiB — over the 16.0 GB cap as a private-bytes reading), handles flat ~4,467–4,474, CPU actively accumulating throughout. The process ended between 00:08 and 00:09 MST (total age ~112 min, past the 40-min cap — recorded only; the queue does not kill Jake's own sessions). Exit reason unknown from our side: with no file log there is no crash evidence either way.

## Run — D1a′ patched-counter launch (Nov 30, ~00:15 MST)
Queue launch, D1a manifest on the patched gate build (D:\Victory-4080Super\target\diag\victory.exe, 26,223,616 bytes, HEAD ae9f9540 lineage, gate green): BVH_BUILDER=1, BVH_QUARANTINE=sizes, RT_RESOLVE=0, ACTIVATE_RAYS=0, BVH_TRACE=1, SLOT_CENSUS=1, PORT_JOURNAL off, game from NVMe via -Exe. Verified in preload: victory.exe PID 44604, Console session 1, ~5.8 GB, gamerund1ap.log growing (4,416 bytes at 00:16 MST). No readout is claimed in this entry: as of the 01:52 MST tick the desktop held multiple victory.exe sessions the queue did not launch (mixed C:/D: exes, G: game path), so the queue stood off per desktop etiquette and the D1a′ late-copy verdict remains uncaptured. Drafted at closeout per the standing rule; push with the next approved landing batch.
---

## Epoch-cache re-measure — 2026-12-12 (FINAL entry for this fork)

Run: main 52644a58, EXE 21,194,240 bytes, launched 10:17 MST, account picker cleared ~10:30 MST. Snapshot gamerun-b118-epoch-snap.log, 46,206,788 bytes; settled stats computed over in-world windows ending 18:43:42Z (242 host fps samples, 1,209 ListViews counter samples).

**Verdict: PARTIAL SUCCESS.** The epoch cache's reset/invalidation half worked; the make half did not, and settled fps did not measurably move.

- Recording resets/frame: ~4.9–5.0, vs 76 baseline (Brief 118 measurement, Dec 8) — down ~94%.
- Makes/frame: ~17,208–17,540 across 30 s / 60 s / 120 s windows, vs 23,965 baseline — down ~27%.
- Cache hits: ~41,123–41,797/frame — the epoch cache is active and serving.
- Per-make cost rose: ~4.15–4.19 µs/make vs 2.75 µs baseline, so total make work is flat: ~71.6–72.8 ms/frame vs 65.83 ms/frame baseline.
- Settled fps (last 60 host samples): mean 6.40, min 5.4, max 7.0 — vs baseline 6.1–7.3. NOT measurably up.

Success criterion (makes near zero on steady frames + settled fps measurably up) was NOT met. Makes are not near zero on steady frames.

This is the final RESULTS entry for Victory-4080Super. All further build work, results entries, and status documentation belong to the new fork, Victory-Hyperbuild.
