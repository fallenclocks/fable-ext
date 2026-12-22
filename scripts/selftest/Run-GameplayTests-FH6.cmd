@echo off
rem FableExt gameplay tests in Forza Horizon 6 (offline only): checks that what FableExt knows about the game still works.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game fh6 -Scenario gameplay %*
echo.
pause
