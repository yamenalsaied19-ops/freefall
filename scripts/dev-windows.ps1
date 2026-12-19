<#
.SYNOPSIS
  Build Freefall from this repo and run it with the repo's own engine.

.DESCRIPTION
  One command for a clean local Windows build that can only run the engine
  in this checkout, never the one installed in Program Files:

    1. Preflight: Rust with the MSVC toolchain, Python 3.13 (the version the
       MSI bundles), the WebView2 runtime.
    2. Stop stale Freefall processes (the app, and engines started from this
       repo's .venv or from Program Files).
    3. The repo's .venv: the hash-locked engine dependencies, then this
       checkout in editable mode. Checks that `freefall` imports from
       src\freefall.
    4. Build clients\target\release\freefall-gui.exe.
    5. Compare build ids: the app's (--build-id) and the engine's
       (freefall build-id). Unequal stops here.
    6. Launch the app with FREEFALL_ENGINE set to the .venv's python.exe.
    7. Wait for the app's log to show the island on screen and the engine
       check (engine source=dev build_id=<id>), and print both lines.

  Stops at the first failure with one line saying why and exit code 1.

.PARAMETER Clean
  Delete .venv and clients\target first (a full rebuild).

.PARAMETER NoLaunch
  Build and check only.

.PARAMETER DebugBuild
  A debug build instead of release.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\dev-windows.ps1
#>
[CmdletBinding()]
param(
  [switch] $Clean,
  [switch] $NoLaunch,
  [switch] $DebugBuild
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$PythonVersion = "3.13"
$IslandWaitSeconds = 10
$EngineWaitSeconds = 45

function Step([int] $n, [string] $text) { Write-Host "[$n/7] $text" -ForegroundColor Cyan }
function Info([string] $text) { Write-Host "      $text" }
function Fail([string] $text) {
  Write-Host "FAILED: $text" -ForegroundColor Red
  exit 1
}

$Repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $Repo
if (-not (Test-Path -LiteralPath (Join-Path $Repo "pyproject.toml")) -or
    -not (Test-Path -LiteralPath (Join-Path $Repo "src\freefall"))) {
  Fail "run this from the Freefall repo: .\scripts\dev-windows.ps1"
}

# ---------------------------------------------------------------- 1. Preflight
Step 1 "Preflight"
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  Fail "Rust is not installed. Install it from https://rustup.rs and open a new terminal."
}
$RustHost = (& rustc -vV | Select-String "^host:").ToString()
if ($RustHost -notmatch "msvc") {
  Fail "Rust's default toolchain is not MSVC ($RustHost). Run: rustup default stable-x86_64-pc-windows-msvc"
}
Info ((& rustc --version) + " ($($RustHost -replace '^host:\s*', ''))")
if (-not (Get-Command py -ErrorAction SilentlyContinue)) {
  Fail "the Python launcher (py) is missing. Install Python ${PythonVersion}: winget install Python.Python.$PythonVersion"
}
# Windows PowerShell 5.1 turns a native command's redirected stderr into an
# error under "Stop": ask with errors allowed, then read the exit code.
$ErrorActionPreference = "Continue"
& py "-$PythonVersion" -c "import sys" 2>$null
$PyCode = $LASTEXITCODE
$ErrorActionPreference = "Stop"
if ($PyCode -ne 0) {
  Fail "Python ${PythonVersion} is not installed. Run: winget install Python.Python.$PythonVersion"
}
Info ((& py "-$PythonVersion" --version) + " via py -$PythonVersion")
$WebView2Key = "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
$WebView2 = $null
foreach ($Root in @("HKLM:\", "HKCU:\")) {
  $Item = Get-ItemProperty -Path (Join-Path $Root $WebView2Key) -ErrorAction SilentlyContinue
  if ($Item -and $Item.PSObject.Properties["pv"] -and $Item.pv -and $Item.pv -ne "0.0.0.0") { $WebView2 = $Item.pv }
}
if (-not $WebView2) {
  Fail "the WebView2 runtime is missing. Install it from https://developer.microsoft.com/microsoft-edge/webview2/"
}
Info "WebView2 runtime $WebView2"

# ------------------------------------------------------ 2. Stop stale processes
Step 2 "Stop stale Freefall processes"
$Venv = Join-Path $Repo ".venv"
$VenvPython = Join-Path $Venv "Scripts\python.exe"
$Stopped = @()
foreach ($P in @(Get-Process -Name "freefall-gui" -ErrorAction SilentlyContinue)) {
  Stop-Process -Id $P.Id -Force
  $Stopped += "freefall-gui.exe (pid $($P.Id))"
}
$Installed = Join-Path $env:ProgramFiles "Freefall"
foreach ($P in @(Get-CimInstance Win32_Process -Filter "Name = 'python.exe'" -ErrorAction SilentlyContinue)) {
  $Cmd = [string] $P.CommandLine
  $Exe = [string] $P.ExecutablePath
  $Ours = $Exe -and ($Exe.StartsWith($Venv, [StringComparison]::OrdinalIgnoreCase) -or
                     $Exe.StartsWith($Installed, [StringComparison]::OrdinalIgnoreCase))
  if ($Ours -and $Cmd -match "freefall\.cli" -and $Cmd -match "\bserve\b") {
    Stop-Process -Id $P.ProcessId -Force -ErrorAction SilentlyContinue
    $Stopped += "engine $Exe (pid $($P.ProcessId))"
  }
}
if ($Stopped.Count -eq 0) { Info "nothing running" } else { $Stopped | ForEach-Object { Info "stopped $_" } }

# ------------------------------------------------------ 3. The repo's .venv
Step 3 "Engine environment (.venv)"
if ($Clean) {
  foreach ($Dir in @($Venv, (Join-Path $Repo "clients\target"))) {
    if (Test-Path -LiteralPath $Dir) {
      Info "deleting $Dir"
      Remove-Item -LiteralPath $Dir -Recurse -Force
    }
  }
}
if (-not (Test-Path -LiteralPath $VenvPython)) {
  Info "creating .venv with Python $PythonVersion"
  & py "-$PythonVersion" -m venv $Venv
  if ($LASTEXITCODE -ne 0) { Fail "cannot create .venv" }
}
# The same hash-locked wheels the MSI bundles, then this checkout in editable
# mode, built offline with the setuptools the lock installed.
Get-ChildItem env: | Where-Object { $_.Name -like "PIP_*" } | ForEach-Object { Remove-Item -LiteralPath "env:$($_.Name)" }
$env:PIP_CONFIG_FILE = "nul"
$env:PIP_NO_INPUT = "1"
$Lock = Join-Path $Repo "scripts\brain-lock-windows.txt"
& $VenvPython -I -m pip install --disable-pip-version-check --quiet --no-deps --require-hashes `
  --only-binary ":all:" --index-url "https://pypi.org/simple" -r $Lock
if ($LASTEXITCODE -ne 0) { Fail "pip could not install the locked engine dependencies (scripts\brain-lock-windows.txt)" }
& $VenvPython -I -m pip install --disable-pip-version-check --quiet --no-deps --no-build-isolation --no-index -e $Repo
if ($LASTEXITCODE -ne 0) { Fail "pip could not install this checkout in editable mode" }
$Imported = (& $VenvPython -I -c "import freefall, os; print(os.path.dirname(os.path.abspath(freefall.__file__)))").Trim()
$Expected = (Resolve-Path -LiteralPath (Join-Path $Repo "src\freefall")).Path
if ($Imported -ine $Expected) { Fail "freefall imports from $Imported, not $Expected" }
Info "freefall imports from $Imported"

# ------------------------------------------------------------- 4. Build
$BuildProfile = if ($DebugBuild) { "debug" } else { "release" }
Step 4 "Build freefall-gui.exe ($BuildProfile)"
Push-Location -LiteralPath (Join-Path $Repo "clients")
try {
  if ($DebugBuild) { & cargo build --locked -p freefall-gui } else { & cargo build --locked --release -p freefall-gui }
  if ($LASTEXITCODE -ne 0) { Fail "cargo build failed" }
} finally {
  Pop-Location
}
$App = Join-Path $Repo "clients\target\$BuildProfile\freefall-gui.exe"
if (-not (Test-Path -LiteralPath $App)) { Fail "no $App after the build" }
Info $App

# ------------------------------------------------------------- 5. Match
Step 5 "Compare build ids"
$Out = New-TemporaryFile
try {
  $P = Start-Process -FilePath $App -ArgumentList "--build-id" -NoNewWindow -Wait -PassThru -RedirectStandardOutput $Out.FullName
  if ($P.ExitCode -ne 0) { Fail "freefall-gui.exe --build-id exited with $($P.ExitCode)" }
  $AppId = (Get-Content -LiteralPath $Out.FullName -Raw).Trim()
} finally {
  Remove-Item -LiteralPath $Out.FullName -ErrorAction SilentlyContinue
}
$EngineId = (& $VenvPython -I -m freefall.cli build-id).Trim()
if ($LASTEXITCODE -ne 0) { Fail "the engine could not print its build id" }
Info "app    build_id $AppId"
Info "engine build_id $EngineId"
if ($AppId -notmatch "^[0-9a-f]{12}$") { Fail "the app has no build id ($AppId): was it built outside the repo?" }
if ($AppId -ne $EngineId) { Fail "the app and the engine are different builds ($AppId vs $EngineId)" }

if ($NoLaunch) {
  Write-Host "Built and checked. Not launched (-NoLaunch)." -ForegroundColor Green
  exit 0
}

# ------------------------------------------------------------- 6. Launch
Step 6 "Launch with the repo's engine"
$LogDir = Join-Path $env:LOCALAPPDATA "Freefall\logs"
$Log = Join-Path $LogDir ("gui-" + (Get-Date -Format "yyyyMMdd") + ".log")
$From = if (Test-Path -LiteralPath $Log) { (Get-Item -LiteralPath $Log).Length } else { 0 }
$env:FREEFALL_ENGINE = $VenvPython
Start-Process -FilePath $App | Out-Null
Info "FREEFALL_ENGINE=$VenvPython"
Info "log: $Log"

# ------------------------------------------------------------- 7. Confirm
Step 7 "Wait for the island and the engine check"
function New-Lines {
  if (-not (Test-Path -LiteralPath $Log)) { return @() }
  $Bytes = [System.IO.File]::ReadAllBytes($Log)
  if ($Bytes.Length -le $From) { return @() }
  $Text = [System.Text.Encoding]::UTF8.GetString($Bytes, [int] $From, $Bytes.Length - [int] $From)
  return @($Text -split "`r?`n" | Where-Object { $_ })
}
$Shown = $null
$Engine = $null
$Started = Get-Date
while ($true) {
  $Lines = New-Lines
  if (-not $Shown) { $Shown = $Lines | Where-Object { $_ -match "\[island\] shown at \(" } | Select-Object -First 1 }
  if (-not $Engine) { $Engine = $Lines | Where-Object { $_ -match "\[engine\] engine source=" -and $_ -match "( ok | refused:)" } | Select-Object -First 1 }
  $Elapsed = ((Get-Date) - $Started).TotalSeconds
  if ($Shown -and $Engine) { break }
  if ((-not $Shown -and $Elapsed -gt $IslandWaitSeconds) -or $Elapsed -gt $EngineWaitSeconds) { break }
  Start-Sleep -Milliseconds 250
}
$Problems = @()
if ($Shown) { Write-Host "  $Shown" -ForegroundColor Green } else { $Problems += "no 'island shown at' line within $IslandWaitSeconds s" }
if ($Engine -and $Engine -match "engine source=dev build_id=$AppId .* ok") {
  Write-Host "  $Engine" -ForegroundColor Green
} elseif ($Engine) {
  Write-Host "  $Engine" -ForegroundColor Red
  $Problems += "the engine check did not pass"
} else {
  $Problems += "no engine check line within $EngineWaitSeconds s"
}
if ($Problems.Count -gt 0) {
  Write-Host "Last lines of the log:" -ForegroundColor Yellow
  New-Lines | Select-Object -Last 40 | ForEach-Object { Write-Host "  $_" }
  Fail ($Problems -join "; ")
}
Write-Host "Gate A lines confirmed. Freefall is running with the repo's engine." -ForegroundColor Green
