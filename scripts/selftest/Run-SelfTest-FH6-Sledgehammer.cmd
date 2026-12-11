@echo off
rem FableExt self-test in Forza Horizon 6 (offline only: needs the firewall rule from README.txt) on the Sledgehammer runtime (the Sledgehammer gate): double-click to run the automated checks.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0selftest.ps1" -Game fh6 -Runtime sledgehammer %*
echo.
pause
