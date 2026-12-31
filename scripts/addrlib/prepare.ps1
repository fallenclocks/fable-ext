# Build a private candidate or a gap report. This command never starts the game.
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)][string]$Game,
    [string]$Sledgehammer = (Join-Path $PSScriptRoot "../../../sledgehammer"),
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
$framework = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "../..")).Path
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

$options = @($prepare, $install, "--framework", $framework)
if ($Exe) { $options += @("--exe", $Exe) }
if ($PSBoundParameters.ContainsKey("CandidateOffset")) { $options += @("--candidate-offset", $CandidateOffset) }
if ($Menu) { $options += @("--menu", $Menu) }
if ($Idle) { $options += @("--idle", $Idle) }
if ($Recordings) { $options += @("--recordings", $Recordings) }
foreach ($item in $Review) { $options += @("--review", $item) }
if ($Watch) { $options += "--watch" }
if ($Json) { $options += "--json" }
python @options
exit $LASTEXITCODE
