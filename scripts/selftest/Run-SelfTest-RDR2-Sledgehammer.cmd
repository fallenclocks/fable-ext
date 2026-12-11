@echo off
rem FableExt self-test in Red Dead Redemption 2 (Story Mode, DirectX 12) on the Sledgehammer runtime (the Sledgehammer gate): double-click to run the automated checks.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game rdr2 -Runtime sledgehammer %*
echo.
pause
