# Settings-matrix sweep: one variable per line, a no-change baseline
# first, each run captured with VICTORY_BENCH for its bench_stats, the
# first 60 seconds excluded, runs ranked by 1% low instead of average,
# a screenshot and the exit code kept per run. Dry-run prints the runs
# without starting anything; it refuses to start while the game runs.
#   scripts\settings-sweep.ps1 -Exe <title exe> -Matrix settings-matrix.txt [-DryRun]
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Matrix,
    [switch]$DryRun,
    [int]$Seconds = 180
)
$ErrorActionPreference = 'Stop'
if (Get-Process -Name 'victory' -ErrorAction SilentlyContinue) {
    throw 'settings sweep: victory is already running; refusing to start'
}
$lines = Get-Content -LiteralPath $Matrix | Where-Object { $_ -match '^\s*[^#\s]' }
$runs = @(@{ Name = 'baseline'; Env = @{} })
foreach ($line in $lines) {
    $name, $rest = $line -split '\s+', 2
    $envMap = @{}
    foreach ($pair in ($rest -split '\s+')) {
        $k, $v = $pair -split '=', 2
        $envMap[$k] = $v
    }
    $runs += @{ Name = $name; Env = $envMap }
}
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$outDir = Join-Path 'sweep-results' $stamp
foreach ($run in $runs) {
    Write-Host "== $($run.Name): $($run.Env | ConvertTo-Json -Compress)"
    if ($DryRun) { continue }
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    foreach ($k in $run.Env.Keys) { Set-Item -Path "Env:$k" -Value $run.Env[$k] }
    $env:VICTORY_BENCH = '1'
    $proc = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','scripts\play.ps1','-Exe',$Exe -PassThru
    Start-Sleep -Seconds $Seconds
    # Screenshot of the run's last minute, then stop it and keep the exit state.
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
    $bmp.Save((Join-Path $outDir "$($run.Name).png"))
    if (!$proc.HasExited) { Stop-Process -Id $proc.Id -Force }
    $proc.WaitForExit()
    "$($run.Name) exit=$($proc.ExitCode)" | Out-File -Append (Join-Path $outDir 'exit-codes.txt')
    foreach ($k in $run.Env.Keys) { Remove-Item -Path "Env:$k" -ErrorAction SilentlyContinue }
}
Write-Host 'Rank runs by the 1% low in each bench_stats capture (first 60 s excluded), not by average fps.'
