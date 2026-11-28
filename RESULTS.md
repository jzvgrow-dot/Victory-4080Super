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
