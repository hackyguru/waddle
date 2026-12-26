# Waddle launcher: sets up PATH (yt-dlp, ffmpeg, opencode), loads JAMENDO_CLIENT_ID from
# the user environment, checks the dependencies, and starts Waddle.
# The app itself starts the MCP server (127.0.0.1:7337) and spawns OpenCode / yt-dlp / ffmpeg
# on demand - there are no other services to start.
# ASCII only on purpose: Windows PowerShell 5.1 reads BOM-less files as ANSI and would
# treat a UTF-8 em dash as a smart quote.
param([switch]$Dev)
$ErrorActionPreference = "Continue"
$scriptDir = $PSScriptRoot
$repo = Split-Path -Parent $scriptDir
$logDir = Join-Path $env:APPDATA "app.djpenguin.desktop"
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$logFile = Join-Path $logDir "launcher.log"
function Log($msg) { Add-Content -Path $logFile -Value ("{0} {1}" -f (Get-Date -Format "yyyy-MM-dd HH:mm:ss"), $msg) }

# Tools: add the usual install locations first (known ones on this machine), then keep the
# inherited PATH so any other install is still found.
$extra = @(
  (Join-Path $env:LOCALAPPDATA "Python\pythoncore-3.14-64\Scripts"),
  (Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages\Gyan.FFmpeg_Microsoft.Winget.Source_8wekyb3d8bbwe\ffmpeg-9.0.2-full_build\bin"),
  (Join-Path $env:APPDATA "npm"),
  "D:\cargo\bin"
) | Where-Object { $_.Length -gt 0 -and (Test-Path $_) }
$env:PATH = ($extra -join ";") + ";" + $env:PATH

# Jamendo key: read from the registry so a desktop launch sees it even without a fresh login
$reg = reg query "HKCU\Environment" /v JAMENDO_CLIENT_ID 2>$null
foreach ($line in $reg) {
  if ($line -match 'JAMENDO_CLIENT_ID\s+REG_SZ\s+(\S+)') { $env:JAMENDO_CLIENT_ID = $Matches[1] }
}
Log ("launch: Dev=$Dev repo=$repo JAMENDO_CLIENT_ID=" + ($(if ($env:JAMENDO_CLIENT_ID) { "set" } else { "missing" })))

foreach ($tool in @("yt-dlp", "ffmpeg", "opencode")) {
  $c = Get-Command $tool -ErrorAction SilentlyContinue
  Log ("tool {0}: {1}" -f $tool, $(if ($c) { $c.Source } else { "MISSING" }))
}

if ($Dev) {
  $devBat = Join-Path $scriptDir "start-waddle-dev-run.bat"
  if (-not (Test-Path $devBat)) {
    Log "dev bat not found: $devBat"
    exit 1
  }
  Log "starting dev stack (pnpm tauri dev)"
  $env:CARGO_HOME = "D:\cargo"; $env:RUSTUP_HOME = "D:\rustup"; $env:CARGO_TARGET_DIR = "D:\waddle-target"
  $env:LIBCLANG_PATH = "D:\LLVM-full\clang+llvm-20.1.8-x86_64-pc-windows-msvc\bin"
  Start-Process -FilePath "cmd.exe" -ArgumentList "/c", $devBat -WorkingDirectory $repo -WindowStyle Hidden | Out-Null
  exit 0
}

$candidates = @()
if ($env:WADDLE_EXE) { $candidates += $env:WADDLE_EXE }
$candidates += @(
  # the installed 1.1.0 copy (NSIS installs per user into %LOCALAPPDATA%\Waddle)
  (Join-Path $env:LOCALAPPDATA "Waddle\djpenguin.exe"),
  (Join-Path $env:LOCALAPPDATA "Waddle\Waddle.exe"),
  (Join-Path $env:LOCALAPPDATA "Programs\Waddle\Waddle.exe")
)
if ($env:CARGO_TARGET_DIR) { $candidates += @((Join-Path $env:CARGO_TARGET_DIR "release\djpenguin.exe"), (Join-Path $env:CARGO_TARGET_DIR "release\Waddle.exe")) }
$candidates += @(
  (Join-Path $repo "src-tauri\target\release\djpenguin.exe"),
  "D:\waddle-target\release\djpenguin.exe",
  "D:\waddle-target\release\Waddle.exe"
)
$exe = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $exe) {
  Log "Waddle release exe not found (looked in: $($candidates -join ', '))"
  exit 1
}

$listening = Get-NetTCPConnection -LocalPort 7337 -State Listen -ErrorAction SilentlyContinue
if ($listening) {
  Log "already running (port 7337 in use by PID $($listening[0].OwningProcess)) - not starting a second copy"
  exit 0
}

Log "starting $exe"
Start-Process -FilePath $exe -WorkingDirectory (Split-Path $exe) | Out-Null
