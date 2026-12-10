@echo off
rem FableExt self-test: overlay check. Needs you at the PC to answer questions.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game cyberpunk -Scenario overlay %*
echo.
pause
