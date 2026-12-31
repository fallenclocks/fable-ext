<#
.SYNOPSIS
  Runs the self-test's live link checks, and the start after the planned crash, against the
  small test game (dummy-dx12-host), so that a change can be tried without a real game.
  Windows only.

.PARAMETER GameDir
  A folder with the test game and FableExt, as the self-test bundle workflow stages it.

.PARAMETER Fablex
  fablex.exe.
#>
param(
    [Parameter(Mandatory = $true)][string]$GameDir,
    [Parameter(Mandatory = $true)][string]$Fablex
)
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$repo = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $repo 'scripts/selftest/selftest.ps1'), [ref]$null, [ref]$errors)
if ($errors) { throw "selftest.ps1 does not parse: $($errors[0])" }
foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false)) {
    . ([scriptblock]::Create($fn.Extent.Text))
}

$GameDir = (Resolve-Path $GameDir).Path
$Fablex = (Resolve-Path $Fablex).Path
$mods = Join-Path $GameDir 'FableExtMods'
$results = "$mods/_runtime/selftest/results.jsonl"
$configFile = "$mods/_config/fablex.toml"
$config = Get-Content -LiteralPath $configFile -Raw
$pluginConfig = "$mods/_config/fablex_selftest_native.toml"

function Start-TestGame([string]$nonce, [string[]]$cases) {
    Write-Utf8 "$mods/_selftest/plan.json" (@{ nonce = $nonce; scenario = 'ci-live'; cases = $cases } | ConvertTo-Json -Depth 4)
    $p = Start-Process -FilePath "$GameDir/dummy-dx12-host.exe" -PassThru -WorkingDirectory $GameDir `
        -ArgumentList @('--mode', 'selftest', '--stay', '--mods-dir', "`"$mods`"")
    $null = $p.Handle
    return $p
}
function Wait-Done($game, [string]$nonce) {
    $until = (Get-Date).AddSeconds(90)
    while (@((Read-JsonLines $results) | Where-Object { $_.type -eq 'done' -and $_.nonce -eq $nonce }).Count -eq 0) {
        if ($game.HasExited) { throw "the test game ended before its checks were done ($nonce)" }
        if ((Get-Date) -gt $until) { throw "the test game did not finish its own checks ($nonce)" }
        Start-Sleep -Milliseconds 500
    }
}
function Stop-TestGame($game) {
    if ($game.HasExited) { return }
    [void]$game.CloseMainWindow()
    if (-not $game.WaitForExit(20000)) { $game.Kill() }
}

$rows = @()
$game = $null
try {
    if (Test-Path "$mods/_runtime") { Remove-Item "$mods/_runtime" -Recurse -Force }
    Write-Utf8 $configFile ($config -replace 'hot_reload = true', "hot_reload = true`r`nlive_link = true")

    $game = Start-TestGame 'live' @('boot.stage0')
    Wait-Done $game 'live'
    $rows += Get-LiveRows $Fablex $mods
    Stop-TestGame $game

    Write-Utf8 $pluginConfig 'fault_on_tick = true'
    $started = Get-Date
    $game = Start-TestGame 'crash' @('boot.stage0')
    if (-not $game.WaitForExit(90000)) { throw 'the test plugin did not crash the test game' }
    $zip = $null
    while (-not $zip -and ((Get-Date) - $started).TotalSeconds -lt 120) {
        Start-Sleep -Seconds 1
        $zip = Get-ChildItem "$mods/_runtime/crash_reports" -Filter 'crash_report_*.zip' -ErrorAction SilentlyContinue | Select-Object -First 1
    }
    if (-not $zip) { throw 'no crash report was written' }
    Start-Sleep -Seconds 2
    if ((Get-CrashAttribution $zip.FullName) -ne 'fablex_selftest_native') { throw 'the crash report does not blame the test plugin' }

    $game = Start-TestGame 'restart' @('boot.stage0', 'boot.safety_armed')
    Wait-Done $game 'restart'
    $rows += Get-RestartRows $Fablex $mods $game
    Stop-TestGame $game
} finally {
    if ($game) { Stop-TestGame $game }
    Write-Utf8 $configFile $config
    Remove-Item -LiteralPath $pluginConfig -Force -ErrorAction SilentlyContinue
}
foreach ($r in $rows) { Write-Host ('{0,-5} {1,-24} {2}' -f $r.Status, $r.Id, $r.Detail) }
$bad = @($rows | Where-Object { $_.Status -ne 'PASS' })
if ($bad.Count -gt 0 -or $rows.Count -ne 6) { throw "$($bad.Count) of $($rows.Count) checks did not pass (expected 6 passes)" }
