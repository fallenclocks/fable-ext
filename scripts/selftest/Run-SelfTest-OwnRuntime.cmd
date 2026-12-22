@echo off
rem FableExt self-test in Cyberpunk 2077 on FableExt's own runtime (the fallback): double-click to run the automated checks.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Runtime fablex %*
echo.
pause
