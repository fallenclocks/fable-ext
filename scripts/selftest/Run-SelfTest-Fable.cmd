@echo off
rem FableExt self-test in Fable (from Early Access, Feb 18 2027): double-click to run the automated checks.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game fable %*
echo.
pause
