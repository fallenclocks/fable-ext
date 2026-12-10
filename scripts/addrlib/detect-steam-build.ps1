<#
.SYNOPSIS
  Reads the installed game's Steam build ID and EXE path on the self-hosted runner.

.DESCRIPTION
  Runs only on the local/self-hosted regeneration runner. Reads
  steamapps/appmanifest_<AppId>.acf from the local Steam library; it never logs in
  to Steam and needs no credentials. Writes steam_build_id, exe_path and
  exe_version to $GITHUB_OUTPUT, and prints only those values.

  Required runner environment (set on the runner machine, never in the repo):
    FABLE_GAME_DIR   Game install folder, e.g. D:\SteamLibrary\steamapps\common\Fable
    FABLE_EXE_NAME   Game executable file name inside FABLE_GAME_DIR
  Required repository variable:
    FABLE_STEAM_APP_ID
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)] [string] $AppId,
  [Parameter(Mandatory = $true)] [string] $GameDir,
  [Parameter(Mandatory = $true)] [string] $ExeName
)
$ErrorActionPreference = 'Stop'

$steamapps = Split-Path (Split-Path $GameDir -Parent) -Parent
$manifest = Join-Path $steamapps "appmanifest_$AppId.acf"
if (-not (Test-Path $manifest)) { throw "Steam app manifest not found: $manifest" }

$match = Select-String -Path $manifest -Pattern '^\s*"buildid"\s+"(\d+)"' | Select-Object -First 1
if (-not $match) { throw "No buildid in $manifest" }
$buildId = $match.Matches[0].Groups[1].Value

$exe = Join-Path $GameDir $ExeName
if (-not (Test-Path $exe)) { throw "Game executable not found: $exe" }
$version = (Get-Item $exe).VersionInfo.FileVersion
if (-not $version) { $version = '' }

Write-Host "steam_build_id=$buildId exe_version=$version"
"steam_build_id=$buildId" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
"exe_path=$exe" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
"exe_version=$version" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
