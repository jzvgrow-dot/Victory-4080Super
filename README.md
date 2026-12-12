# DEPRECATED — this fork is closed

**Development has moved to [Victory-Hyperbuild](https://github.com/jzvgrow-dot/Victory-Hyperbuild).** This repository is kept for history only; no further development happens here. The final entry in this fork's RESULTS.md is the Brief 118 epoch-cache re-measure closeout (Dec 12, 2026).

---

# Victory-4080Super

A fork of [Vice-Tay](https://github.com/TaynanGT/Vice-Tay) aiming to be the one repo for both AMD and NVIDIA cards — developed and measured on an RTX 4080 Super (Ryzen 9 9950X, 32 GB DDR5), targeting a stable 30 FPS on that rig. The AMD side is a carry and compatibility aim: there is no AMD hardware in the test rig, and no AMD performance is claimed anywhere in this README — every number below was measured on the NVIDIA machine.

It follows Vice-Tay's `main` up to `2776268` (Nov 27, 2026) and adds the optimizations below. License: GPL-3.0.

## State of this fork

**Run on real hardware — best measured session Nov 27, 2026.** Run 9 (build `886e7fa6`, full shader preload, frame generation off, 3840×2160 render-only): **36.2 rendered FPS** in the credits sequence, **38.1 rendered FPS** in-world over the night city (1% low 28), **peak 45** — above anything the tracked community forks have published (PortWatch's leaders sit at 20–22 rendered FPS). The session ran ~87 minutes and ended by the owner's choice, not a crash. Full readings, configuration and method: [RESULTS.md](RESULTS.md).

**One day of work.** On the morning of Nov 27, 2026 this fork's first measurements were 3.5–3.9 FPS in the open world and a crash ~13 minutes in. By that night — a wholesale merge onto the newest community base, a day of landed fixes, and ten measured sessions — run 10 (build `32a861c0`, translator 16) held a **sustained ~40 rendered FPS plateau** at 3840×2160 (readings 40.9 / 38.4 / 40.1, 1% lows 29–31, peak 44), 36 minutes, ended by choice, with its complete session log archived and its texture-streaming diagnosis written up in [RESULTS.md](RESULTS.md).

**Stability milestone — Nov 28, 2026.** Run 13 (build `a5ad07e0`, default configuration, 3840×2160, frame generation off) ran **5 hours 34 minutes** in-game and was ended by choice, with no crash — the longest session recorded on this fork. Two test runs on the previous builds had crashed ~11 minutes in (runs 11 and 12b′; minidumps kept, diagnosis in progress); on this build they did not recur. The session was an unattended soak, run to prove uptime; the fork's measured frame rate is the runs 9–10 plateau above. What changed on the way here: the wholesale merge onto the newest community base on Nov 27, then a measured landing series — texture-queue fairness with a priority class for partly-shown textures, memory accounting moved to the dispatch layer, and instrumentation that split the streaming wait in two. Full readings, including the split: [RESULTS.md](RESULTS.md).

**Playable — Nov 28, 2026.** The fork is playable start-to-finish through the
opening: prison prologue, corridor, a full conversation with the NPC Yolanda, and
the exit cutscene, played hands-on by the owner on the 70% save. In the owner's
words: "Officially fully playable. Not all close to stable, but playable." That
session ended at the session cap, not in a crash. Walkable free-roam in the open
world was already proven in runs 16–17 and in the owner's own sessions.

**Measured honestly — the two profiles differ.** The ~40 rendered FPS plateau in
runs 9–10 above is the Series S profile in the scenes measured there. On the
Series X profile at native 3840×2160 in dense city traffic, run 25 (Nov 28,
~18 minutes in-world, free-roam) measured a mean of 7.6 rendered FPS, median 6.9;
runs 28V–34 on the current build lineage sit in the same ~4–11 FPS in-world band.
No resolution cuts are used to reach any number in this README. Closing the
Series X gap — texture delivery and the per-frame copy/asking costs underneath
it — is the current work, and [RESULTS.md](RESULTS.md) carries the measurements
that locate it.

**Stability record, stated as measured.** Run 28V ran a full 40 minutes in-world
with zero crashes on the current build lineage, and runs 29, 30, 31, 32, 33 and
34 each ended clean — planned ends, zero crash signatures in their full logs.
Against that: run 26c froze once with no minidump (unexplained, still open), and
two crash families in parked/menu sessions have been identified from minidumps —
a null write and a breakpoint, both inside generated image code; their signatures
are pinned and fixes are in progress. The long-standing intermittent fault known
here as Family A remains latent and is **not** claimed fixed.

**Nov 29 — the Series X frame, decomposed.** Three owner-played sessions on
build `10155c19` (full detail in [RESULTS.md](RESULTS.md)): default
configuration settled at 3–4 rendered FPS in-world; the Tier 0 configuration
(skip-pipeline hashes, texture staging and card-buffer tuning) settled at a
mean of 4.34 FPS; the FPS build — three submit-path fixes (protect-outside-lock,
fault spin, refresh memo), each behind a default-off switch — settled at
~6–7 FPS. The frame is host-CPU-bound, not GPU-bound: the card sat idle
60.8 ms per frame while the host spent 95.1 ms in the command lists' steps,
60.0 ms preparing copies, 32.0 ms on copy-back and 21.6 ms on write-watch
asking, with the guard lock held 220.90 ms across 1,106 holds in the Tier 0
session. Private memory in these sessions read ~31–32 GiB, over this fork's
16 GB target cap; which counter that cap is judged against is still an open
decision, so the readings are reported as measured, not as a verdict.

**BCPack refusals — the disco-speckle defect, first step landed.** This tree
refuses BCPack decode requests it cannot serve from a local tables file, and
the unfilled destinations get sampled as whatever texture was expected —
visible in-game as multicoloured speckle on skin and sleeves. In the Nov 29
FPS-build session the refusal counter summed to 12,694 refused requests and
377 MB of destination left unfilled, with 0 filled. The first step landed
Nov 30: `VICTORY_BCPACK_FILL` (default off) writes per-format neutral blocks
into refused destinations instead of leaving stale data in place. Real decode
— from the local tables file named by `VICTORY_BCPACK_TABLES`, kept outside
this checkout per the asset policy — is the follow-up.

**Nov 30 — instruments landed, no frame-rate claim attached.** Landed on
`main` with CI fully green: the Brief 73 DirectStorage occupancy stamp, the
Brief 82 PrepWrites gather and noting-CPU counter, the Brief 80 Step 0 split
of the copy-back counter by charge site (relay land / settle / settle stale),
and a texture-spare cap under local VRAM budget pressure
(`VICTORY_HEADROOM_SPARES`, default off, arrived as PR #1). These are
measurement and enablement steps: the pipeline machinery the next A/Bs
exercise (thin recording, joined submission parts, the port guard, the relay
copy-back lane) is already in this tree — what has been missing is the
measured on/off comparisons, and those are the current queue (Briefs 80–83).

The open problem is streaming coherence, not frame rate: in streaming moments the world can be absent around the camera and the 1% low falls to single digits, and the title's memory grows unbounded (23.2 GiB private, 46.5 GiB commit at session end) toward the machine's commit ceiling. The wait is now located: ~91% of it elapses before a texture's bytes land, so the queue works the landing path — the title's submission cadence and the DirectStorage delivery underneath it. The title-memory budget waits on a measured curve from the dispatch-layer accounting.

Test machine: Windows 11, Ryzen 9 9950X, RTX 4080 Super 16 GB, 32 GB DDR5.

## What this fork changes over upstream

**Write-marks.** The layer compares about 375 MB of game memory every frame across ~7,024 declared ranges to find what the guest wrote (12.6 ms, 29.9 MB copied back per frame on the Series S baseline) — CPU work inside the 33.7 ms preparing window. This fork flags the 64 KiB pages actually written and compares only those. It is a small, targeted win: only one declaration site (`memory.rs:813`, the RT-builder size outputs) can ever use it, and only after a fix for stores through root views, which currently go unmarked.

- Landed in the tree, off by default. It only takes effect once ranges are declared via `gpu_writes_marked` — that activation is validated with a three-run procedure (OFF baseline, check run, ON) before it is trusted. The check run must show memory actually skipped, or it proves nothing.

**Windows CI.** Every push to `main` builds the diag and release binaries on Windows, so the fork is proven to compile.

**Pipeline-sync flag classes.** A cache-only invalidate from the title no longer
pays for a full drain. Verified active in-game (run 26c): across the session's
in-world copystat intervals, sync requests split as 0 answered with the full
drain and the cache-only class answered with no drain — in that scene, all
steady-state sync traffic was the cache-only class.

**Readback pool.** Readback buffers are pooled and reused instead of allocated
per landing. A/B on the same scene (runs 26c/26d): pool off — 2,048 landings
created 2,168 buffers, 3.46 s of allocation in total, worst single allocation
21.6 ms; pool on — 26,960 landings created 56 buffers, reused 28,758, with zero
failures, 38 ms of allocation in total and a worst single allocation of 5.0 ms.
The pool is the shipped default in `scripts/play.ps1`.

**Title-memory guards and the hardening series.** Two guards landed Nov 28:
guest-memory reads in the streaming path go through a kernel copy instead of
borrowing title memory directly (`3abebd31`), and rectangle readbacks check the
source against committed memory before reading it in place (`1e74190f`). In
run 21, the first long session carrying both, neither guard fired once — the
paths they protect were not exercised that session, and that is recorded rather
than assumed. A seven-commit hardening series followed on that base, each commit
with full CI green: whole-rectangle zeroing and per-page zero-fill on fallback
reads, a fix to the minidump exception record (crash dumps written since an
earlier instrumentation change may carry a garbled exception record, so dumps
are triaged by their crash-log lines rather than the record), XMem ledger gap
fixes, a BCPack refusal counter, DirectStorage phase stamps, and
Present/rendered fields on the frame-rate line.

**API slot census and wait probe (diagnostics builds).** Every console API call
is counted per interface slot, and every 64-bit wait's comparison code is tallied.
First filled census: run 28V, 40 minutes in-world — device 450,370,258 calls
across 35 slots; command lists 982,634,787 across 50; resources 18,955,743;
command queues 762,399; fences 344,348. The wait probe counted 400,539 waits in
the same session, every one with comparison code 7. Full tables in
[RESULTS.md](RESULTS.md).

**Ray tracing — in progress, off by default.** The title's BVH structure builder
can be armed (`VICTORY_BVH_BUILDER=1`). In run 26d it ran for a full hands-on
session — the log records "structure builder runs: all programs have host
pipelines, pipelines=53" — and the NPC Yolanda rendered as a whole character for
the first time in that session. With the builder off, the title still attempts
the work: run 28V's census counted 1,714,618 builder-stage calls, 13,365,458
resolves and 19,540 ray activations, all currently dropped. A known size race in
the builder path is being measured before the consumers are switched on; ray
tracing is not claimed finished.

## What's next

One merge at a time, each A/B-measured on the 4080 Super before the next lands:

1. The D1a′/D1b′ patched-counter runs: settle whether the BVH builder's
   size-wait actually removes late copies (the original D1a/D1b gate measured
   a broken counter — of the copies it called stale, the genuinely late ones
   were 1 and 0). The verdict gates the ray-tracing consumers behind the
   builder that already runs.
2. BCPack real decode from the local tables file; the refusal fill above is
   the stopgap, not the fix.
3. The Brief 80–82 enablement A/Bs against the decomposed frame: copy-back
   offload and the relay lane (counter split landed), thin recording with
   joined submission parts, and the port guard for the asking/journal cost.
4. F1 settings-menu parity (Brief 83), then the two pinned crash families in
   generated image code (null write, breakpoint) and the remaining
   submit-path cuts from the queue.

## Credits

- **Jzv** maintains this fork — the merge queue and the tuning for the 4080 Super are his.
- [Vice-Tay](https://github.com/TaynanGT/Vice-Tay) is the base of this fork. GPL-3.0; so is this fork. Upstream's history is kept in the commit history.
- The write-marks work came from [CRAZECRAZE/VIctory](https://github.com/CRAZECRAZE/VIctory/tree/raw-write-marks) (`f5bce0b67a`); its author is kept on the commit. Vice-Tay had removed the probe infrastructure it was written against, so it was re-ported across 9 files here.

---

## From Vice-Tay's README

What follows is Vice-Tay's own README: what the project is, how to build it, and how to run it. Its measurements are on an RTX 4090 / Ryzen 9 9950X3D machine, not this fork's 4080 Super.

# Vice-Tay

**Xbox Series compatibility on Windows, tuned on a GeForce RTX 4090.**

Vice-Tay builds on [VIctory](https://github.com/Marvisak/VIctory) to run an Xbox Series title from your own files. The title's x86-64 code runs on the host CPU. The compatibility layer provides the console APIs it calls and translates its graphics work to Direct3D 12.

[Quick start](#getting-started) · [Measurements](#measurements) · [Measurements on GitHub Pages](https://taynangt.github.io/Vice-Tay/)

## Measurements

The goal is **30 rendered FPS in the open world with correct visuals**. The recorded sessions below used the Series S profile on the indicated revisions.

| Session | Result |
| --- | --- |
| **30-minute playtest** · `bc090416` | Median of **21.1 rendered FPS**. The run covered the prologue and boat section, then continued on foot on the island. |
| **6-minute frame generation test** · `88e80129` | Medians of **22.4 rendered FPS** and **44.9 presented FPS** with 2× frame generation on an experimental build. |

The playtest logged a 17.0 FPS 1% low, a measure of its slowest frames, and peaked at 24.1 GB of private game memory. The frame generation sample used DLSS Quality to scale 720p to 1080p and AMD FSR 3.1.6 to generate frames between rendered frames.

[Playtest measurements](docs/measurements.md#series-s-baseline) · [Frame generation settings and sample](docs/measurements.md#series-s-frame-generation)

**Test PC** · RTX 4090 (24 GB), Ryzen 9 9950X3D, 48 GiB DDR5, Windows 11 Pro x64

<details>
<summary>Full test configuration</summary>

| Component | Configuration |
| --- | --- |
| CPU and motherboard | AMD Ryzen 9 9950X3D (16 cores, 32 threads), MSI MAG X870 TOMAHAWK WIFI (MS-7E51), BIOS 1.A93 |
| Graphics | NVIDIA GeForce RTX 4090 (24 GB GDDR6X, driver 621.40), integrated AMD Radeon Graphics |
| Memory | 2 × 24 GiB DDR5 at 8,000 MT/s, 43.4 GiB visible to Windows, 128 GiB page file |
| Storage | Samsung 990 PRO 4 TB and 2 TB, Samsung 970 PRO 1 TB |
| Display | Samsung Odyssey OLED G8 (G81SF), 3840 × 2160 at 240 Hz |
| OS | Windows 11 Pro 26H2 x64, build 26300.10075 |

</details>

Checkpoint retries worked after the boat ran aground. The HUD, minimap, mission prompts and pause menu were usable along the route.

This clip shows the boat section with the diagnostics overlay. It displays frame times, draw counts, CPU and GPU load, and memory use. Press **F3** to toggle it in a diagnostics build. Press **F1** for the settings menu (`VICTORY_MENU=1` starts it open): while it is open the title sees no gameplay input. Its rows are the run's real settings — the frame-rate line, the F3 panel and frame generation (in a run that started with it) change at once; the rest are saved to `victory-settings.txt` and apply at the next start, and **SAVE AND RESTART NOW** does both at once.

https://github.com/user-attachments/assets/bd07891c-c53f-4f46-9b7e-80463c379b84

[Browse ten screenshots from the Series S playtest on build `672cf831`](https://github.com/TaynanGT/Vice-Tay-Screenshots#readme)

## Getting started

**Requirements.** Windows 10 or 11 x64, an AVX2-capable CPU, a Direct3D 12 GPU with Shader Model 6.6 and mesh shader support, Rust, and MSVC build tools with a Windows SDK. Rust uses the version pinned in [`rust-toolchain.toml`](rust-toolchain.toml).

> [!IMPORTANT]
> Bring your own copy of the title. Keep the executable, game data and derived cache outside this checkout. See the [asset policy](docs/asset-policy.md).
> The runtime reports unverified game and package licences as inactive. A title that requires a verified licence may stop at startup.

1. Clone the repository and copy the configuration template.

   ```powershell
   git clone https://github.com/TaynanGT/Vice-Tay.git
   Set-Location Vice-Tay
   Copy-Item .\victory.example.toml .\victory.toml
   ```

2. Set `game_dir` in `victory.toml` to the directory containing your title files. Build the diagnostics executable and launch the Series S profile with the path to your executable.

   ```powershell
   cargo build --locked --profile diag -p victory --features diagnostics
   .\scripts\play.ps1 -Exe 'D:\victory-data\game\game.exe' -Console series-s
   ```

Use [`Play-VIctory.cmd`](Play-VIctory.cmd) to pass the same options from Command Prompt. Double-click it to enter the executable's path at a prompt. The launcher defaults to full screen, the Series X profile and an automatic GPU preset. **F11** or **Alt+Enter** toggles full screen during play.

For titles that use BCPack, set `VICTORY_BCPACK_TABLES` to the path of a local copy of the [format tables](docs/asset-policy.md#bcpack) you are authorised to use.

If the title reaches the menu but stops at world load, verify your title files before changing graphics settings. Compare the full file hashes against a trusted manifest for the exact release you own, using the algorithm listed in that manifest. An archive with missing or zero-filled data can still have the expected size. Re-copy any mismatched files from your verified source and check the hashes again before launching.

| Option | Use it to |
| --- | --- |
| `-Console series-s` | Select the lighter console profile used in the sessions above. |
| `-Machine 4090` / `-Machine 4070` / `-Machine 7900xtx` | Select a GPU preset explicitly. See the [RTX 4070 test notes](docs/rtx4070-performance.md). |
| `-Machine 4070tisuper` | The RTX 4070 Ti SUPER (16 GB) preset, asked for explicitly. With Resizable BAR on, it moves up to 4 GB of shader-read windows from RAM into the card's memory. Also [measured on an RTX 5080 with eight cores](docs/rtx5080-16gb.md), where it ran one scene at 27 fps against 16 with the RTX 4090 settings. |
| `-Machine laptop` | Try the [16 GB NVIDIA laptop preset](docs/laptop-16gb.md), measured on one RTX 3050 laptop. |
| `-Machine 3060` | Try the [six-core, 16 GB NVIDIA desktop preset](docs/rtx3060-16gb.md), measured on one RTX 3060 12 GB / i5-12400F PC. |
| `-Safe` | Launch with the conservative settings when investigating a graphics or stability issue. |
| `-Windowed` / `-NoPanel` | Start in a window or hide the diagnostics overlay at launch. |
| `-RayTracing` | Enable the structures needed for the title's ray-traced indirect lighting. |
| `-Fsr4K quality` / `-Dlss4K quality` | Upscale to 3840 × 2160 with PC FSR or DLSS on Series X. |
| `-FrameIntervalMs 16.67` | Set the frame interval in milliseconds. Use `0` to remove the limit or omit the option to keep the title's setting. |
| `-WarmPipelines` | Warm pipelines used in previous runs before starting the title. |
| `-Build release` | Use the executable built with `cargo build --locked --release -p victory`. The overlay requires a diagnostics build. |

<details>
<summary>PC upscaling and Series S frame generation</summary>

The Series X 4K profiles support `quality`, `balanced` and `performance` on
build 1.0.2.1. They render at 2560 × 1440, 2258 × 1270 and 1920 × 1080
respectively. For Series S, use `-Dlss` or `-Fsr` with the same three
presets to keep the console profile's output size. These presets set the
render scale, including when used with `-Machine laptop`.

For FSR, point `VICTORY_FIDELITYFX_DIR` or `[paths].fidelityfx_dir` at the
folder containing `amd_fidelityfx_upscaler_dx12.dll`. The 4K mode prefers
FSR 4.1.2 and uses 3.1.6 when that is what the adapter supports. In Series S,
pass `-More @{VICTORY_FSR4_SERIES_S='1'}` to prefer FSR 4.1.2 on a supported
adapter. Series S uses FSR 3.1.6 by default. Both profiles can use FSR when
DLSS fails.
For DLSS on an RTX card, get `nvngx_dlss.dll` from the NVIDIA DLSS SDK.
Set `VICTORY_DLSS_DIR` or `[paths].dlss_dir` to its folder, or put the DLL
beside `victory.exe`. Some drivers ship without this library. Vice-Tay
checks for it before initializing NGX and uses the configured FSR
fallback when it is missing. `VICTORY_DLSS_NO_UPDATE=1` uses the installed
selection without an NGX update. [AMD FSR SDK](https://gpuopen.com/amd-fsr-sdk/) ·
[NVIDIA DLSS SDK](https://github.com/NVIDIA/DLSS)

As an alternative to direct NGX DLSS, point `VICTORY_STREAMLINE_DIR` or
`[paths].streamline_dir` at a folder with `sl.interposer.dll`,
`sl.common.dll` and `sl.dlss.dll` (from [NVIDIA's Streamline SDK](https://github.com/NVIDIA-RTX/Streamline)).
Streamline DLSS is tried first when its folder is configured, direct NGX
next, then FSR. Note: the title's upscaling dispatch carries no camera
matrices, so Streamline runs with identity matrices there — the desktop
recorded-video A/B against direct NGX decides whether that is visually
correct, so treat this option as experimental until that check lands.

For 2× Series S frame generation, pass `-FrameGen` (`VICTORY_FRAMEGEN=1`).
Point `VICTORY_FFX_FG_DIR` or `[paths].ffx_fg_dir` at the SDK 2.4.0
`Kits/FidelityFX/signedbin` folder with `amd_fidelityfx_loader_dx12.dll`
and `amd_fidelityfx_framegeneration_dx12.dll`. If neither is set, the FSR
upscaler folder is used. This uses AMD's analytical
3.1.6 frame generation provider. The provider is chosen at build time:
the default build generates frames with AMD FFX; a `fg-dlssg` build uses
Streamline DLSS-G instead, and the two can never be built together.
`VICTORY_DLSS` is separate — it names the super-resolution preset, not
frame generation. The launch below uses DLSS on an RTX card.

A `fg-dlssg` build generates with NVIDIA DLSS-G through Streamline. It
carries NVIDIA's Streamline runtime in its own package: run
`scripts\stage-streamline.ps1 -From '<Streamline SDK>\bin\x64'` once per
build, and it copies `sl.interposer.dll`, `sl.common.dll`, `sl.dlss_g.dll`,
`sl.reflex.dll`, `sl.pcl.dll` and `nvngx_dlssg.dll` (with `sl.dlss.dll` and
`nvngx_dlss.dll` when the SDK has them) into `target\<build>\streamline`,
refusing any file not signed by NVIDIA. Nothing is downloaded or searched
for at runtime: the build loads that folder (or `VICTORY_STREAMLINE_DIR`,
when set), and NVIDIA's over-the-air plugin updates stay off unless
`VICTORY_STREAMLINE_OTA=1`. The runtime is NVIDIA's, under the license in
its SDK, not this repository's; no DLL enters the repository.

DLSS-G takes depth and motion vectors from the title's own upscaling
dispatch, whichever upscaler serves it: the title's own FidelityFX
upscaler (no PC upscaler selected: frames are generated from the title's
own rendering at its own resolution), PC FSR, or Streamline DLSS SR
(only with `VICTORY_STREAMLINE_DIR` set). NVIDIA DLSS through NGX hands
it nothing, so frame generation is not armed with it. On Series X it is
armed with `VICTORY_FG_SERIES_X=1`, which `play.ps1 -FrameGen` sets when
the build carries the runtime. DLSS-G presents through Streamline's own
swap chain; Reflex low-latency mode is on, and while it generates, the
rendered rate is held at half of `VICTORY_FG_TARGET` (default 120 shown,
so 60 rendered) for a steady shown rate. At most one frame is generated
per real frame — 2x is the cap on Ada, enforced in code from the device's
own `numFramesToGenerateMax` (a device reporting 0 generates none). The
panel and game UI ride inside the colour buffer in this build, so they
are interpolated with the frame rather than composited separately. The F1
menu's frame generation switch applies at the next start; off, nothing is
generated and the rendered rate is not held.

Two numbers are reported for a frame-generation run, never one: the
rendered rate (`RENDER FPS`) and the shown rate (`FG OUTPUT FPS`).

```powershell
.\scripts\stage-streamline.ps1 -From '<Streamline SDK>\bin\x64' -Build diag
.\scripts\play.ps1 -Exe 'D:\victory-data\game\game.exe' -FrameGen
```

```powershell
$env:VICTORY_FFX_FG_DIR = '<SDK signedbin>'
.\scripts\play.ps1 -Exe 'D:\victory-data\game\game.exe' -Console series-s -Dlss quality -FrameGen
```

With neither PC upscaler selected, frame generation uses depth and motion
vectors from the title's native FidelityFX loader. `RENDER FPS` in the
diagnostics panel counts rendered frames, and `FG OUTPUT FPS` counts
swap-chain presentations. The PC FSR bridge follows
[DexNom's implementation](https://github.com/DexNom/VIctory/commit/ab34a8b21477c94da2a6cf07249138e8bc84602e)
through beloooo's port. The frame generation bridge follows
[PastiiJay's DirectX 12 integration](https://github.com/PastiiJay/klbf-lab/commit/793c56c36fda760b027122418b922fc359abf580).

</details>

<details>
<summary>Shader cache and pipeline warm-up</summary>

The launcher pretranslates shaders when it has no completed scan for the current shader cache key and source paths. On Windows it uses `game_dir` when configured and falls back to the executable's directory. The driver may still build pipelines during the first run.

Run these steps separately from the repository root to warm the shader cache and compile pipelines seen in previous runs. Both steps can resume from cached work.

```powershell
.\target\diag\victory.exe shaders
.\target\diag\victory.exe warm --used
```

Pass an archive path to `shaders` to scan just that archive. At launch, `--if-needed` checks file metadata throughout each input directory before reusing a completed scan. On Windows volumes that do not report file change times, it scans the input again. `-SkipShaders` skips pretranslation at launch.
`-WarmPipelines` runs the same `warm --used` command after pretranslation.
When comparing warm-up times, `warm --used --batch-size 80` tests longer batches and
`warm --used --normal-priority` tests normal worker priority. Change one option
at a time. The defaults are 40 pipelines per worker process and idle priority.

The opening's head blend-shape map starts compiling when its pipeline is created. Its dispatch can wait up to two seconds for the result. After a timeout, later dispatches use the pipeline as soon as it is ready. Set `VICTORY_HEAD_MAP_WAIT=0` for the ordinary pipeline schedule and wait budget.

</details>

<details>
<summary>Direct3D 12 Agility SDK on Windows 10</summary>

For a Windows runtime that rejects root signature flags `c00` or `c01`, use the application-local [Microsoft.Direct3D.D3D12 1.620.2 package](https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2).

1. Open the `.nupkg` as a ZIP and copy `build/native/bin/x64/D3D12Core.dll` to `target\diag\D3D12\`. The optional debug layer uses `D3D12SDKLayers.dll` from the same package.
2. Build with the Agility SDK exports enabled.

   ```powershell
   $env:VICTORY_AGILITY_SDK = '1'
   try { cargo build --locked --profile diag -p victory --features diagnostics }
   finally { Remove-Item Env:VICTORY_AGILITY_SDK }
   ```

3. Launch with `scripts\play.ps1`. Keep the `D3D12` folder beside the executable. For a release build, use `target\release\D3D12\` and build with `--release`.

</details>

<details>
<summary>Linux and Proton: a faster wineserver</summary>

Under Proton the title keeps 90,000 to 136,000 mapped views alive and maps or unmaps about a thousand a second. Stock `wineserver` keeps a process's views in a list and searches it from the front on every request, so everything that waits on the server slows down. [`linux/wineserver`](linux/wineserver) builds GE-Proton11-14's `wineserver` with a red-black tree of views and puts it in a copy of the GE-Proton folder, `GE-Proton11-14-viewtree`.

```sh
bash linux/wineserver/build.sh
```

Restart Steam and pick `GE-Proton11-14-viewtree`. GE-Proton's `master` already carries an equivalent change ([`em-fixups/0078-server-store-process-views-in-an-rb-tree.patch`](https://github.com/GloriousEggroll/proton-ge-custom/blob/master/patches/wine-hotfixes/em-fixups/0078-server-store-process-views-in-an-rb-tree.patch)); once a GE-Proton release includes it, this build is no longer needed. On one RTX 5080 (Series S profile, the same build and settings), the opening area ran at 2.7 to 4 fps with 190 to 294 ms of copies a frame on stock GE-Proton11-14, and at about 20 fps with 22 to 25 ms on the patched server.

[`linux/play.sh`](linux/play.sh) starts a build cross-compiled with `cargo xwin build --target x86_64-pc-windows-msvc` on GE-Proton11-14's Wine, outside Steam, with the launcher's NVIDIA settings and no network. It uses `GE-Proton11-14-viewtree` when built. The Wine prefix needs Microsoft's `d3dcompiler_47.dll`, because Wine's own compiler rejects the HLSL Vice-Tay compiles at runtime; the script's header shows the `winetricks` line.

```sh
GAME=/path/to/title linux/play.sh series-s
```

DLSS also runs under Proton. Set `PROTON_ENABLE_NVAPI=1` and point `VICTORY_DLSS_DIR` at a folder that holds `nvngx_dlss.dll` (from [NVIDIA's DLSS SDK](https://github.com/NVIDIA/DLSS), `lib/Windows_x86_64/rel`). For example, add `PROTON_ENABLE_NVAPI=1 VICTORY_DLSS=quality VICTORY_DLSS_DIR="Z:/path/to/dlss"` to the launch options. On one RTX 5080 (Series S profile, GE-Proton11-14-viewtree, NVIDIA 620.73.04, DLSS 310.9.16), the log showed `NVIDIA DLSS serves the title's upscaler` and `DLSS: 1000 frames evaluated` at 1280 × 720 to 1920 × 1080; on that setup NGX found the driver's files through the environment at `/run/host/usr/lib/nvidia/wine` and turned its updater off under Wine. In two short runs on that machine in the opening area, the in-world median was 19.8 fps (7,233 draws a frame) with the title's own upscaler and 22.8 fps (7,019 draws a frame) with DLSS Quality, and the copies 27.5 and 18.5 ms a frame: DLSS replaces the title's own upscaler passes, along with the copies of their results.

</details>

## Known problems

- **RDNA2 world-load resets on Windows 11.** The AMD launcher profile defaults to relay mode 0 on the RX 6700 XT with drivers 32.0.21045.26001 or 32.0.32029.2010 on LTSC, and on the RX 6900 XT with driver 32.0.21045.29003 on all Windows 11 editions. The launcher accepts an explicit relay mode through its settings override. See the test reports in [#138](https://github.com/TaynanGT/Vice-Tay/issues/138).
- **Frame time.** The 30-minute run recorded a median frame time of 47.3 ms, with 33.7 ms for CPU-side submission preparation and 12.6 ms for GPU read-back. [Frame breakdown](docs/measurements.md#series-s-baseline)
- **Memory pressure.** The five-minute overlay session peaked at 27.1 GB of private game memory. Low free RAM can lead to paging and long stalls. [Memory findings](docs/findings-rtx4090.md)
- **Rendering.** Colour banding, flat-colour surfaces, blocky clouds and reflections, and missing or incorrect shading remain visible in some scenes. Ray-traced indirect lighting requires `-RayTracing`.
- **GPU timing.** Series S game logs report GPU time near zero. The diagnostics overlay reads GPU load from Windows when those counters are available. [Overlay details](docs/this-fork.md#playing)

For banding that varies between launches, add `-More @{VICTORY_RTV_FORMAT_LOG='1'}` to the diagnostics launch. Compare the `RTV format check` totals and `RTV format mismatch` examples at the same checkpoint in both runs.

[Report a performance or rendering issue](https://github.com/TaynanGT/Vice-Tay/issues/new?template=performance-or-graphics.yml)

## Development and testing

- **Loader and runtime.** `victory-loader` maps the title executable. `victory-hle` supplies the console services it expects. [Architecture](docs/architecture.md)
- **Graphics.** `victory-gpu` maps console command lists and resource views to host D3D12. `victory-shader` recompiles shaders, including Xbox wave64 programs on NVIDIA hardware. Vice-Tay reclaims temporary resource views when the GPU finishes using them, reducing dropped draws when the descriptor heap fills. [Changes in Vice-Tay](docs/this-fork.md)
- **Verification.** CI runs Clippy, the workspace tests in default and diagnostics configurations, and the asset policy check. Performance changes are compared on the same route, build base and session length. [Test procedure and run logs](docs/tests.md) · [CI workflow](.github/workflows/ci.yml)

See the [upstream usage notes](docs/README-fxceless.md) for additional commands and [frame replay](docs/replay.md) for capturing and replaying a frame locally.

### Testing write marks

With `VICTORY_WRITE_MARKS=1`, translated shaders that store through raw guest addresses, such as the ray-tracing builder, mark each 64 KiB page they write. The runtime then compares only marked pages when it looks for what those shaders wrote. This applies to host copies that shaders cannot also write through a buffer view. The snapshot taken before each submission is unchanged, so this saves the compare and not the copy. The switch is off by default because it has not been run on a GPU. Without it, shaders are translated as before. Turning it on rebuilds the shader cache once.

Run `check` first. It compares everything as before and warns about any changed piece whose page was not marked, which `1` would lose. The `write marks per frame` log line should report 0 such pieces. It also shows how many megabytes `1` would leave out, and how many stay compared because shaders can write those copies through views. A later submission still on the card can cause a false report, so confirm a nonzero count with `VICTORY_RELAY=0` (via `-More`). Then run with `1` on the same save and camera and compare frame times with the switch unset.

```powershell
$env:RUST_LOG = 'warn,victory_gpu::shadow=info'
.\scripts\play.ps1 -Exe 'D:\victory-data\game\game.exe' -Console series-s -RayTracing -Machine 4070tisuper -More @{ VICTORY_WRITE_MARKS='check' }
```

## Credits

Vice-Tay grew out of codec-d's `cool_fox`, which brought NVIDIA work to avatarmanz's VIctory tree. Imported work retains its original authorship and commit references. The [full credits](docs/credits.md) list the contributors in the project's history.

- [Marvisak/VIctory](https://github.com/Marvisak/VIctory) and its contributors built the loader, console runtime, Direct3D 12 backend and shader recompiler.
- [fxceless/victory-fork](https://github.com/fxceless/victory-fork) and its contributors provided the fork history Vice-Tay builds on.
- [avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX) contributed parallel command recording and translation, accelerated submissions, texture uploads on a copy queue and frame replay.
- **codec-d/cool_fox** contributed two-plane composition, fallback heaps, descriptor table plans, residency and fence handling, NVIDIA wave32 lowering, movie uploads and XMA audio fixes.
- [DexNom/VIctory](https://github.com/DexNom/VIctory) contributed ray tracing fixes, cube gradients and sparse textures.
- [Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD) contributed the overlay, ambient lighting work and pipeline workers, with work by romainhedouin.
- [FQY55kai/ZJOU-VICTORY](https://github.com/FQY55kai/ZJOU-VICTORY) and [myokex/victory-amd](https://github.com/myokex/victory-amd) are part of the project's lineage. The latter includes page-view and title-memory work by Spexivus, joroyt, tightfall and Joshua Odom.
- **Geckomacabre** and **cxy0072019-sketch** contributed texture read-back. **meshahid973**, **nullexxx**, **cxy0072019-sketch** and **welisonzika14-jpg** contributed fixes and reviewed changes through Vice-Tay pull requests.
- [ivall/XCL](https://github.com/ivall/xcl) (GPL-2.0-only) served as a reference for title behaviour.

## License

[GPL-3.0-or-later](LICENSE), inherited from VIctory. Vice-Tay is independent of the title's developer and publisher.
