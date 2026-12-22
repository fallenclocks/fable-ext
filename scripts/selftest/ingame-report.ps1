# In-game test report: a small result file bound to the exact build that was tested.
#
# Used in two places:
#   - the "Self-test bundle" CI workflow dot-sources it to stamp the bundle (BUILD.json and
#     BUNDLE-FILES.sha256), and
#   - selftest.ps1 dot-sources it to write ingame-report.json after a run, optionally sign it
#     with ssh-keygen, and build the pull request comment that carries it.
#
# The CI side (scripts/ingame-report/verify_report.py) checks that the report's commit is the
# pull request's head and that its bundle hash matches a bundle CI built from that commit.
# Windows PowerShell 5.1 compatible.

$script:IngameReportFormat = 'fablex-ingame-report/1'
$script:IngameSignNamespace = 'fablex-ingame-report'
# Files that describe the bundle rather than belong to it, plus the tester's local output.
$script:BundleDigestSkip = @('BUILD.json', 'BUILD.txt', 'BUNDLE-FILES.sha256')

function Get-BundleDigest([string]$root) {
    # sha256sum-style list of every file in the bundle (relative paths with '/', sorted
    # ordinally), and the SHA-256 of that list. CI and the runner both use this function, so
    # both sides list the same files in the same order.
    $root = (Resolve-Path -LiteralPath $root).Path.TrimEnd('\', '/')
    $entries = @()
    foreach ($f in Get-ChildItem -LiteralPath $root -Recurse -File -Force) {
        $rel = $f.FullName.Substring($root.Length + 1) -replace '\\', '/'
        if ($rel -like 'local/*' -or $script:BundleDigestSkip -contains $rel) { continue }
        $entries += $rel
    }
    [string[]]$sorted = $entries
    [Array]::Sort($sorted, [System.StringComparer]::Ordinal)
    $sb = New-Object System.Text.StringBuilder
    foreach ($rel in $sorted) {
        $h = (Get-FileHash -LiteralPath (Join-Path $root $rel) -Algorithm SHA256).Hash.ToLower()
        [void]$sb.Append("$h  $rel`n")
    }
    $text = $sb.ToString()
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $digest = -join ($sha.ComputeHash([System.Text.UTF8Encoding]::new($false).GetBytes($text)) | ForEach-Object { $_.ToString('x2') })
    return @{ Text = $text; Digest = $digest; Files = $sorted.Count }
}

function Write-BundleStamp([string]$root, [string]$commit, [string]$builtFrom, [string]$repo = '', [int]$pr = 0) {
    # CI only: write BUNDLE-FILES.sha256 and BUILD.json into the assembled bundle. $repo and
    # $pr name the pull request the bundle was built for, so the runner can offer to post
    # the report there (BUILD.json is not part of the bundle hash).
    $d = Get-BundleDigest $root
    $enc = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText((Join-Path $root 'BUNDLE-FILES.sha256'), $d.Text, $enc)
    $build = [ordered]@{
        format        = 'fablex-selftest-bundle/1'
        commit        = $commit
        built_from    = $builtFrom
        bundle_sha256 = $d.Digest
        files         = $d.Files
        repo          = $repo
        pr            = $pr
    }
    [System.IO.File]::WriteAllText((Join-Path $root 'BUILD.json'), ((ConvertTo-Json -InputObject $build -Compress) + "`n"), $enc)
    return $d
}

function Read-BundleStamp([string]$root) {
    $p = Join-Path $root 'BUILD.json'
    if (-not (Test-Path -LiteralPath $p)) { return $null }
    try { return (Get-Content -LiteralPath $p -Raw | ConvertFrom-Json) } catch { return $null }
}

function Invoke-ReportSign([string]$file, [string]$key) {
    # Signs $file with an SSH key (ssh-keygen -Y sign). Returns the armored signature, or
    # $null with a warning when signing is not possible. The private key never leaves this PC.
    if (-not $key) { return $null }
    if (-not (Test-Path -LiteralPath $key)) { Write-Host "    !!  signing key not found: $key (report left unsigned)" -ForegroundColor Yellow; return $null }
    $exe = Get-Command ssh-keygen -ErrorAction SilentlyContinue
    if (-not $exe) { Write-Host '    !!  ssh-keygen not found (Settings > Apps > Optional features > OpenSSH Client); report left unsigned' -ForegroundColor Yellow; return $null }
    $sig = "$file.sig"
    if (Test-Path -LiteralPath $sig) { Remove-Item -LiteralPath $sig -Force }
    & $exe.Source -Y sign -f $key -n $script:IngameSignNamespace $file
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $sig)) {
        Write-Host '    !!  ssh-keygen could not sign the report (report left unsigned)' -ForegroundColor Yellow
        return $null
    }
    return ((Get-Content -LiteralPath $sig -Raw) -replace "`r", '').Trim()
}

function Write-IngameReport {
    param(
        [string]$RunDir, [string]$BundleDir, $Rows, $Meta, [string]$Overall, [string]$Summary,
        [string]$ExeHash, $Stamp, $Digest, [string]$SignKey
    )
    $counts = [ordered]@{ pass = 0; fail = 0; skip = 0; canary_ok = 0; harness_broken = 0 }
    $results = @()
    foreach ($r in $Rows) {
        $v = Get-Verdict $r
        # The report format has no words for these. Not a pass, so never counted as one.
        if ($v -eq 'UNSTABLE') { $v = 'FAIL' }
        if (@('NOT_MAPPED', 'MANUAL') -contains $v) { $v = 'SKIP' }
        switch ($v) { 'PASS' { $counts.pass++ } 'FAIL' { $counts.fail++ } 'SKIP' { $counts.skip++ } 'OK' { $counts.canary_ok++ } 'BROKEN' { $counts.harness_broken++ } }
        $results += , @([string]$r.Scenario, [string]$r.Id, [string]$v)
    }
    $commit = ''
    $stampDigest = ''
    if ($Stamp) { $commit = [string]$Stamp.commit; $stampDigest = [string]$Stamp.bundle_sha256 }
    $report = [ordered]@{
        format          = $script:IngameReportFormat
        commit          = $commit
        bundle_sha256   = $Digest
        bundle_modified = (-not $stampDigest) -or ($stampDigest -ne $Digest)
        game            = [string]$Meta.Game
        game_build      = [string]$Meta.SteamBuild
        exe_sha256      = $ExeHash
        scenarios       = @($Meta.Scenarios)
        verdict         = $Overall
        counts          = $counts
        results         = $results
        finished_at     = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    }
    # One line, no trailing newline: the exact bytes that get signed and pasted.
    $json = ConvertTo-Json -InputObject $report -Compress -Depth 5
    $file = Join-Path $RunDir 'ingame-report.json'
    [System.IO.File]::WriteAllText($file, $json, (New-Object System.Text.UTF8Encoding($false)))

    if ($report.bundle_modified) {
        Write-Host '    !!  this bundle does not match the BUILD.json CI wrote (files changed or missing), so a pull request will not accept this report' -ForegroundColor Yellow
    }
    $sig = Invoke-ReportSign $file $SignKey

    $short = if ($commit.Length -ge 12) { $commit.Substring(0, 12) } else { 'unknown' }
    $md = New-Object System.Text.StringBuilder
    [void]$md.AppendLine('<!-- fablex-ingame-report -->')
    [void]$md.AppendLine("### FableExt in-game test: $Overall")
    [void]$md.AppendLine("Commit ``$short`` &middot; $($Meta.Game) (build $($Meta.SteamBuild)) &middot; bundle ``$($Digest.Substring(0, 12))`` &middot; $(if ($sig) { 'signed' } else { 'unsigned' })")
    [void]$md.AppendLine('')
    [void]$md.AppendLine('<details><summary>Summary</summary>')
    [void]$md.AppendLine('')
    [void]$md.AppendLine('```text')
    [void]$md.AppendLine($Summary.TrimEnd())
    [void]$md.AppendLine('```')
    [void]$md.AppendLine('')
    [void]$md.AppendLine('</details>')
    [void]$md.AppendLine('')
    [void]$md.AppendLine('```json fablex-ingame-report')
    [void]$md.AppendLine($json)
    [void]$md.AppendLine('```')
    if ($sig) {
        [void]$md.AppendLine('')
        [void]$md.AppendLine('```text fablex-ingame-signature')
        [void]$md.AppendLine($sig)
        [void]$md.AppendLine('```')
    }
    $comment = $md.ToString()
    [System.IO.File]::WriteAllText((Join-Path $RunDir 'pr-comment.md'), $comment, (New-Object System.Text.UTF8Encoding($false)))
    return @{ Json = $json; Comment = $comment; Signed = [bool]$sig; Commit = $commit; Modified = $report.bundle_modified }
}

# ------------------------------------------------------------------------------------
# Posting the report comment to the pull request, with the tester's own GitHub CLI login.
# Nothing is posted without a "y" from the person at the keyboard, and the prompt names the
# GitHub account it will post as. No token ever comes from the bundle or the repository:
# gh uses whatever account the tester signed in with (gh auth login).
# ------------------------------------------------------------------------------------
$script:DefaultReportRepo = 'fallenclocks/fable-ext'

function Invoke-Gh {
    # Runs gh and returns @{ Code; Out } without letting stderr become a terminating error
    # (Windows PowerShell 5.1 turns redirected native stderr into errors under 'Stop').
    param([string]$Gh, [string[]]$GhArgs)
    $ErrorActionPreference = 'Continue'
    $out = & $Gh @GhArgs 2>$null
    return @{ Code = $LASTEXITCODE; Out = (@($out) -join "`n").Trim() }
}

function Get-StampValue($stamp, [string]$name) {
    if ($stamp -and $stamp.PSObject.Properties[$name]) { return $stamp.$name }
    return $null
}

function Resolve-ReportPr([string]$gh, [string]$repo, [string]$commit, $stamp) {
    # The pull request the bundle was built for (CI writes it into BUILD.json), else an open
    # pull request whose head is the tested commit, else 0.
    $pr = 0
    $v = Get-StampValue $stamp 'pr'
    if ($v) { [void][int]::TryParse([string]$v, [ref]$pr) }
    if ($pr -gt 0) { return $pr }
    if ($commit -notmatch '^[0-9a-f]{40}$') { return 0 }
    # No double quotes in gh arguments: Windows PowerShell 5.1 passes them to native programs unescaped.
    $r = Invoke-Gh $gh @('api', "repos/$repo/commits/$commit/pulls", '--jq', '.[] | [.state, .number] | @tsv')
    if ($r.Code -ne 0) { return 0 }
    foreach ($line in ($r.Out -split "`n")) {
        $f = $line.Trim() -split "`t"
        if ($f.Count -eq 2 -and $f[0] -eq 'open' -and [int]::TryParse($f[1], [ref]$pr) -and $pr -gt 0) { return $pr }
    }
    return 0
}

function Send-ReportComment {
    # Offers to post pr-comment.md from $RunDir to the pull request. Returns the comment URL,
    # or $null when nothing was posted (the clipboard / pr-comment.md flow still works).
    param([string]$RunDir, $Stamp, [string]$Commit, [int]$Pr = 0, [string]$GhPath = '')
    $commentFile = Join-Path $RunDir 'pr-comment.md'
    if (-not (Test-Path -LiteralPath $commentFile)) { Write-Host "    !!  no pr-comment.md in $RunDir" -ForegroundColor Yellow; return $null }
    # -GhPath is for the script's own tests (a fake gh); normally gh comes from PATH.
    $ghCmd = if ($GhPath) { Get-Command $GhPath -ErrorAction SilentlyContinue } else { Get-Command gh -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 }
    if (-not $ghCmd) {
        Write-Host '    The GitHub CLI (gh) is not installed, so the report was not posted for you.'
        Write-Host '    To post it yourself next time: winget install --id GitHub.cli, then gh auth login.'
        return $null
    }
    $gh = $ghCmd.Source
    $me = Invoke-Gh $gh @('api', 'user', '--jq', '.login')
    if ($me.Code -ne 0 -or -not $me.Out) {
        Write-Host '    gh is installed but not signed in, so the report was not posted for you.'
        Write-Host '    Run gh auth login, then post this run with: .\selftest.ps1 -PostReport "<run folder>"'
        return $null
    }
    $login = $me.Out
    $repo = [string](Get-StampValue $Stamp 'repo')
    if ($repo -notmatch '^[A-Za-z0-9-]+/[A-Za-z0-9._-]+$') { $repo = $script:DefaultReportRepo }
    if ($Pr -le 0) { $Pr = Resolve-ReportPr $gh $repo $Commit $Stamp }
    if ($Pr -le 0) {
        $typed = Read-Host '    Which pull request did you test? Type its number (Enter to skip posting)'
        if (-not [int]::TryParse(($typed -replace '^#', '').Trim(), [ref]$Pr) -or $Pr -le 0) { return $null }
    }
    $info = Invoke-Gh $gh @('api', "repos/$repo/pulls/$Pr", '--jq', '[.state, .head.sha, .title] | @tsv')
    if ($info.Code -ne 0) {
        Write-Host "    !!  could not read pull request #$Pr in $repo (check the number, or gh auth status)" -ForegroundColor Yellow
        return $null
    }
    $parts = $info.Out -split "`t", 3
    $state = $parts[0]; $head = $parts[1]; $title = if ($parts.Count -gt 2) { $parts[2] } else { '' }
    Write-Host ''
    Write-Host "    Pull request #${Pr}: $title"
    Write-Host "    https://github.com/$repo/pull/$Pr"
    if ($state -ne 'open') { Write-Host "    !!  this pull request is $state" -ForegroundColor Yellow }
    if ($Commit -and $head -and $head -ne $Commit) {
        Write-Host "    !!  it has newer commits than the one you tested ($($Commit.Substring(0, [Math]::Min(12, $Commit.Length))) vs $($head.Substring(0, 12)))." -ForegroundColor Yellow
        Write-Host '        The In-game test check may not accept this report; the latest bundle is linked on the pull request.' -ForegroundColor Yellow
    }
    Write-Host "    The comment will be posted as GitHub user: $login" -ForegroundColor Cyan
    Write-Host '    (Wrong account? Answer n, run gh auth switch or gh auth login, then .\selftest.ps1 -PostReport "<run folder>".)'
    $answer = Read-Host "    Post the report to pull request #$Pr as $login now? [y/N]"
    if ($answer -notmatch '^\s*(y|yes)\s*$') {
        Write-Host '    Not posted. The comment is on your clipboard and in pr-comment.md if you want to paste it yourself.'
        return $null
    }
    # Send the body as a JSON file so gh never reinterprets its text.
    $payload = Join-Path $RunDir 'pr-comment.post.json'
    $body = [System.IO.File]::ReadAllText($commentFile)
    [System.IO.File]::WriteAllText($payload, (ConvertTo-Json -InputObject @{ body = $body } -Compress), (New-Object System.Text.UTF8Encoding($false)))
    try {
        $posted = Invoke-Gh $gh @('api', '--method', 'POST', "repos/$repo/issues/$Pr/comments", '--input', $payload, '--jq', '.html_url')
    } finally {
        Remove-Item -LiteralPath $payload -Force -ErrorAction SilentlyContinue
    }
    if ($posted.Code -ne 0 -or -not $posted.Out) {
        Write-Host '    !!  posting failed (gh api returned an error). Paste the comment from your clipboard instead.' -ForegroundColor Yellow
        return $null
    }
    Write-Host "    Posted: $($posted.Out)" -ForegroundColor Green
    return $posted.Out
}
