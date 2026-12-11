@echo off
rem FableExt self-test in Cyberpunk 2077 on the Sledgehammer runtime (the Sledgehammer gate): overlay check. Needs you at the PC to answer questions.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Scenario overlay -Runtime sledgehammer %*
echo.
pause
