@echo off
rem FableExt self-test in Red Dead Redemption 2 (Story Mode, DirectX 12) on FableExt's own runtime (the fallback): double-click to run the automated checks.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game rdr2 -Runtime fablex %*
echo.
pause
