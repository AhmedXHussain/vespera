@echo off
setlocal
set "SCRIPT=%~dp0setup.ps1"
where pwsh >nul 2>&1
if not errorlevel 1 (
    pwsh -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" %*
) else (
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" %*
)
if errorlevel 1 (
    echo.
    echo Vespera setup failed. See the error above.
    pause
    exit /b 1
)
echo.
pause
