@echo off
rem FableExt self-test in Forza Horizon 6 (offline only: needs the firewall rule from README.txt) on the Sledgehammer runtime (the Sledgehammer gate): overlay check. Needs you at the PC to answer questions.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game fh6 -Scenario overlay -Runtime sledgehammer %*
echo.
pause
