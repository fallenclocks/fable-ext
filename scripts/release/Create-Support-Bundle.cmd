@echo off
setlocal DisableDelayedExpansion
rem Creates a privacy-safe bug-report ZIP in FableExtMods\_runtime\ without invoking PowerShell.
if not exist "%~dp0_bin\fablex.exe" goto failed
"%~dp0_bin\fablex.exe" doctor --bundle
if errorlevel 2 goto failed

echo.
echo Created a privacy-safe support bundle in FableExtMods\_runtime\.
echo Attach that ZIP file to your bug report. Crash dumps and user profile paths are excluded.
echo.
pause
exit /b 0

:failed
echo.
echo Could not create a support bundle. Check write permissions and ensure _bin\fablex.exe exists.
echo.
pause
exit /b 1
