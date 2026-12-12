# Connects to every server from the app's server sheet (UI -> pipe -> service), checks traffic, disconnects.
# Prints no addresses: only whether the exit IP differs and what the stats tiles showed.
param([string]$Exe = 'C:\Program Files\Foxy\foxy.exe', [int]$Only = -1, [switch]$LastTab)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
$A = [System.Windows.Automation.AutomationElement]
$TS = [System.Windows.Automation.TreeScope]::Descendants
function Ip { (& curl.exe -4 -s --max-time 10 https://api.ipify.org) }
$direct = Ip
$p = Start-Process -FilePath $Exe -PassThru
Start-Sleep 4; $p.Refresh()
$root = $A::FromHandle($p.MainWindowHandle)
function All { $root.FindAll($TS, [System.Windows.Automation.Condition]::TrueCondition) }
function ByName($n) { $root.FindFirst($TS, (New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, $n))) }
function Like($pat) { All | Where-Object { $_.Current.Name -like $pat } }
function Click($e) { $e.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke() }
function OpenSheet {
  $r = Like 'Server: *' | Select-Object -First 1; if ($r) { Click $r; Start-Sleep 1 }
  # -LastTab: the most recently added group (e.g. a second subscription).
  if ($LastTab) { $t = All | Where-Object { $_.Current.ControlType.ProgrammaticName -eq 'ControlType.TabItem' } | Select-Object -Last 1; if ($t) { $t.SetFocus(); Start-Sleep -Milliseconds 300; [System.Windows.Forms.SendKeys]::SendWait('{ENTER}'); Start-Sleep 2 } }
}
OpenSheet
$names = @(Like 'Connect to *' | ForEach-Object { $_.Current.Name })
"servers in sheet: $($names.Count)"
$pass = 0
try {
  for ($i = 0; $i -lt $names.Count; $i++) {
    if ($Only -ge 0 -and $i -ne $Only) { continue }
    if ($i -lt $From) { continue }
    if (-not (ByName $names[$i])) { OpenSheet }
    $btn = ByName $names[$i]; if (-not $btn) { "${i}: button gone"; continue }
    $t0 = Get-Date
    # Keyboard: focus the row and press Enter (UIA Invoke misses rows scrolled out of view).
    $btn.SetFocus(); Start-Sleep -Milliseconds 300; [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
    $state = 'timeout'
    for ($k = 0; $k -lt 40; $k++) { Start-Sleep -Milliseconds 500; if (ByName 'Connected') { $state = 'connected'; break }; if (ByName 'Connection failed') { $state = 'failed'; break } }
    $secs = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
    $label = $names[$i] -replace '^Connect to ', ''
    if ($state -ne 'connected') { $why = (Like "*Try*" | Select-Object -First 1).Current.Name; "$i $label : $state after $secs s $why"; if ($state -eq 'failed') { $s = ByName 'Connect'; if ($s) {} }; continue }
    Start-Sleep 2
    $via = Ip
    Start-Sleep 2
    $down = (Like 'DOWN *' | Select-Object -First 1).Current.Name
    $ok = [bool]$via
    $exit = if (-not $via) { 'no response' } elseif ($via -ne $direct) { 'exit IP differs' } else { 'exit IP same as direct' }
    $d = ByName 'Disconnect'; if ($d) { Click $d }
    for ($k = 0; $k -lt 20; $k++) { Start-Sleep -Milliseconds 500; if (ByName 'Disconnected') { break } }
    $back = (Ip) -eq $direct
    if ($ok) { $pass++ }
    "$i $label : connected in $secs s; through tunnel: $ok ($exit); stats: $down; disconnected, direct back: $back"
  }
} finally {
  $d = ByName 'Disconnect'; if ($d) { Click $d; Start-Sleep 3 }
  "passed $pass/$($names.Count)"
  $p | Stop-Process -Force -ErrorAction SilentlyContinue
  if (Get-NetAdapter -Name 'foxy*' -ErrorAction SilentlyContinue) { 'WARNING: a foxy adapter is still up' }
}
