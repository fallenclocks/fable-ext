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

function Write-BundleStamp([string]$root, [string]$commit, [string]$builtFrom) {
    # CI only: write BUNDLE-FILES.sha256 and BUILD.json into the assembled bundle.
    $d = Get-BundleDigest $root
    $enc = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText((Join-Path $root 'BUNDLE-FILES.sha256'), $d.Text, $enc)
    $build = [ordered]@{
        format        = 'fablex-selftest-bundle/1'
        commit        = $commit
        built_from    = $builtFrom
        bundle_sha256 = $d.Digest
        files         = $d.Files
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
