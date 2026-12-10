@echo off
rem FableExt recon drill: the release-day recon, rehearsed on Cyberpunk 2077 with a timer.
rem See docs: Release-Day Runbook > The drill.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0recon.ps1" -Game cyberpunk -Drill %*
echo.
pause
