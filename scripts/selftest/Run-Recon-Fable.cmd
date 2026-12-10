@echo off
rem FableExt release-day recon for Fable (Feb 18 2027): finds the build, surveys the install,
rem searches for the lifecycle functions and runs the self-test, timing every step.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0recon.ps1" -Game fable %*
echo.
pause
