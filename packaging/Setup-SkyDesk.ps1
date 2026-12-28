# One-click Setup for SkyDesk Portable (Windows 10/11 x64)
# - Verifies Python 3.11+ is installed
# - Installs free open-source worker dependencies (websockets, sounddevice, numpy, pywinauto, onnx-asr, piper-tts)
# - Copies bundled worker scripts into %LOCALAPPDATA%\SkyDesk\
# - Creates an optional Desktop shortcut

param(
    [switch]$SkipShortcut,
    [switch]$CoreOnly
)

$ErrorActionPreference = "Stop"
$AppDir = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path (Join-Path $AppDir "skydesk.exe"))) {
    $AppDir = $PSScriptRoot
}

Write-Host "=== SkyDesk Setup ===" -ForegroundColor Cyan

# 1. Verify Python
$py = Get-Command python -ErrorAction SilentlyContinue
if (-not $py) {
    Write-Host "Python 3.11+ was not found on PATH." -ForegroundColor Yellow
    Write-Host "Install Python free via winget (winget install -e --id Python.Python.3.11) or https://www.python.org/downloads/." -ForegroundColor Yellow
    exit 1
}
$ver = & python --version 2>&1
Write-Host "Found: $ver" -ForegroundColor Green

# 2. Install free open-source Python dependencies
if ($CoreOnly) {
    Write-Host "Installing core worker packages (websockets, sounddevice, numpy, pywinauto)..." -ForegroundColor Cyan
    & python -m pip install --upgrade pip
    & python -m pip install websockets sounddevice numpy pywinauto
} else {
    $req = Join-Path $AppDir "requirements.txt"
    if (Test-Path $req) {
        Write-Host "Installing Python worker packages from requirements.txt..." -ForegroundColor Cyan
        & python -m pip install --upgrade pip
        & python -m pip install -r $req
    } else {
        Write-Host "requirements.txt not found — skipping pip install." -ForegroundColor Yellow
    }
}

# 3. Mirror worker scripts to %LOCALAPPDATA%\SkyDesk\
$dataDir = Join-Path $env:LOCALAPPDATA "SkyDesk"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
$scriptsDir = Join-Path $AppDir "scripts"
if (Test-Path $scriptsDir) {
    foreach ($name in @("gemini_live.py", "cdp_bridge.py", "uia_bridge.py", "parakeet_stt.py", "tts_worker.py")) {
        $src = Join-Path $scriptsDir $name
        if (Test-Path $src) {
            Copy-Item -Force $src (Join-Path $dataDir $name)
        }
    }
    Write-Host "Synced worker scripts to $dataDir" -ForegroundColor Green
}

# 4. Create Desktop shortcut
if (-not $SkipShortcut) {
    $exePath = Join-Path $AppDir "skydesk.exe"
    if (Test-Path $exePath) {
        $desktop = [Environment]::GetFolderPath("Desktop")
        $lnkPath = Join-Path $desktop "SkyDesk.lnk"
        $wsh = New-Object -ComObject WScript.Shell
        $sc = $wsh.CreateShortcut($lnkPath)
        $sc.TargetPath = $exePath
        $sc.WorkingDirectory = $AppDir
        $sc.Description = "SkyDesk — Free Windows Desktop AI Assistant"
        $sc.Save()
        Write-Host "Created Desktop shortcut: $lnkPath" -ForegroundColor Green
    }
}

Write-Host ""
Write-Host "Setup complete! Launch SkyDesk via Launch-SkyDesk.bat or skydesk.exe." -ForegroundColor Green
Write-Host "Optional: Paste a free Google AI Studio (Gemini) or Groq key inside Settings (stored encrypted via Windows DPAPI)." -ForegroundColor Cyan
