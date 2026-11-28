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
