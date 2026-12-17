# Microsoft Store package: foxy-<version>-win-x64.msix (unsigned: the Store signs it) and the .msixupload Partner Center
# takes, each with a .sha256. The identity comes from the app's Partner Center reservation.
#   make-msix.ps1 -Name <Identity Name> -Publisher <CN=â€¦> -PublisherDisplayName <name> [-From <release folder>]
#                 [-Engines <engine DLL folder>] [-Geo <geo folder>] [-Out <folder>] [-MakeAppx <makeappx.exe>]
# The engine DLLs must be the ones foxy-service.exe was built against (FOXY_ENGINES_DIR at build time), as for the zip.
param(
    [Parameter(Mandatory)][string]$Name,
    [Parameter(Mandatory)][string]$Publisher,
    [Parameter(Mandatory)][string]$PublisherDisplayName,
    [string]$From = "$PSScriptRoot\..\target\release",
    [string]$Engines = "$PSScriptRoot\..\engines\out",
    [string]$Geo = "",
    [string]$Out = "$PSScriptRoot\..\dist",
    [string]$MakeAppx = ""
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot\..").Path
if (-not $Geo) { $Geo = Join-Path $From 'geo' }
if (-not $MakeAppx) {
    $MakeAppx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" | Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
    if (-not $MakeAppx) { throw 'makeappx.exe not found (Windows SDK)' }
}
$version = (Select-String -Path "$repo\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
# the Store's version has four parts, and the last must be 0
$pkgVersion = "$version.0"
# foxy-updater stays out: the Store updates the package
$exes = 'foxy.exe', 'foxy-service.exe', 'foxy-probe.exe'
$dlls = 'foxy-engine.dll', 'libcronet.dll', 'wintun.dll'

$service = [IO.File]::ReadAllText((Join-Path $From 'foxy-service.exe'), [Text.Encoding]::ASCII)
foreach ($d in $dlls) {
    $h = (Get-FileHash (Join-Path $Engines $d) -Algorithm SHA256).Hash.ToLower()
    if (-not $service.Contains($h)) { throw "$d ($h) is not the DLL foxy-service.exe was built against (FOXY_ENGINES_DIR)" }
}
# the logos the app's build.rs rendered
$logos = Get-ChildItem "$From\build\foxy-*\out\msix-150.png", "$From\build\foxy\*\out\msix-150.png" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime | Select-Object -Last 1
if (-not $logos) { throw "no msix-150.png under $From\build: build the app first" }
$logoDir = $logos.DirectoryName

$stage = Join-Path ([IO.Path]::GetTempPath()) "foxy-msix-stage-$PID"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force "$stage\geo", "$stage\Assets" | Out-Null
try {
    foreach ($f in $exes) { Copy-Item (Join-Path $From $f) $stage }
    foreach ($d in $dlls) { Copy-Item (Join-Path $Engines $d) $stage }
    Copy-Item (Join-Path $Geo 'geoip.dat'), (Join-Path $Geo 'geosite.dat') "$stage\geo"
    Copy-Item "$repo\LICENSE" "$stage\LICENSE.txt"
    Copy-Item "$repo\crates\app\assets\notices.txt" "$stage\THIRD-PARTY-NOTICES.txt"
    Copy-Item "$logoDir\msix-44.png" "$stage\Assets\Square44x44Logo.png"
    Copy-Item "$logoDir\msix-50.png" "$stage\Assets\StoreLogo.png"
    Copy-Item "$logoDir\msix-150.png" "$stage\Assets\Square150x150Logo.png"
    $esc = { param($s) [Security.SecurityElement]::Escape($s) }
    $manifest = [IO.File]::ReadAllText("$repo\packaging\windows\AppxManifest.xml").
        Replace('@NAME@', (& $esc $Name)).Replace('@PUBLISHER@', (& $esc $Publisher)).
        Replace('@PUBLISHER_DISPLAY_NAME@', (& $esc $PublisherDisplayName)).Replace('@VERSION@', $pkgVersion)
    [IO.File]::WriteAllText("$stage\AppxManifest.xml", $manifest, [Text.UTF8Encoding]::new($false))

    New-Item -ItemType Directory -Force $Out | Out-Null
    $outDir = (Resolve-Path $Out).Path
    $msix = Join-Path $outDir "foxy-$version-win-x64.msix"
    & $MakeAppx pack /o /h SHA256 /d $stage /p $msix | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "makeappx failed ($LASTEXITCODE)" }
    # Partner Center's upload: a zip holding the package
    $upload = Join-Path $outDir "foxy-$version-win-x64.msixupload"
    $zip = "$upload.zip"
    Compress-Archive -Path $msix -DestinationPath $zip -Force
    Move-Item -Force $zip $upload
    foreach ($f in $msix, $upload) {
        $hash = (Get-FileHash $f -Algorithm SHA256).Hash.ToLower()
        # LF, so `sha256sum -c` accepts it too
        [IO.File]::WriteAllText("$f.sha256", "$hash  $(Split-Path $f -Leaf)`n", [Text.Encoding]::ASCII)
        $f
        "sha256 $hash"
    }
} finally {
    Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
}
