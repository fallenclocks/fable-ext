@echo off
rem FableExt self-test in Red Dead Redemption 2: overlay check. Needs you at the PC to answer questions.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game rdr2 -Scenario overlay %*
echo.
pause
