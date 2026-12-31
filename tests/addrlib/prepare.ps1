<#
.SYNOPSIS
  Checks that scripts/addrlib/prepare.ps1 runs as documented: without -Sledgehammer, from a
  folder with a space in its name, and with a game path that ends in a backslash. A stand-in
  prepare.py writes down what it was given. No game files are used and nothing is built.

  Run: pwsh -NoProfile -File tests/addrlib/prepare.ps1   (also Windows PowerShell 5.1)
  Exits 1 on the first failed check.
#>
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$repo = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$root = Join-Path ([IO.Path]::GetTempPath()) ('fablex prepare ' + [Guid]::NewGuid().ToString('N'))
$shell = (Get-Process -Id $PID).Path
$got = Join-Path $root 'got.json'

function Assert([bool]$ok, [string]$what) {
    if (-not $ok) { Write-Host "FAIL: $what"; exit 1 }
    Write-Host "ok: $what"
}

# Runs the script in a new shell, the way the guide does, and gives the arguments it passed on.
function Invoke-Prepare([string[]]$Arguments) {
    if (Test-Path -LiteralPath $got) { Remove-Item -LiteralPath $got }
    $script:text = & {
        $ErrorActionPreference = 'Continue'
        & $shell -NoProfile -ExecutionPolicy Bypass -File $script:prepare @Arguments 2>&1 | Out-String
    }
    $script:code = $LASTEXITCODE
    if (Test-Path -LiteralPath $got) { return @(Get-Content -LiteralPath $got -Raw | ConvertFrom-Json) }
    return @()
}

try {
    $framework = Join-Path $root 'fable ext'
    $sibling = Join-Path $root 'sledgehammer'
    $other = Join-Path $root 'other tool'
    New-Item -ItemType Directory -Force -Path "$framework/scripts/addrlib", "$root/a game" | Out-Null
    $script:prepare = Join-Path $framework 'scripts/addrlib/prepare.ps1'
    Copy-Item -LiteralPath (Join-Path $repo 'scripts/addrlib/prepare.ps1') -Destination $script:prepare
    $game = Join-Path $root 'a game'
    $slash = [IO.Path]::DirectorySeparatorChar

    $null = Invoke-Prepare @($game, '-NoBuild')
    Assert ($script:code -ne 0 -and $script:text -match 'No Sledgehammer checkout') 'a missing checkout is named'

    foreach ($checkout in $sibling, $other) {
        New-Item -ItemType Directory -Force -Path "$checkout/scripts/discovery" | Out-Null
        $code = "import json, pathlib, sys`n" +
            "pathlib.Path(__file__).resolve().parents[3].joinpath('got.json').write_text(json.dumps(sys.argv))`n" +
            "sys.exit(3)`n"
        Set-Content -LiteralPath "$checkout/scripts/discovery/prepare.py" -Value $code -Encoding ascii
    }

    $passed = @(Invoke-Prepare @($game, '-NoBuild', '-Json') | ForEach-Object { $_ })
    Assert ($passed.Count -eq 5) "the sibling checkout is used without -Sledgehammer: $script:text"
    Assert ($passed[0].Replace('\', '/') -like '*/sledgehammer/scripts/discovery/prepare.py') 'it is the sibling'
    Assert ($passed[1] -eq $game -and $passed[2] -eq '--framework' -and $passed[4] -eq '--json') 'the arguments arrive'
    Assert ((Split-Path $passed[3] -Leaf) -eq 'fable ext') 'the framework is this checkout'
    Assert ($script:code -eq 3) 'the exit code is passed on'

    # Called from a running shell, the path arrives whole and the script has to pass it on whole.
    $caller = Join-Path $root 'caller.ps1'
    $line = "& '$script:prepare' '$game$slash' -NoBuild -Menu '$game$slash' -Json`nexit `$LASTEXITCODE"
    Set-Content -LiteralPath $caller -Value $line -Encoding ascii
    $direct = $script:prepare
    $script:prepare = $caller
    $passed = @(Invoke-Prepare @() | ForEach-Object { $_ })
    $script:prepare = $direct
    Assert ($passed.Count -eq 7 -and $passed[1] -eq $game -and $passed[5] -eq $game) "a slash at the end breaks nothing: $script:text"

    # Windows PowerShell 5.1 garbles such a path when it starts another shell.
    $passed = @(Invoke-Prepare @("$game$slash", '-NoBuild', '-Json') | ForEach-Object { $_ })
    $whole = $passed.Count -eq 5 -and $passed[1] -eq $game
    # The console can break the message into lines.
    $named = $passed.Count -eq 0 -and $script:code -ne 0 -and ($script:text -replace '\s+', ' ') -match 'arrived garbled'
    Assert ($whole -or $named) "a garbled path is named: $script:text"

    $passed = @(Invoke-Prepare @($game, '-NoBuild', '-Sledgehammer', $other) | ForEach-Object { $_ })
    Assert ($passed.Count -eq 4 -and $passed[0].Replace('\', '/') -like '*/other tool/*') '-Sledgehammer still wins'
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Host "prepare.ps1 checks passed in PowerShell $($PSVersionTable.PSVersion)"
exit 0
