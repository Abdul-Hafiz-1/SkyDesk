# Packages a clean, self-contained Windows 11 x64 portable ZIP of SkyDesk.
# Contains ZERO personal settings, API keys, diagnostics logs, or screenshots.

param(
    [string]$Version = "",
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

if (-not $Version) {
    $toml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
    if ($toml -match 'version\s*=\s*"([^"]+)"') {
        $Version = "v" + $Matches[1]
    } else {
        $Version = "v0.1.0"
    }
}
if (-not $OutDir) {
    $OutDir = Join-Path $RepoRoot "dist"
}

$ExePath = Join-Path $RepoRoot "target\release\skydesk.exe"
if (-not (Test-Path $ExePath)) {
    throw "Release binary not found at $ExePath. Run 'cargo build --release' first."
}

$PkgName = "SkyDesk-$Version-win64"
$StageDir = Join-Path $OutDir $PkgName
$ZipPath = Join-Path $OutDir "$PkgName.zip"

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
New-Item -ItemType Directory -Force -Path (Join-Path $StageDir "scripts") | Out-Null

# Binary
Copy-Item -Force $ExePath (Join-Path $StageDir "skydesk.exe")

# User-facing launchers & setup
Copy-Item -Force (Join-Path $RepoRoot "packaging\Launch-SkyDesk.bat") (Join-Path $StageDir "Launch-SkyDesk.bat")
Copy-Item -Force (Join-Path $RepoRoot "packaging\Setup-SkyDesk.ps1") (Join-Path $StageDir "Setup-SkyDesk.ps1")
Copy-Item -Force (Join-Path $RepoRoot "requirements.txt") (Join-Path $StageDir "requirements.txt")

# Runtime Python worker scripts ONLY (no dev test harnesses or __pycache__)
$Workers = @("gemini_live.py", "cdp_bridge.py", "uia_bridge.py", "parakeet_stt.py", "tts_worker.py")
foreach ($w in $Workers) {
    $src = Join-Path $RepoRoot "scripts\$w"
    if (Test-Path $src) {
        Copy-Item -Force $src (Join-Path $StageDir "scripts\$w")
    } else {
        throw "Required runtime worker missing: $src"
    }
}

# Documentation & License
foreach ($doc in @("README.md", "INSTALLATION.md", "CONFIGURATION.md", "TROUBLESHOOTING.md", "LICENSE")) {
    $src = Join-Path $RepoRoot $doc
    if (Test-Path $src) {
        Copy-Item -Force $src (Join-Path $StageDir $doc)
    }
}

# Secret sanity gate before zipping
$forbidden = Get-ChildItem -Recurse -File $StageDir | Where-Object {
    $_.Name -match 'settings\.json|notes\.json|\.env$|diagnostics\.jsonl|procedures\.json|active_form\.json|\.onnx$'
}
if ($forbidden) {
    throw "Forbidden personal/secret file detected in staging directory: $($forbidden.FullName)"
}

Compress-Archive -Path $StageDir -DestinationPath $ZipPath -CompressionLevel Optimal
$hash = (Get-FileHash -Algorithm SHA256 $ZipPath).Hash.ToLower()
$checksumLine = "$hash  $PkgName.zip"
Set-Content -Path (Join-Path $OutDir "SHA256SUMS.txt") -Value $checksumLine -Encoding ASCII

$sizeMB = [math]::Round((Get-Item $ZipPath).Length / 1MB, 2)
Write-Host "Packaged: $ZipPath ($sizeMB MB)" -ForegroundColor Green
Write-Host "SHA-256 : $hash" -ForegroundColor Cyan
