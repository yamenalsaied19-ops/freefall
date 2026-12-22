# What is on the desktop, read on its own through UI Automation: one JSON
# object per open window (handle, process, title), and with -Read the names
# and values inside that one window. Used by scripts/eval/run.py only.
param([long] $Read = 0, [long] $Close = 0, [switch] $Explorer, [switch] $ShowDesktop, [switch] $Restore)
$ErrorActionPreference = "SilentlyContinue"
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
if ($ShowDesktop) { (New-Object -ComObject Shell.Application).MinimizeAll(); return }
if ($Restore) { (New-Object -ComObject Shell.Application).UndoMinimizeALL(); return }
if ($Explorer) {
  (New-Object -ComObject Shell.Application).Windows() | ForEach-Object { $_.Document.Folder.Self.Path }
  return
}
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$A = [Windows.Automation.AutomationElement]
if ($Close) {
  $w = $A::FromHandle([IntPtr] $Close)
  $w.GetCurrentPattern([Windows.Automation.WindowPattern]::Pattern).Close()
  return
}
if ($Read) {
  $w = $A::FromHandle([IntPtr] $Read)
  $all = $w.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
  foreach ($e in $all) {
    $c = $e.Current
    if ($c.IsPassword) { continue }
    $v = $null
    if ($e.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref] $v)) { $v = $v.Current.Value } else { $v = "" }
    if ($c.Name -or $v) { "{0}`t{1}`t{2}" -f $c.AutomationId, ($c.Name -replace "\s+", " "), ($v -replace "\s+", " ") }
  }
  return
}
foreach ($w in $A::RootElement.FindAll([Windows.Automation.TreeScope]::Children, [Windows.Automation.Condition]::TrueCondition)) {
  $c = $w.Current
  @{ handle = $c.NativeWindowHandle; title = $c.Name; class = $c.ClassName
     process = (Get-Process -Id $c.ProcessId).ProcessName } | ConvertTo-Json -Compress
}
