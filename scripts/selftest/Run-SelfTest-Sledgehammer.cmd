@echo off
rem FableExt self-test in Cyberpunk 2077 on the Sledgehammer runtime (the Sledgehammer gate): double-click to run the automated checks.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Runtime sledgehammer %*
echo.
pause
