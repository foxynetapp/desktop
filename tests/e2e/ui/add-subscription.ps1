# Adds the subscription in the running app through its UI. The link goes through the clipboard and is never printed.
param([string]$Exe = 'C:\Program Files\Foxy\foxy.exe', [Parameter(Mandatory)][string]$LinkFile)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
$A = [System.Windows.Automation.AutomationElement]
$p = Start-Process -FilePath $Exe -PassThru
Start-Sleep 4; $p.Refresh()
$root = $A::FromHandle($p.MainWindowHandle)
function Find($name) { $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, $name))) }
function Invoke($name) { $e = Find $name; if (-not $e) { "missing: $name"; return $false }; $e.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke(); $true }
[void](Invoke 'Add server or subscription'); Start-Sleep 1
[System.Windows.Forms.Clipboard]::SetText((Get-Content $LinkFile -Raw).Trim())
[void](Invoke 'Paste from clipboard')
[System.Windows.Forms.Clipboard]::Clear()
$ok = $false
for ($i = 0; $i -lt 30; $i++) { Start-Sleep 1; if (Find 'Add subscription') { $ok = $true; break } }
"preview ready: $ok"
$texts = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -match 'found|servers|Not recognised|fetch|error|failed' } | Select-Object -First 8
$texts
if ($ok) { [void](Invoke 'Add subscription'); Start-Sleep 6 }
"alive: $(-not $p.HasExited)"
$p | Stop-Process -Force -ErrorAction SilentlyContinue
