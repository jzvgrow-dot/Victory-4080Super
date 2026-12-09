# Starts the title with the settings this fork is played with (README.md, "Getting started").
#   scripts\play.ps1 -Exe <path of your own copy's executable>
# -Safe         without the newer, faster ways (the first thing to try when something is wrong)
# -RayTracing   the title's own ray-traced indirect light: lit interiors, about a third slower
# -Windowed     a window instead of the whole screen (full screen is the default)
# -NoPanel      without the performance panel (on by default, F3 hides it while playing)
# -SkipShaders  start even when the shader cache is cold (otherwise every shader is translated first)
# -WarmPipelines  before launch, warm pipelines used in previous runs
# -Preload      translate every shader first, then start (the F1 menu's PRELOAD SHADERS asks for it with VICTORY_PRELOAD=1)
# -Console      series-x (the default) or series-s: the console the title takes this PC for
# -FrameGen     frame generation: AMD's (Series S), or NVIDIA DLSS-G in a fg-dlssg build carrying
#               NVIDIA's runtime (scripts\stage-streamline.ps1; Series S and Series X)
# -Fsr / -Dlss  PC upscaling in Series S (quality, balanced or performance)
# -Fsr4K        PC FidelityFX at 3840x2160 (quality, balanced or performance)
# -Dlss4K       NVIDIA DLSS at 3840x2160 (quality, balanced or performance); FSR if it cannot start
# -FrameIntervalMs  use a frame interval in milliseconds (0 removes the limit)
# -Build        target\diag (the default, the build all measurements are of) or target\release
# -Machine      auto (the default: by GPU vendor; on NVIDIA, worker counts sized to the CPU and,
#               for a card of 10 to 19 GB, title buffers in the card's memory),
#               7900xtx, 4070, 4070tisuper, 4090, 3060 or laptop
#               (3060: a six-core NVIDIA desktop with 16 GB of RAM and a 12 GB card, docs/rtx3060-16gb.md;
#               laptop: an NVIDIA PC with 16 GB of RAM and a 6-8 GB card, docs/laptop-16gb.md)
# -Family       performance switches still off by default, a family at a time for a play run
#               judged in play (Brief 122): submission, barriers, copy, guard; several build up a
#               ladder (-Family submission,copy). The start names each switch it turns on.
# -More         other settings: -More @{VICTORY_PANEL='1'} or -More @{VICTORY_AMBIENT='1.0'}
# On a smaller NVIDIA PC, compare the same Series S scene after a fresh start
# with one override at a time, e.g. -More @{VICTORY_LAND_THREADS='3'} for
# copy-back work, or -More @{VICTORY_THIN_THREADS='6'} for list translation.
# The F1 menu's saved settings (victory-settings.txt in the repo root) stand in for the options
# above; this script reads them first and reports back what the run starts with (VICTORY_MENU_*).
# Run it from a normal window, not as administrator: the driver then keeps its shader cache elsewhere.
param(
    [Parameter(Mandatory)][string]$Exe,
    [switch]$Safe,
    [switch]$RayTracing,
    [switch]$Windowed,
    [switch]$NoPanel,
    [switch]$SkipShaders,
    [switch]$WarmPipelines,
    [switch]$Preload,
    [ValidateSet('series-x', 'series-s')][string]$Console = 'series-x',
    [switch]$FrameGen,
    [ValidateSet('quality', 'balanced', 'performance')][string]$Fsr,
    [ValidateSet('quality', 'balanced', 'performance')][string]$Dlss,
    [ValidateSet('quality', 'balanced', 'performance')][string]$Fsr4K,
    [ValidateSet('quality', 'balanced', 'performance')][string]$Dlss4K,
    [ValidateRange(0.0, 1000.0)][double]$FrameIntervalMs,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [ValidateSet('auto', '7900xtx', '4070', '4070tisuper', '4090', '3060', 'laptop')][string]$Machine = 'auto',
    [ValidateSet('submission', 'barriers', 'copy', 'guard')][string[]]$Family = @(),
    [hashtable]$More = @{}
)
$preload = $Preload -or $env:VICTORY_PRELOAD -eq '1'
$machineWanted = $Machine
# What the F1 menu saved: its own choices (VICTORY_MENU_...) stand in for this
# script's options, and its switches go over the settings below. An empty
# value unsets a switch.
$menuFile = Join-Path (Split-Path $PSScriptRoot -Parent) 'victory-settings.txt'
$menu = @{}
if (Test-Path -LiteralPath $menuFile) {
    foreach ($line in Get-Content -LiteralPath $menuFile) {
        if ($line -match '^\s*(VICTORY_[A-Z0-9_]+)\s*=\s*(.*)$') { $menu[$Matches[1]] = $Matches[2].Trim() }
    }
}
if ($menu['VICTORY_MENU_CONSOLE'] -in 'series-x', 'series-s') { $Console = $menu['VICTORY_MENU_CONSOLE'] }
$fgWanted = if ($menu['VICTORY_MENU_FRAMEGEN'] -in '0', '2') { $menu['VICTORY_MENU_FRAMEGEN'] } elseif ($FrameGen) { '2' } else { '0' }
$fpsWanted = if ($menu['VICTORY_MENU_FPS'] -in '1000', '120', '60', '30') { [int]$menu['VICTORY_MENU_FPS'] } else { 0 }
$dlssWanted = if ($menu['VICTORY_MENU_DLSS'] -in 'quality', 'balanced', 'performance', 'off') { $menu['VICTORY_MENU_DLSS'] } else { '' }
$resWanted = if ($menu['VICTORY_MENU_RES'] -in '1440', '1080', '720', 'native') { $menu['VICTORY_MENU_RES'] } else { '' }
$settings = @{
    VICTORY_TEXTURE_NO_WAIT = '1'; VICTORY_RELAY = '2'; VICTORY_WIDE_BACK = '1'; VICTORY_CARD_REHASH_RUNS = '1'
    VICTORY_JOIN_COPIES = '1'; VICTORY_INDIRECT_WINDOW = '1'; VICTORY_RELAY_COPY = '1'; VICTORY_CARD_STEPS = '2'
    # The readback pool (Brief 65 A/B, Run 26: allocations per landing fell
    # from 1.06 to 0.006 and total allocation time 91x); unset to disable.
    VICTORY_READBACK_POOL = '1'
    VICTORY_TITLE_PRIORITIES = '0'
    VICTORY_SHOW_AFTER = '1'; VICTORY_AMBIENT = '0.8'; VICTORY_D3D12_DRED = 'faults'
}
$ram = (Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue).TotalPhysicalMemory
$controllers = @(if ($Machine -in 'auto', '7900xtx') {
    Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue
})
$nvidiaControllers = @($controllers | Where-Object { $_.PNPDeviceID -match 'VEN_10DE' })
$hasNvidia = $nvidiaControllers.Count -gt 0
$autoNvidia = $Machine -eq 'auto' -and $hasNvidia
$cardGb = 0
$autoAdds = @{}
if ($Machine -eq 'auto') {
    # Keep the vendor defaults for rendering. The measured machine profiles are explicit.
    $Machine = if ($hasNvidia) { '4090' } else { '7900xtx' }
    # Read the driver key for the detected NVIDIA adapter. Old driver entries and
    # ambiguous adapter selections must not determine the automatic memory profile.
    if ($autoNvidia -and -not $Safe -and $nvidiaControllers.Count -eq 1 -and
        -not $More.ContainsKey('VICTORY_D3D12_ADAPTER') -and
        (Get-Command Get-PnpDeviceProperty -ErrorAction SilentlyContinue)) {
        $driverKey = (Get-PnpDeviceProperty -InstanceId $nvidiaControllers[0].PNPDeviceID -KeyName 'DEVPKEY_Device_Driver' -ErrorAction SilentlyContinue).Data
        if ($driverKey -match '^\{4d36e968-e325-11ce-bfc1-08002be10318\}\\\d+$') {
            $entry = Get-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Control\Class\$driverKey" -Name 'HardwareInformation.qwMemorySize' -ErrorAction SilentlyContinue
            $cardBytes = $entry.'HardwareInformation.qwMemorySize' -as [uint64]
            $cardGb = [int][math]::Round($cardBytes / 1GB)
        }
    }
}

# What -Machine auto adds to the NVIDIA defaults for a card of $CardGb GB and a CPU of $Cores cores.
# - 10 to 19 GB: the memory settings of -Machine 4070 (and, from 15 GB, of -Machine 4070tisuper).
#   Under a 20 GiB budget the defaults leave title buffers under 4 MiB in the PC's memory, where
#   every access a shader makes crosses the bus: 16 fps against 29 on an RTX 5080
#   (docs/rtx5080-16gb.md), 7.4 against 14.7 on an RTX 3080 10 GB (docs/rtx4070-performance.md).
#   Not under -Safe, as in those presets. Smaller cards keep the defaults: the laptop preset
#   that fits them trades other things (docs/laptop-16gb.md).
# - Up to eight cores: those presets' three pipeline workers. The default ten, next to the
#   page-mapping threads, left 125 pipelines unmade at the start of the world on eight cores.
function Get-AutoNvidiaSettings([int]$CardGb, [int]$Cores, [bool]$Safe) {
    $adds = [ordered]@{}
    if ($Cores -le 8) { $adds.VICTORY_PIPELINE_WORKERS = '3' }
    if (-not $Safe -and $CardGb -ge 10 -and $CardGb -lt 20) {
        $adds.VICTORY_CARD_RESERVE_BUDGETS = '1'
        $adds.VICTORY_CARD_BUFFERS_MIN_KB = '64'; $adds.VICTORY_CARD_BUFFERS_MB = '1536'
        $adds.VICTORY_CARD_WINDOWS_MB = '1024'
        if ($CardGb -ge 15) { $adds.VICTORY_WINDOWS_BAR_MB = '4096' }
    }
    $adds
}
if ($Machine -eq '7900xtx') {
    # i9-12900K, RX 7900 XTX, 64 GB: the page-mapping lock was fastest with one
    # thread, and the AMD driver lowers its clocks between submissions.
    $settings.VICTORY_MAP_THREADS = '1'; $settings.VICTORY_CARD_AWAKE = '1'

    # Issue #138: these driver and adapter combinations can reset at world load.
    if (-not $hasNvidia -and -not $More.ContainsKey('VICTORY_RELAY')) {
        $os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
        if (($os.BuildNumber -as [int]) -ge 22000) {
            $ltsc = $os.Caption -match '\bLTSC\b'
            $affected = $controllers | Where-Object {
                $_.PNPDeviceID -match 'VEN_1002' -and (
                    ($ltsc -and $_.Name -match '\bRX\s+6700\s+XT\b' -and
                        $_.DriverVersion -in '32.0.21045.26001', '32.0.32029.2010') -or
                    ($_.Name -match '\bRX\s+6900\s+XT\b' -and $_.DriverVersion -eq '32.0.21045.29003')
                )
            } | Select-Object -First 1
            if ($affected) {
                $settings.VICTORY_RELAY = '0'
                Write-Host "Using relay mode 0 for $($affected.Name) on $($os.Caption) (driver $($affected.DriverVersion), issue #138)."
            }
        }
    }
} else {
    # RTX 4090, Ryzen 9 9950X3D (16 cores of one kind, two caches), 48 GB.
    # NVIDIA sets its clocks by the driver's power mode: no spinner on the compute queue.
    $record, $update, $land = 12, 8, 6
    if ($autoNvidia -or $Machine -eq 'laptop') {
        $coreCount = (Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue |
            Measure-Object -Property NumberOfCores -Sum).Sum
        if (-not $coreCount) {
            # The physical topology is unknown. Use the smaller desktop defaults.
            $coreCount = [math]::Min(8, [Environment]::ProcessorCount)
        }
        $coreCount = [math]::Min($coreCount, [Environment]::ProcessorCount)
        if ($coreCount -le 6) {
            $record, $update, $land = $coreCount, [math]::Min(4, $coreCount), [math]::Min(3, $coreCount)
        } elseif ($coreCount -lt 16) {
            $record, $update, $land = [math]::Min(8, $coreCount), 6, 4
        }
    }
    $settings.VICTORY_THIN_THREADS = [string]$record
    $settings.VICTORY_UNDER_THREADS = [string]$update
    $settings.VICTORY_LAND_THREADS = [string]$land
    if (-not $Safe) {
        # Pages are mapped by several threads only while the title streams
        # (not the default: one run behind it).
        $settings.VICTORY_MAP_THREADS = 'auto'
        # A fill of the constant-buffer ring that a small copy at its place writes
        # into refused the whole submission to the card steps; in list order it is
        # taken (submit thread 104.7 -> 50.9 ms a frame, 12.1 -> 14.3 fps here).
        $settings.VICTORY_PLACED_ORDER = '1'
        # A fill behind a copy at its place reads the copy's source on the card. Without
        # it, a submission whose CPU-side fill depends on such a copy waits for the
        # flights: in play on an RTX 5080, 0.7 submissions a frame refused and waited
        # against 0.13, and frames 1.7 ms shorter (docs/rtx5080-16gb.md).
        $settings.VICTORY_PLACED_FILL_REDIRECT = '1'
    }
    if ($autoNvidia -or $Machine -eq 'laptop') {
        $autoAdds = Get-AutoNvidiaSettings $cardGb $coreCount ([bool]$Safe)
        foreach ($k in $autoAdds.Keys) { $settings[$k] = $autoAdds[$k] }
    }
}
if ($Machine -in '4070', '3060') {
    # Ryzen 7 7800X3D: eight physical cores, versus the 4090 test PC's sixteen.
    # Keep the same rendering profile; spend VRAM on
    # shader buffers before textures consume it. No approximate shader modes.
    $settings.VICTORY_THIN_THREADS = '8'; $settings.VICTORY_UNDER_THREADS = '6'; $settings.VICTORY_LAND_THREADS = '4'
    $settings.VICTORY_MAP_THREADS = '1'; $settings.VICTORY_PIPELINE_WORKERS = '3'
    if (-not $Safe) {
        $settings.VICTORY_CARD_RESERVE_BUDGETS = '1'
        $settings.VICTORY_CARD_BUFFERS_MIN_KB = '64'; $settings.VICTORY_CARD_BUFFERS_MB = '1536'
        $settings.VICTORY_CARD_WINDOWS_MB = '1024'
    }
}
if ($Machine -eq '3060') {
    # i5-12400F (six cores, twelve threads), RTX 3060 12 GB, 16 GB (docs/rtx3060-16gb.md); asked for
    # explicitly, the measurements cover that one machine. The 4070 settings above, with fewer
    # threads for six cores, pages mapped by several threads while the title streams, and up to
    # 3 GB of windows in the card's memory (Resizable BAR) instead of the RAM 16 GB doesn't have.
    $settings.VICTORY_THIN_THREADS = '6'; $settings.VICTORY_UNDER_THREADS = '4'; $settings.VICTORY_LAND_THREADS = '3'
    $settings.VICTORY_WINDOWS_BAR_MB = '3072'
    if (-not $Safe) { $settings.VICTORY_MAP_THREADS = 'auto' }
}
if ($Machine -eq '4070tisuper') {
    # RTX 4070 Ti SUPER (16 GB, DXGI budget about 15.3 GB), Ryzen 7 9850X3D (eight cores), 32 GB.
    # The 4070 profile's threads and card budgets: doubling them (3 GB of buffer copies, 4 GB of
    # windows) took the card from 6.8 to 9.3 GB in the prison walk with the same frames (median
    # 30, p10 27.5) and 2.5 GB more private memory, since a card copy keeps its CPU side in RAM.
    # What the 16 GB card can take instead is the windows themselves, with no CPU side:
    # up to 4 GB of them in card memory the CPU maps. That needs Resizable BAR (the GPU upload
    # heap); without it the setting does nothing and windows stay as on the 4070 profile.
    $settings.VICTORY_THIN_THREADS = '8'; $settings.VICTORY_UNDER_THREADS = '6'; $settings.VICTORY_LAND_THREADS = '4'
    $settings.VICTORY_MAP_THREADS = '1'; $settings.VICTORY_PIPELINE_WORKERS = '3'
    if (-not $Safe) {
        $settings.VICTORY_CARD_RESERVE_BUDGETS = '1'
        $settings.VICTORY_CARD_BUFFERS_MIN_KB = '64'; $settings.VICTORY_CARD_BUFFERS_MB = '1536'
        $settings.VICTORY_CARD_WINDOWS_MB = '1024'; $settings.VICTORY_WINDOWS_BAR_MB = '4096'
    }
}
if ($Machine -eq 'laptop') {
    # i7-13700H, RTX 3050 6 GB Laptop GPU, 16 GB (docs/laptop-16gb.md); asked for explicitly,
    # the measurements cover that one machine. On top of the NVIDIA settings above,
    # what makes the world load fit in 16 GB. These stay under -Safe too,
    # since without them the world load runs out of RAM.
    # Game files read past Windows' file cache, title buffers in its private memory used in
    # place, windows outside buffers cut on 64 KiB with their tails, and up to 3 GB of them in
    # the card's memory (Resizable BAR) instead of RAM. The card's own copies of title buffers
    # get 256 MB, which leaves the card room for those windows.
    $settings.VICTORY_DSTORAGE_IO = 'direct'; $settings.VICTORY_INPLACE = '2'
    $settings.VICTORY_WINDOW_KB = '64'; $settings.VICTORY_WINDOW_TAILS = '1'
    $settings.VICTORY_WINDOWS_BAR_MB = '3072'; $settings.VICTORY_CARD_BUFFERS_MB = '256'
    $settings.VICTORY_LEVELS_ON_DEMAND = '1'
    # A ceiling on the game's working set: past it Windows trims the game's own pages, not the
    # rest of the PC's (16 GB: 4,500 MB, which leaves about 11.6 GB for Windows, the memory the
    # card shares and the desktop; with no ceiling free RAM ran out before the world loaded).
    if ($ram) {
        $settings.VICTORY_WORKING_SET_MB = [string][math]::Max(3072, [int64]($ram / 1MB) - 11624)
    }
    # A 1080p output drawn at half size by the title's own upscaler: the card stays at about
    # 4.2 GB of a 5.2 GB budget.
    $settings.VICTORY_OUTPUT = '1920x1080'; $settings.VICTORY_UPSCALER = '6'; $settings.VICTORY_RENDER_SCALE = '0.5'
    # No RAM throttle and no change to the title's watchdog here: the world load fits with the
    # settings above (docs/laptop-16gb.md); for longer sessions see #96 and #126 there.
}
# -Safe leaves out every way still on trial, and the newest faster ones.
if ($Safe) {
    $settings.VICTORY_UNDER_WIDE = '0'; $settings.VICTORY_LAND_ECHO = '0'
} else {
    $settings.VICTORY_THIN = '1'; $settings.VICTORY_JOIN_PARTS = '8'; $settings.VICTORY_UPLOAD_AHEAD = '1'
    # A dispatch does not end a batch of argument clamps before the title waits
    # for it: off by default, as other ways the title may wait are not known.
    $settings.VICTORY_INDIRECT_BATCH = '2'
}
if ($RayTracing) { $settings.VICTORY_BVH_BUILDER = '1' }
# The whole screen, with no frame, as on the console.
if (-not $Windowed) { $settings.VICTORY_FULLSCREEN = '1' }
# The performance panel (FPS, frame times, GPU, CPU, VRAM, RAM) in the upper left
# corner, so clips and screenshots show what the build runs at and on what PC.
if (-not $NoPanel) { $settings.VICTORY_PANEL = '1' }
# The frame-rate line at the top of the picture while the panel and the menu
# are down (the F1 menu's FPS AT THE TOP turns it off).
$settings.VICTORY_FPS_LINE = '1'
# Frame generation is armed when the start asks for it (the menu's saved
# choice, or -FrameGen). Series S: AMD's, or NVIDIA DLSS-G in a fg-dlssg
# build. Series X: NVIDIA DLSS-G only, when the build carries NVIDIA's
# Streamline runtime (scripts\stage-streamline.ps1); it generates from the
# title's own rendering at the title's own resolution, and asks for no
# upscaler here.
$dlssG = Join-Path $PSScriptRoot "..\target\$Build\streamline\sl.dlss_g.dll"
if ($fgWanted -eq '2') {
    if ($Console -eq 'series-s') { $settings.VICTORY_FRAMEGEN = '1' }
    elseif (Test-Path -LiteralPath $dlssG) { $settings.VICTORY_FRAMEGEN = '1'; $settings.VICTORY_FG_SERIES_X = '1' }
    else { Write-Host "Frame generation on Series X needs NVIDIA DLSS-G: a fg-dlssg build with scripts\stage-streamline.ps1 run for it. Starting without." }
}
if ($Fsr -or $Dlss) {
    $settings.Remove('VICTORY_UPSCALER')
    $settings.Remove('VICTORY_RENDER_SCALE')
}
if ($Fsr) { $settings.VICTORY_FSR = $Fsr.ToLowerInvariant() }
if ($Dlss) { $settings.VICTORY_DLSS = $Dlss.ToLowerInvariant() }
if ($Fsr4K) { $settings.VICTORY_FSR_4K = $Fsr4K.ToLowerInvariant() }
if ($Dlss4K) { $settings.VICTORY_DLSS_4K = $Dlss4K.ToLowerInvariant() }
if ($PSBoundParameters.ContainsKey('FrameIntervalMs')) {
    $settings.VICTORY_FRAME_INTERVAL_MS = $FrameIntervalMs.ToString([Globalization.CultureInfo]::InvariantCulture)
}
# The F1 menu's saved choices stand in for the options above.
if ($dlssWanted) {
    if ($dlssWanted -eq 'off') { $settings.Remove('VICTORY_DLSS'); $settings.Remove('VICTORY_DLSS_4K') }
    elseif ($Console -eq 'series-s') { $settings.VICTORY_DLSS = $dlssWanted }
    else { $settings.VICTORY_DLSS_4K = $dlssWanted }
}
if ($resWanted) {
    if ($resWanted -eq 'native') { $settings.Remove('VICTORY_OUTPUT') }
    else { $settings.VICTORY_OUTPUT = @{ '1440' = '2560x1440'; '1080' = '1920x1080'; '720' = '1280x720' }[$resWanted] }
}
if ($fpsWanted -gt 0) { $settings.VICTORY_FRAME_INTERVAL_MS = @{ 1000 = '0'; 120 = '8.333'; 60 = '16.667'; 30 = '33.333' }[$fpsWanted] }
# The menu's switches (not its own choices) go over the settings above;
# an empty value unsets the switch.
foreach ($k in $menu.Keys) {
    if ($k -like 'VICTORY_MENU_*') { continue }
    if ($menu[$k] -eq '') { $settings.Remove($k) } else { $settings[$k] = $menu[$k] }
}
# The performance switches the absorption lanes left off by default, by
# family (Brief 122): only ones a call site consults, none of the hard
# exclusions, nothing that cuts the picture (VRS), adds memory or BAR
# placement, or skips a safety clamp. A family a run turns on owns what the
# run does differently; one that destabilises comes back off.
$families = [ordered]@{
    # Brief 81, the submission lane. VICTORY_KEYED_FLIGHT and
    # VICTORY_TABLE_NAMED_ONLY touch the first binds of new pipelines.
    submission = @{
        VICTORY_FILLS_PLAIN = '1'; VICTORY_FRONT_FAST = '1'; VICTORY_SLOTS_BITMAP = '1'
        VICTORY_RELEASE_THREAD = '1'; VICTORY_SWEEP_FREE_ASIDE = '1'; VICTORY_HOT_SWEEP_ASIDE = '1'
        VICTORY_HEAP_WORKER = '1'; VICTORY_KEYED_FLIGHT = '1'; VICTORY_TABLE_MEMO = '1'
        VICTORY_TABLE_NAMED_ONLY = '1'; VICTORY_LIST_HOLD = '1'; VICTORY_TABLE_WRITES = '1'
        VICTORY_TRANSLATION_PRIORITY = '1'; VICTORY_INDIRECT_GATHER = '1'
    }
    # Brief 81's barrier pieces, apart: a hazard here shows as corruption.
    barriers = @{
        VICTORY_PRECISE_BARRIERS = '1'; VICTORY_BARRIER_MERGE = '1'; VICTORY_NATIVE_BARRIERS = 'targeted'
        VICTORY_CLAMP_SCOPED = '1'
    }
    # Brief 80, copy-back and the copies' preparation.
    copy = @{
        VICTORY_UNWATCHED_DIFF = '1'; VICTORY_COPY_DIFF = '1'; VICTORY_MASKED_PATCH = '1'
        VICTORY_RECYCLE_READBACK = '1'; VICTORY_RELAY_EACH = '1'; VICTORY_LATE_LAND = '1'
        VICTORY_FETCH_GUARD = '1'; VICTORY_COPIES_FROM_PLACE = '1'; VICTORY_WRITTEN_BUFFERS = '1'
        VICTORY_TEXTURE_DUE_SCOPED = '1'; VICTORY_TEXBACK_CARD_DIRECT = '1'; VICTORY_BACK_OWN_VIEW = '1'
        VICTORY_RECOMP_READBACK = '1'; VICTORY_DETILE_POOLED_STAGING = '1'; VICTORY_NEAR = '1'
    }
    # Brief 82, the journal, the guards and the asking. Not
    # VICTORY_PORT_JOURNAL: it waits for its own A/B (Brief 120's question).
    guard = @{
        VICTORY_PORT_GUARD = '1'; VICTORY_ASK_OUTSIDE = '1'; VICTORY_NOTE_SKIP = '1'; VICTORY_NULL_COPY = '1'
        VICTORY_WAIT_SHARE = '1'; VICTORY_GUARD_BATCH = '1'; VICTORY_PAGE_MAP_ASIDE = '1'; VICTORY_BEFORE_FINE = '1'
        VICTORY_MAP_HELD = '1'; VICTORY_BURY_ASIDE = '1'; VICTORY_LAND_ASIDE = '1'; VICTORY_JOURNAL_SPLIT = '1'
        VICTORY_OWN_PART_NOTES = '1'; VICTORY_VALUE_WAITS = '1'; VICTORY_CLEAN_BLOCKS = '1'
        VICTORY_HEAP_SYNC_CUT = '1'; VICTORY_FAULT_UNLOCKED = '1'; VICTORY_CHANGED_RUNS = '1'
        VICTORY_XMEM_WATCH_FILTER = '1'; VICTORY_TEXTURE_BACKOFF = '1'; VICTORY_DIRECT_CACHE = '1'
        VICTORY_ASK_FIRST = '1'; VICTORY_SWEEP_NO_SETTLE = '1'; VICTORY_QUEUE_MARKS = '1'
        VICTORY_MAP_LOCK_FINE = '1'; VICTORY_LAZY_PLACEHOLDER_SPLIT = '1'; VICTORY_BATCHED_PAGE_MAPPINGS = '1'
        VICTORY_GUARD_SHARDING = '1'; VICTORY_WATCH_VIEW_SKIP = '1'; VICTORY_TITLE_SPANS = '1'
        VICTORY_TEXTURE_TURNS = '1'; VICTORY_ASK_FAST = '1'; VICTORY_GROUP_WAITS = 'named'
    }
}
foreach ($f in $Family) {
    $on = $families[$f]
    foreach ($k in $on.Keys) { $settings[$k] = $on[$k] }
    Write-Host ("Family {0} on: {1}" -f $f, (($on.Keys | Sort-Object | ForEach-Object { "$_=$($on[$_])" }) -join ' '))
}
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }
# What this start runs with, for the F1 menu: its own choices as they stand
# now, the settings file, and how to start this script again.
$settings.VICTORY_MENU_CONSOLE = $Console
$settings.VICTORY_MENU_RES = switch ($settings.VICTORY_OUTPUT) { '2560x1440' { '1440' } '1920x1080' { '1080' } '1280x720' { '720' } default { 'native' } }
$settings.VICTORY_MENU_DLSS = if ($Console -eq 'series-s') { if ($settings.VICTORY_DLSS) { $settings.VICTORY_DLSS } else { 'off' } } elseif ($settings.VICTORY_DLSS_4K) { $settings.VICTORY_DLSS_4K } else { 'off' }
$settings.VICTORY_MENU_FRAMEGEN = $fgWanted
$settings.VICTORY_MENU_FPS = if ($fpsWanted -gt 0) { [string]$fpsWanted } else { '1000' }
$settings.VICTORY_MENU_FILE = $menuFile
$settings.VICTORY_MENU_PLAY = $MyInvocation.MyCommand.Path
$settings.VICTORY_MENU_ARGS = "-Exe '$Exe' -Console $Console -Build $Build -Machine $machineWanted$(if ($Family) { ' -Family ' + ($Family -join ',') })"

$profile = if ($autoNvidia) { 'automatic NVIDIA profile' } else { $Machine }
Write-Host "Settings for the $profile$(if ($Safe) { ', safe' })$(if ($RayTracing) { ', with ray tracing' })."
if ($autoAdds.Contains('VICTORY_CARD_BUFFERS_MIN_KB')) {
    $preset = if ($cardGb -ge 15) { '4070tisuper' } else { '4070' }
    Write-Host ("This NVIDIA card has $cardGb GB: title buffers go to the card's memory, with the memory settings of " +
        "-Machine $preset (docs/rtx5080-16gb.md). -Machine 4090 keeps the buffers under 4 MiB in the PC's memory.")
}
if ($Console -eq 'series-s' -and $Machine -ne '7900xtx') {
    Write-Host ("Series S requests {0} list translation threads, {1} for memory updates, and {2} for landing." -f
        $settings.VICTORY_THIN_THREADS, $settings.VICTORY_UNDER_THREADS, $settings.VICTORY_LAND_THREADS)
}
if ($ram -and $ram -lt 60GB) {
    Write-Host ("Windows reports {0:N1} GiB of physical RAM. Keep a system-managed page file. See docs/measurements.md for measured Series S memory use." -f ($ram / 1GB))
}

$victory = Join-Path $PSScriptRoot "..\target\$Build\victory.exe"
if (-not (Test-Path -LiteralPath $victory -PathType Leaf)) { Write-Host "No $victory. Build it first (README.md)."; exit 1 }
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { Write-Host "No $Exe."; exit 1 }
$victory = (Resolve-Path -LiteralPath $victory).Path
# A differently named runner (`VICTORY_EXE_NAME=game.exe`): the built
# executable is copied to that name beside itself and run from there,
# so the process does not carry the built name. The build and its
# packaging are untouched; without the variable, `victory.exe` runs.
if ($env:VICTORY_EXE_NAME -and $env:VICTORY_EXE_NAME -ne 'victory.exe') {
    $named = Join-Path (Split-Path -LiteralPath $victory) $env:VICTORY_EXE_NAME
    Copy-Item -LiteralPath $victory -Destination $named -Force
    $victory = $named
    Write-Host "Runner named $victory (VICTORY_EXE_NAME)"
}
Write-Host "Vice-Tay executable $victory"
try {
    $checksum = Get-FileHash -LiteralPath $victory -Algorithm SHA256 -ErrorAction Stop
    Write-Host "Vice-Tay SHA-256 $($checksum.Hash)"
} catch {
    Write-Warning "Could not read the Vice-Tay executable checksum: $($_.Exception.Message)"
}
# (Other settings left over in this window go; where your files are stays.)
$paths = 'VICTORY_CONFIG', 'VICTORY_GAME_DIR', 'VICTORY_CACHE_DIR', 'VICTORY_DATA_DIR', 'VICTORY_FIDELITYFX_DIR', 'VICTORY_FFX_FG_DIR', 'VICTORY_DLSS_DIR', 'VICTORY_BCPACK_TABLES'
$inherited = @(Get-ChildItem Env:VICTORY_* | Where-Object { $_.Name -notin $paths })
foreach ($entry in $inherited) { Remove-Item "Env:$($entry.Name)" }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }
$discarded = $inherited | Where-Object {
    $_.Name -notin $More.Keys -and -not $_.Value.Equals([Environment]::GetEnvironmentVariable($_.Name))
} | Sort-Object Name
if ($discarded) {
    Write-Host "Discarded inherited values for $($discarded.Name -join ', '). Use -More to pass them explicitly."
}
if ($hasNvidia -or $Machine -ne '7900xtx') {
    $waveWideActive = $settings['VICTORY_WAVE_WIDE'] -eq '1' -and [string]::IsNullOrEmpty([string]$settings['VICTORY_WAVE_WIDE_ONLY'])
    $inheritedWaveWide = $inherited | Where-Object { $_.Name -eq 'VICTORY_WAVE_WIDE' } | Select-Object -First 1
    $inheritedWaveWideOnly = $inherited | Where-Object { $_.Name -eq 'VICTORY_WAVE_WIDE_ONLY' } | Select-Object -First 1
    $waveWideInherited = -not $More.ContainsKey('VICTORY_WAVE_WIDE') -and
        $inheritedWaveWide -and $inheritedWaveWide.Value -eq '1' -and
        (-not $inheritedWaveWideOnly -or [string]::IsNullOrEmpty($inheritedWaveWideOnly.Value))
    if ($waveWideActive) {
        Write-Warning "VICTORY_WAVE_WIDE=1 without VICTORY_WAVE_WIDE_ONLY enables unrestricted wave-wide barriers across all wave64 compute shaders on NVIDIA, which can cause TDR (0x887A0006) hangs. Since PR #161, the 4 safe shaders are enabled by default; unset VICTORY_WAVE_WIDE or pass VICTORY_WAVE_WIDE_ONLY."
    } elseif ($waveWideInherited) {
        Write-Warning "Inherited VICTORY_WAVE_WIDE=1 without VICTORY_WAVE_WIDE_ONLY was discarded for this launch. Since PR #161, the 4 safe shaders are enabled by default; VICTORY_WAVE_WIDE=1 alone enables unrestricted wave-wide barriers across all wave64 compute shaders on NVIDIA (which can cause TDR 0x887A0006 hangs). Unset VICTORY_WAVE_WIDE or pass VICTORY_WAVE_WIDE_ONLY."
    }
}
$Exe = (Resolve-Path -LiteralPath $Exe).Path
Push-Location -LiteralPath (Join-Path $PSScriptRoot '..')   # victory.toml is looked for here
try {
    if (-not $SkipShaders) {
        $config = & $victory config
        if ($LASTEXITCODE -eq 0) {
            $cache = $config | Select-String '^cache_dir\s*:\s*(.+)$' | Select-Object -First 1
            if ($cache) {
                $source = Split-Path -LiteralPath $Exe
                $game = $config | Select-String '^game_dir\s*:\s*(.+)$' | Select-Object -First 1
                if ($game -and (Test-Path -LiteralPath $game.Matches[0].Groups[1].Value -PathType Container)) {
                    $source = $game.Matches[0].Groups[1].Value
                }
                if ($preload) {
                    Write-Host "Preloading shaders before launch (the F1 menu asked, or -Preload). This takes a while."
                    & $victory shaders $source
                } else {
                    & $victory shaders --if-needed $source
                }
                if ($LASTEXITCODE -ne 0) { Write-Host "victory shaders ended with exit code $LASTEXITCODE; starting anyway." }
            }
        }
    }
    if ($WarmPipelines) {
        & $victory warm --used
        if ($LASTEXITCODE -ne 0) { Write-Host "victory warm ended with exit code $LASTEXITCODE; starting anyway." }
    }
    & $victory run $Exe --console $Console --execute
    $runtimeExitCode = $LASTEXITCODE
} finally { Pop-Location }
exit $runtimeExitCode
