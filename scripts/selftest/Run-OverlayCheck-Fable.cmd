@echo off
rem FableExt self-test in Fable: overlay check. Needs you at the PC to answer questions.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game fable -Scenario overlay %*
echo.
pause
