<#
.SYNOPSIS
    Adds (or removes) this extracted FableExt SDK folder on the current user's PATH.

.DESCRIPTION
    Non-destructive helper for Windows mod authors (AUD-12). Modifies only the
    current user's HKCU User PATH environment variable (never System PATH), avoids
    duplicate entries, and does not require Administrator privileges.

.PARAMETER Remove
    Removes this SDK folder from the current user's PATH instead of adding it.

.EXAMPLE
    .\Add-To-Path.ps1

.EXAMPLE
    .\Add-To-Path.ps1 -Remove
#>
[CmdletBinding()]
param(
    [switch]$Remove
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$sdkDir = (Resolve-Path -LiteralPath $PSScriptRoot).Path.TrimEnd('\')
if (-not (Test-Path -LiteralPath (Join-Path $sdkDir 'fablex.exe'))) {
    throw "fablex.exe was not found in '$sdkDir'. Run this script from the extracted SDK folder."
}

$current = [Environment]::GetEnvironmentVariable('Path', 'User')
$entries = @()
if (-not [string]::IsNullOrWhiteSpace($current)) {
    $entries = @($current.Split(';') | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
}

$normalized = $sdkDir.ToLowerInvariant()
$existing = @($entries | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -eq $normalized })

if ($Remove) {
    if ($existing.Count -eq 0) {
        Write-Host "FableExt SDK folder is not on your User PATH: $sdkDir"
        exit 0
    }
    $updated = @($entries | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -ne $normalized })
    [Environment]::SetEnvironmentVariable('Path', ($updated -join ';'), 'User')
    Write-Host "Removed from User PATH: $sdkDir"
    Write-Host "Open a new terminal window for the updated PATH to take effect."
    exit 0
}

if ($existing.Count -gt 0) {
    Write-Host "FableExt SDK folder is already on your User PATH: $sdkDir"
    exit 0
}

$updated = $entries + @($sdkDir)
[Environment]::SetEnvironmentVariable('Path', ($updated -join ';'), 'User')
Write-Host "Added to User PATH: $sdkDir"
Write-Host "Open a new terminal window, then run 'fablex --version' to verify."
