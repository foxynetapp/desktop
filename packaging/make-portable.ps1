# Portable build: one zip with the release exes, the engine DLLs, the geo files, the `portable` marker, the licences and a
# README, plus a .sha256 next to it. Nothing is installed; foxy.exe keeps everything in `data` beside it.
#   make-portable.ps1 [-From <release folder>] [-Engines <engine DLL folder>] [-Out <folder>]
# The engine DLLs must be the ones foxy-service.exe was built against (its embedded manifest, FOXY_ENGINES_DIR at build
# time): the script checks each DLL's SHA-256 is inside foxy-service.exe and stops otherwise.
param(
    [string]$From = "$PSScriptRoot\..\target\release",
    [string]$Engines = "$PSScriptRoot\..\engines\out",
    [string]$Geo = "",
    [string]$Out = "$PSScriptRoot\..\dist"
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot\..").Path
if (-not $Geo) { $Geo = Join-Path $From 'geo' }
$version = (Select-String -Path "$repo\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$commit = (& git -C $repo rev-parse --short HEAD).Trim()
if ($LASTEXITCODE -ne 0) { throw "git rev-parse failed" }
# tracked changes the commit doesn't have: say so in the name (untracked files don't count)
if (& git -C $repo status --porcelain --untracked-files=no) { $commit += '-dirty' }
$name = "foxy-portable-$version-$commit-win-x64"
$exes = 'foxy.exe', 'foxyctl.exe', 'foxy-service.exe', 'foxy-probe.exe', 'foxy-updater.exe'
$dlls = 'foxy-engine.dll', 'libcronet.dll', 'wintun.dll'

# the portable service refuses any DLL whose hash isn't in its manifest: check before shipping a zip that can't connect
$service = [IO.File]::ReadAllText((Join-Path $From 'foxy-service.exe'), [Text.Encoding]::ASCII)
foreach ($d in $dlls) {
    $h = (Get-FileHash (Join-Path $Engines $d) -Algorithm SHA256).Hash.ToLower()
    if (-not $service.Contains($h)) { throw "$d ($h) is not the DLL foxy-service.exe was built against (FOXY_ENGINES_DIR)" }
}

$stage = Join-Path ([IO.Path]::GetTempPath()) "foxy-portable-stage-$PID"
$root = Join-Path $stage $name
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force "$root\geo" | Out-Null
try {
    foreach ($f in $exes) { Copy-Item (Join-Path $From $f) $root }
    foreach ($d in $dlls) { Copy-Item (Join-Path $Engines $d) $root }
    Copy-Item (Join-Path $Geo 'geoip.dat'), (Join-Path $Geo 'geosite.dat') "$root\geo"
    New-Item -ItemType File "$root\portable" | Out-Null
    Copy-Item "$repo\LICENSE" "$root\LICENSE.txt"
    Copy-Item "$repo\crates\app\assets\notices.txt" "$root\THIRD-PARTY-NOTICES.txt"
    @"
Foxy VPN Client $version ($commit), portable version for Windows x64
Licence: GNU GPL v3 or later (LICENSE.txt); third-party licences in THIRD-PARTY-NOTICES.txt.

How it works
- Unpack this folder anywhere on a local drive and run foxy.exe. Nothing is installed.
- Everything Foxy keeps (servers, subscriptions, settings, logs, crash reports, downloaded geo files) goes in
  the "data" folder next to foxy.exe. Delete the folder to remove Foxy completely.
- The "portable" file next to foxy.exe is what makes this the portable version: keep it.

Connecting and the permission prompt
- A VPN changes the network settings, so the first Connect after each start of Foxy asks for administrator
  permission (a Windows "Do you want to allow this app to make changes" prompt for foxy-service.exe).
  If you decline it, Foxy can't connect.
- foxy-service.exe then runs only for this copy of Foxy. It stops, and takes the tunnel, routes and kill switch
  down with it, when you quit Foxy. No Windows service is registered.
- If the installed Foxy is connected, disconnect it first.
- Windows keeps the Wintun network driver once it has been used, as it does for every app that uses it.
- The kill switch lasts only while Foxy runs: if Foxy or the PC crashes, it does not stay on.
- "Start with Windows" is not offered in the portable version.

Command line
- foxyctl.exe in this folder controls this copy of Foxy (it starts it in the tray if needed). Run "foxyctl help".

Keep the folder where only you can change it (for example in your user folder): Foxy checks its engine files
before running them with administrator rights, but anyone who can replace foxy.exe or foxy-service.exe before
you start them can replace the program you run.
"@ | Set-Content "$root\README.txt" -Encoding UTF8
    New-Item -ItemType Directory -Force $Out | Out-Null
    $zip = Join-Path (Resolve-Path $Out).Path "$name.zip"
    if (Test-Path $zip) { Remove-Item $zip -Force }
    Compress-Archive -Path $root -DestinationPath $zip -CompressionLevel Optimal
    $hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    # LF, so `sha256sum -c` accepts it too
    [IO.File]::WriteAllText("$zip.sha256", "$hash  $name.zip`n", [Text.Encoding]::ASCII)
    "$zip"
    "sha256 $hash"
} finally {
    Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
}
