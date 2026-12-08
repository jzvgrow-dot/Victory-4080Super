# Puts NVIDIA's Streamline runtime into a build's package, for DLSS-G frame
# generation in a `fg-dlssg` build (README.md, frame generation):
#   scripts\stage-streamline.ps1 -From '<Streamline SDK>\bin\x64' [-Build diag|release]
# The files go to target\<Build>\streamline, next to victory.exe, which loads
# them from there; nothing is downloaded or searched for at runtime. Every
# file must carry a valid Authenticode signature from NVIDIA, or nothing is
# staged. The runtime is NVIDIA's, under the license in its SDK: it is never
# committed (the repository ignores *.dll).
param(
    [Parameter(Mandatory)][string]$From,
    [ValidateSet('diag', 'release')][string]$Build = 'diag'
)
$ErrorActionPreference = 'Stop'
# Frame generation needs these; DLSS SR through Streamline the last two.
$required = 'sl.interposer.dll', 'sl.common.dll', 'sl.dlss_g.dll', 'sl.reflex.dll', 'sl.pcl.dll', 'nvngx_dlssg.dll'
$optional = 'sl.dlss.dll', 'nvngx_dlss.dll'

if (-not (Test-Path -LiteralPath $From -PathType Container)) {
    throw "No folder at $From. Point -From at the Streamline SDK's bin\x64 folder."
}
$files = @()
foreach ($name in $required + $optional) {
    $path = Join-Path $From $name
    if (Test-Path -LiteralPath $path -PathType Leaf) { $files += $path }
    elseif ($name -in $required) { throw "$name is not in $From; frame generation needs it." }
    else { Write-Host "$name is not in $From; Streamline DLSS SR will not be available." }
}
# Production binaries only: NVIDIA's signature, valid, on every file.
foreach ($path in $files) {
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    $signer = if ($signature.SignerCertificate) { $signature.SignerCertificate.Subject } else { '' }
    if ($signature.Status -ne 'Valid' -or $signer -notmatch 'O="?NVIDIA Corporation') {
        throw "$(Split-Path $path -Leaf) is not signed by NVIDIA ($($signature.Status); '$signer'). Use the SDK's production bin\x64 files, not the development ones."
    }
}
$exeDir = Join-Path $PSScriptRoot "..\target\$Build"
if (-not (Test-Path -LiteralPath (Join-Path $exeDir 'victory.exe'))) {
    Write-Host "No victory.exe in $exeDir yet; staging anyway (build it with: cargo build --locked --profile $Build -p victory --no-default-features --features diagnostics,mimalloc,fg-dlssg)."
}
$to = Join-Path $exeDir 'streamline'
New-Item -ItemType Directory -Force -Path $to | Out-Null
foreach ($path in $files) {
    Copy-Item -LiteralPath $path -Destination $to -Force
    $version = (Get-Item -LiteralPath $path).VersionInfo.FileVersion
    Write-Host ("staged {0,-18} {1}" -f (Split-Path $path -Leaf), $version)
}
Write-Host "Streamline runtime staged in $((Resolve-Path -LiteralPath $to).Path)"
