# Fake GitHub CLI for tests/selftest/post-report.ps1. Logs every call and answers the few
# gh api calls Send-ReportComment makes. Nothing here talks to GitHub.
$all = $args -join ' '
Add-Content -LiteralPath $env:FAKE_GH_LOG -Value $all
if ($all -like 'api user *') {
    if ($env:FAKE_GH_SIGNED_OUT) { exit 1 }
    'tester-login'; exit 0
}
if ($all -like 'api repos/o/r/commits/*/pulls *') {
    if ($env:FAKE_GH_LOOKUP_PR -ne '0') { "closed`t3"; "open`t$env:FAKE_GH_LOOKUP_PR" }
    exit 0
}
if ($all -like 'api repos/o/r/pulls/7 *') { "open`t$env:FAKE_GH_HEAD`tFix the thing"; exit 0 }
if ($all -like 'api --method POST repos/o/r/issues/7/comments *') {
    $i = [Array]::IndexOf($args, '--input')
    Copy-Item -LiteralPath $args[$i + 1] -Destination $env:FAKE_GH_POSTED -Force
    'https://github.com/o/r/pull/7#issuecomment-1'; exit 0
}
exit 1
