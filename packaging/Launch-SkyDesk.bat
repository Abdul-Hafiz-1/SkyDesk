@echo off
setlocal
cd /d "%~dp0"

if not exist "skydesk.exe" (
    echo [SkyDesk] skydesk.exe was not found next to this launcher.
    echo Please extract the entire ZIP archive before launching.
    pause
    exit /b 1
)

python -c "import websockets, sounddevice, numpy, pywinauto" >nul 2>&1
if errorlevel 1 (
    echo [SkyDesk] First-time setup: installing free Python worker packages...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0Setup-SkyDesk.ps1"
    if errorlevel 1 (
        echo.
        echo [SkyDesk] Setup could not finish automatically. You can still run SkyDesk in local-only mode.
        pause
    )
)

start "" "%~dp0skydesk.exe"
endlocal
