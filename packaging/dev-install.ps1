# Development install (admin): copies the release build into Program Files\Foxy (admin-only writable,
# like a real install) and (re)registers FoxyService. Releases ship the setup program instead (windows/foxy.iss).
param([string]$From = "$PSScriptRoot\..\target\release", [string]$To = "$env:ProgramFiles\Foxy", [switch]$Uninstall)
$ErrorActionPreference = 'Stop'
if (Get-Service FoxyService -ErrorAction SilentlyContinue) {
    Stop-Service FoxyService -Force -ErrorAction SilentlyContinue
    & "$To\foxy-service.exe" uninstall
    Start-Sleep 1
}
Get-Process foxy, foxy-probe -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep 1
# foxyctl on the machine PATH (idempotent; the entry is removed again on -Uninstall). Read and written raw through
# the registry (REG_EXPAND_SZ, unexpanded), so %SystemRoot%-style entries survive; written only when it changes.
$envKey = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SYSTEM\CurrentControlSet\Control\Session Manager\Environment', $true)
$machinePath = [string]$envKey.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
$all = @($machinePath -split ';' | Where-Object { $_ })
$others = @($all | Where-Object { $_.TrimEnd('\') -ne $To.TrimEnd('\') })
$newPath = if ($Uninstall) { $others -join ';' } elseif ($others.Count -eq $all.Count) { ($all + $To) -join ';' } else { $null }
if ($null -ne $newPath -and $newPath -ne ($all -join ';')) {
    $envKey.SetValue('Path', $newPath, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    # tell running programs (Explorer) the environment changed: HWND_BROADCAST, WM_SETTINGCHANGE "Environment"
    Add-Type -Namespace Foxy -Name Env -MemberDefinition '[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, UIntPtr w, string l, uint f, uint t, out UIntPtr r);'
    $r = [UIntPtr]::Zero
    [void][Foxy.Env]::SendMessageTimeout([IntPtr]0xffff, 0x1A, [UIntPtr]::Zero, 'Environment', 2, 2000, [ref]$r)
}
$envKey.Close()
# -Uninstall removes the logs folder with the rest; a reinstall keeps it.
if ($Uninstall) { Remove-Item $To -Recurse -Force -ErrorAction SilentlyContinue; "uninstalled"; return }
New-Item -ItemType Directory -Force $To | Out-Null
# The logs folder: FoxyService (SYSTEM) writes it; admins and (granted by the service when they run Foxy) the
# accounts using Foxy may read it, never all Users. Never user-writable: the service runs from here.
New-Item -ItemType Directory -Force "$To\logs" | Out-Null
& icacls.exe "$To\logs" /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
if ($LASTEXITCODE -ne 0) { throw "icacls on $To\logs failed ($LASTEXITCODE)" }
foreach ($f in 'foxy.exe', 'foxyctl.exe', 'foxy-service.exe', 'foxy-probe.exe', 'foxy-updater.exe') {
    Copy-Item (Join-Path $From $f) $To -Force
}
# The engine library (Xray, sing-box, amneziawg-go) and cronet's (NaiveProxy).
Copy-Item (Join-Path $From '*.dll') $To -Force
New-Item -ItemType Directory -Force "$To\geo" | Out-Null
Copy-Item (Join-Path $From 'geo\*.dat') "$To\geo" -Force
& "$To\foxy-service.exe" install
Start-Sleep 2
Get-Service FoxyService | Format-Table Name, Status, StartType -AutoSize | Out-String
