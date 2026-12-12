# Development (admin): replace only foxy.exe / foxy-probe.exe in Program Files\Foxy (no service restart).
param([string]$From = "$PSScriptRoot\..\target\release", [string]$To = "$env:ProgramFiles\Foxy")
Get-Process foxy, foxy-probe -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 300
foreach ($f in 'foxy.exe', 'foxyctl.exe', 'foxy-probe.exe') { Copy-Item (Join-Path $From $f) $To -Force }
"updated"
