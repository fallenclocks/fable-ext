@echo off
rem Sledgehammer's own standalone self-test in Forza Horizon 6, run with fable-ext's fh6 profile (offline only: needs the firewall rule from README.txt): double-click to run.
rem Needs Sledgehammer's self-test bundle next to this folder, as sledgehammer-selftest, or SLEDGEHAMMER_SELFTEST set to its folder.
setlocal
cd /d "%~dp0"
set "SH=%SLEDGEHAMMER_SELFTEST%"
if not defined SH set "SH=%~dp0..\sledgehammer-selftest"
if not exist "%SH%\selftest.ps1" goto missing
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%SH%\selftest.ps1" -GameProfile "%~dp0games\fh6.psd1" -OutDir "%~dp0local\sledgehammer-selftest" %*
echo.
pause

:missing
echo Sledgehammer's self-test was not found in "%SH%".
echo Download sledgehammer-selftest-win64.zip from
echo   https://github.com/fallenclocks/sledgehammer/releases/tag/selftest-latest
echo and extract it next to this folder, so that sledgehammer-selftest sits beside it,
echo or set SLEDGEHAMMER_SELFTEST to the folder you extracted it to.
echo.
pause
exit /b 1
