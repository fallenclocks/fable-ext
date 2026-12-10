<#
.SYNOPSIS
  Checks Send-ReportComment (scripts/selftest/ingame-report.ps1), the "post the in-game
  report to the pull request" step, against a fake gh. Nothing is posted anywhere.

  Run: pwsh -NoProfile -File tests/selftest/post-report.ps1   (also Windows PowerShell 5.1)
  Exits 1 if a check failed.
#>
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$repo = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
. (Join-Path $repo 'scripts/selftest/ingame-report.ps1')
$fakeGh = Join-Path $PSScriptRoot 'fake-gh/gh.ps1'

# Capture the console text and script the answers typed at the prompts.
$script:said = New-Object System.Collections.Generic.List[string]
$script:answers = New-Object System.Collections.Generic.Queue[string]
$script:prompts = New-Object System.Collections.Generic.List[string]
function Write-Host { param([Parameter(Position = 0)]$Object, $ForegroundColor) $script:said.Add([string]$Object) }
function Read-Host {
    param([Parameter(Position = 0)][string]$Prompt)
    $script:prompts.Add($Prompt)
    if ($script:answers.Count -eq 0) { throw "unexpected prompt: $Prompt" }
    return $script:answers.Dequeue()
}

$failed = 0
function Check([string]$name, [bool]$ok) {
    if ($ok) { [Console]::WriteLine("ok    $name") } else { [Console]::WriteLine("FAIL  $name"); $script:failed++ }
}

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("fablex-post-" + [guid]::NewGuid().ToString('N'))
$run = Join-Path $tmp 'run'
New-Item -ItemType Directory -Force -Path $run | Out-Null
$commentText = "<!-- fablex-ingame-report -->`n### FableExt in-game test: PASSED`n`n" + '```json fablex-ingame-report' + "`n{`"a`":`"<b> & 'c'`"}`n" + '```' + "`n"
[System.IO.File]::WriteAllText((Join-Path $run 'pr-comment.md'), $commentText, (New-Object System.Text.UTF8Encoding($false)))
$commit = 'a' * 40
$env:FAKE_GH_LOG = Join-Path $tmp 'gh.log'
$env:FAKE_GH_POSTED = Join-Path $tmp 'posted.json'
$env:FAKE_GH_HEAD = $commit
$env:FAKE_GH_LOOKUP_PR = '0'
$env:FAKE_GH_SIGNED_OUT = ''
$stamp = [pscustomobject]@{ commit = $commit; repo = 'o/r'; pr = 7 }

function Reset([string[]]$typed) {
    $script:said.Clear(); $script:prompts.Clear(); $script:answers.Clear()
    foreach ($t in $typed) { $script:answers.Enqueue($t) }
    foreach ($f in @($env:FAKE_GH_LOG, $env:FAKE_GH_POSTED)) { if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force } }
}
function GhCalls { if (Test-Path -LiteralPath $env:FAKE_GH_LOG) { return @(Get-Content -LiteralPath $env:FAKE_GH_LOG) } else { return @() } }
function Posted { return @(GhCalls | Where-Object { $_ -like 'api --method POST*' }).Count -gt 0 }

try {
    # 1. The tester says yes: posted once, as the tester's own login, with the exact comment.
    Reset @('y')
    $url = Send-ReportComment -RunDir $run -Stamp $stamp -Commit $commit -GhPath $fakeGh
    Check 'yes posts and returns the comment URL' ($url -eq 'https://github.com/o/r/pull/7#issuecomment-1')
    Check 'the prompt names the GitHub account' ((@($script:prompts) -join ' ') -match 'as tester-login')
    Check 'the account is also shown on its own line' (@($script:said | Where-Object { $_ -match 'posted as GitHub user: tester-login' }).Count -eq 1)
    Check 'posts to the bundle''s pull request' (@(GhCalls | Where-Object { $_ -like 'api --method POST repos/o/r/issues/7/comments *' }).Count -eq 1)
    $sent = (Get-Content -LiteralPath $env:FAKE_GH_POSTED -Raw | ConvertFrom-Json).body
    Check 'the posted body is pr-comment.md byte for byte' ($sent -ceq $commentText)
    Check 'the temporary payload file is removed' (-not (Test-Path -LiteralPath (Join-Path $run 'pr-comment.post.json')))
    Check 'no head-mismatch warning for the latest commit' (@($script:said | Where-Object { $_ -match 'newer commits' }).Count -eq 0)

    # 2. The tester says no (or just presses Enter): nothing is posted.
    foreach ($typed in @('n', '')) {
        Reset @($typed)
        $url = Send-ReportComment -RunDir $run -Stamp $stamp -Commit $commit -GhPath $fakeGh
        Check "answer '$typed' posts nothing" (($null -eq $url) -and -not (Posted))
    }

    # 3. No gh: no prompt, nothing posted, install hint shown.
    Reset @()
    $url = Send-ReportComment -RunDir $run -Stamp $stamp -Commit $commit -GhPath (Join-Path $tmp 'missing-gh.ps1')
    Check 'missing gh falls back without asking' (($null -eq $url) -and $script:prompts.Count -eq 0)
    Check 'missing gh prints the install hint' (@($script:said | Where-Object { $_ -match 'winget install --id GitHub.cli' }).Count -eq 1)

    # 4. gh not signed in: no prompt, nothing posted.
    Reset @()
    $env:FAKE_GH_SIGNED_OUT = '1'
    $url = Send-ReportComment -RunDir $run -Stamp $stamp -Commit $commit -GhPath $fakeGh
    $env:FAKE_GH_SIGNED_OUT = ''
    Check 'signed-out gh falls back without asking' (($null -eq $url) -and $script:prompts.Count -eq 0 -and -not (Posted))

    # 5. Bundle without a PR number (e.g. built on main): found from the commit.
    Reset @('y')
    $env:FAKE_GH_LOOKUP_PR = '7'
    $url = Send-ReportComment -RunDir $run -Stamp ([pscustomobject]@{ commit = $commit; repo = 'o/r'; pr = 0 }) -Commit $commit -GhPath $fakeGh
    $env:FAKE_GH_LOOKUP_PR = '0'
    Check 'PR found from the tested commit' (($null -ne $url) -and @(GhCalls | Where-Object { $_ -like "api repos/o/r/commits/$commit/pulls *" }).Count -eq 1)

    # 6. No PR found: the tester types it, or skips.
    Reset @('#7', 'y')
    $url = Send-ReportComment -RunDir $run -Stamp ([pscustomobject]@{ commit = $commit; repo = 'o/r' }) -Commit $commit -GhPath $fakeGh
    Check 'typed PR number is used' ($null -ne $url)
    Reset @('')
    $url = Send-ReportComment -RunDir $run -Stamp ([pscustomobject]@{ commit = $commit; repo = 'o/r' }) -Commit $commit -GhPath $fakeGh
    Check 'empty PR number skips posting' (($null -eq $url) -and -not (Posted))

    # 7. The PR moved on since the bundle was built: warned, still the tester's choice.
    Reset @('n')
    $env:FAKE_GH_HEAD = 'b' * 40
    [void](Send-ReportComment -RunDir $run -Stamp $stamp -Commit $commit -GhPath $fakeGh)
    $env:FAKE_GH_HEAD = $commit
    Check 'older commit is warned about' (@($script:said | Where-Object { $_ -match 'newer commits' }).Count -eq 1)

    # 8. A repo name that is not owner/name falls back to the project repository.
    Reset @('n')
    [void](Send-ReportComment -RunDir $run -Stamp ([pscustomobject]@{ repo = 'x; rm -rf /'; pr = 7 }) -Commit $commit -GhPath $fakeGh)
    Check 'odd repo names are ignored' (@(GhCalls | Where-Object { $_ -like "api repos/$($script:DefaultReportRepo)/pulls/7 *" }).Count -eq 1)
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failed -gt 0) { [Console]::WriteLine("$failed check(s) failed"); exit 1 }
[Console]::WriteLine('all post-report checks passed')
exit 0
