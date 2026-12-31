# Build a private candidate or a gap report. This command never starts the game.
# Runs in the Windows PowerShell 5.1 that comes with Windows and in PowerShell 7.
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)][string]$Game,
    # A sibling checkout named sledgehammer unless given.
    [string]$Sledgehammer,
    [string]$Exe,
    [ValidateRange(0, 2147483647)][int]$CandidateOffset,
    [string[]]$Review = @(),
    [string]$Recordings,
    [string]$Menu,
    [string]$Idle,
    [switch]$Watch,
    [switch]$Json,
    [switch]$NoBuild
)

$ErrorActionPreference = "Stop"
# Windows PowerShell 5.1 joins a path that has a space and ends in a backslash with whatever
# follows it, before this script starts. No Windows path has a quote in it.
if ($Game.Contains('"')) {
    throw "The game path arrived garbled: $Game. Leave out the backslash at its end and try again."
}
$framework = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "../..")).Path
# Windows PowerShell 5.1 leaves $PSScriptRoot empty while it fills in parameter defaults.
if (-not $Sledgehammer) { $Sledgehammer = Join-Path $framework "../sledgehammer" }
if (-not (Test-Path -LiteralPath $Sledgehammer -PathType Container)) {
    throw "No Sledgehammer checkout at $Sledgehammer. Clone it there or pass -Sledgehammer <trusted checkout>."
}
$source = (Resolve-Path -LiteralPath $Sledgehammer).Path
# Let preparation invalidate the active result even if an installation moved.
$install = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Game)
$prepare = Join-Path $source "scripts/discovery/prepare.py"
if (-not (Test-Path -LiteralPath $prepare -PathType Leaf)) {
    throw "Choose a trusted Sledgehammer checkout with scripts/discovery/prepare.py. See the address library guide for the older file scan."
}

if (-not $NoBuild) {
    Push-Location -LiteralPath $source
    try {
        cargo build --release --locked -p sledgehammer-discover -p sledgehammer-autopilot --bins
        if ($LASTEXITCODE -ne 0) { throw "Could not build Sledgehammer" }
    } finally { Pop-Location }
    Push-Location -LiteralPath $framework
    try {
        cargo build --release --locked -p fablex-cli --bin fablex
        if ($LASTEXITCODE -ne 0) { throw "Could not build FableExt" }
    } finally { Pop-Location }
}

# Windows PowerShell 5.1 puts quotes around a path with a space, and a backslash at its end
# would then escape the closing one.
function Remove-LastSlash([string]$Path) {
    if ($Path -match '^[A-Za-z]:[\\/]+$') { return $Path }
    return $Path.TrimEnd('\', '/')
}

$options = @($prepare, (Remove-LastSlash $install), "--framework", $framework)
if ($Exe) { $options += @("--exe", $Exe) }
if ($PSBoundParameters.ContainsKey("CandidateOffset")) { $options += @("--candidate-offset", $CandidateOffset) }
if ($Menu) { $options += @("--menu", (Remove-LastSlash $Menu)) }
if ($Idle) { $options += @("--idle", (Remove-LastSlash $Idle)) }
if ($Recordings) { $options += @("--recordings", (Remove-LastSlash $Recordings)) }
foreach ($item in $Review) { $options += @("--review", (Remove-LastSlash $item)) }
if ($Watch) { $options += "--watch" }
if ($Json) { $options += "--json" }
python @options
exit $LASTEXITCODE
