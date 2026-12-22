@echo off
rem FableExt gameplay tests in Cyberpunk 2077: checks that what FableExt knows about the game still works.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game cyberpunk -Scenario gameplay %*
echo.
pause
