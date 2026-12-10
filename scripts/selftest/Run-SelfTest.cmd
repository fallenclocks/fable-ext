@echo off
rem FableExt self-test: double-click to run the automated checks in Cyberpunk 2077.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game cyberpunk %*
echo.
pause
