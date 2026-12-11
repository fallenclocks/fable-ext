@echo off
rem FableExt patch day: update the ID table after a Fable update and open a pull request.
rem Run from a clone of the repository. See docs: Patch-Day Runbook.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0patch-day.ps1" -Game fable %*
echo.
pause
