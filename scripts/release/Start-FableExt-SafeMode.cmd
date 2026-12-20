@echo off
setlocal DisableDelayedExpansion
set "FX_SAFE_MODS_DIR=%~dp0"
rem An empty marker requests NoMods. CreateNew preserves any pending request.
if not exist "%~dp0_bin\fablex.exe" goto failed
"%~dp0_bin\fablex.exe" doctor --request-safe-mode
if errorlevel 1 goto failed
if not errorlevel 0 goto failed

echo Requested the next FableExt start without mods.
echo Before loading a save, look for this launch's FX-W081 entry for no_mods in
echo FableExtMods\_runtime\logs\fablex.jsonl.
echo Back up saves and co-saves together. Use a separate save slot during recovery.
echo Recovery leaves existing co-saves in place and does not update mod data.
pause
exit /b 0

:failed
echo Could not create a new safe mode request.
echo Check write permissions and look for an existing _config\safe_mode_once request.
echo Keep any existing request intact.
pause
exit /b 1
