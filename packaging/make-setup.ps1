# Windows setup program: foxy-setup-<version>-win-x64.exe (Inno Setup, windows/foxy.iss) plus a .sha256 next to it.
#   make-setup.ps1 [-From <release folder>] [-Engines <engine DLL folder>] [-Geo <geo folder>] [-Out <folder>] [-Iscc <ISCC.exe>]
# The engine DLL must be the one foxy-service.exe was built against (FOXY_ENGINES_DIR at build time), as for the zip.
param(
    [string]$From = "$PSScriptRoot\..\target\release",
    [string]$Engines = "$PSScriptRoot\..\engines\out",
    [string]$Geo = "",
    [string]$Out = "$PSScriptRoot\..\dist",
    [string]$Iscc = "${env:ProgramFiles(x86)}\Inno Setup 7\ISCC.exe"
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot\..").Path
if (-not $Geo) { $Geo = Join-Path $From 'geo' }
if (-not (Test-Path $Iscc)) { $Iscc = "$env:ProgramFiles\Inno Setup 7\ISCC.exe" }
$version = (Select-String -Path "$repo\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$exes = 'foxy.exe', 'foxyctl.exe', 'foxy-service.exe', 'foxy-probe.exe', 'foxy-updater.exe'
$dlls = 'foxy-engine.dll', 'libcronet.dll', 'wintun.dll'

$service = [IO.File]::ReadAllText((Join-Path $From 'foxy-service.exe'), [Text.Encoding]::ASCII)
foreach ($d in $dlls) {
    $h = (Get-FileHash (Join-Path $Engines $d) -Algorithm SHA256).Hash.ToLower()
    if (-not $service.Contains($h)) { throw "$d ($h) is not the DLL foxy-service.exe was built against (FOXY_ENGINES_DIR)" }
}
# the exe icon build.rs made
$ico = Get-ChildItem "$From\build\foxy-*\out\foxy.ico", "$From\build\foxy\*\out\foxy.ico" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime | Select-Object -Last 1

$stage = Join-Path ([IO.Path]::GetTempPath()) "foxy-setup-stage-$PID"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force "$stage\geo" | Out-Null
try {
    foreach ($f in $exes) { Copy-Item (Join-Path $From $f) $stage }
    foreach ($d in $dlls) { Copy-Item (Join-Path $Engines $d) $stage }
    Copy-Item (Join-Path $Geo 'geoip.dat'), (Join-Path $Geo 'geosite.dat') "$stage\geo"
    New-Item -ItemType Directory -Force $Out | Out-Null
    $outDir = (Resolve-Path $Out).Path
    $args = @("/Qp", "/DVersion=$version", "/DSrc=$stage", "/DRepo=$repo", "/O$outDir")
    if ($ico) { $args += "/DIcon=$($ico.FullName)" }
    & $Iscc @args "$repo\packaging\windows\foxy.iss"
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
    $name = "foxy-setup-$version-win-x64.exe"
    $hash = (Get-FileHash (Join-Path $outDir $name) -Algorithm SHA256).Hash.ToLower()
    # LF, so `sha256sum -c` accepts it too
    [IO.File]::WriteAllText((Join-Path $outDir "$name.sha256"), "$hash  $name`n", [Text.Encoding]::ASCII)
    Join-Path $outDir $name
    "sha256 $hash"
} finally {
    Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
}
