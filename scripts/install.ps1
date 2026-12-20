<#
.SYNOPSIS
    AlchemyDrop installer for Windows 10 / 11 (x86_64). Installs for the current user only.

.DESCRIPTION
    Downloads alchemydrop-<version>-windows-x86_64.zip and SHA256SUMS from the release base,
    verifies the checksum with Get-FileHash, extracts alchemydrop.exe to
    %LOCALAPPDATA%\Programs\AlchemyDrop, adds that folder to the USER Path (never the machine
    Path), removes the Mark-of-the-Web with Unblock-File and prints the next steps.

    It never needs administrator rights, never touches the firewall or network profiles and never
    edits anything outside the install folder and the user Path.

.PARAMETER Version
    Release to install, for example 1.2.0 (a leading "v" is accepted). Default: the latest release.

.PARAMETER InstallDir
    Where to put alchemydrop.exe. Default: %LOCALAPPDATA%\Programs\AlchemyDrop.

.PARAMETER NoPath
    Do not add the install folder to the user Path.

.PARAMETER Uninstall
    Remove alchemydrop.exe and the Path entry. Settings and the TLS identity are left in place.

.NOTES
    Environment:
      ALCHEMYDROP_RELEASE_BASE  releases URL, e.g. https://host/org/alchemydrop/releases (required to install;
                                an http(s) or file URL; the layout is <base>/latest/download/<file> and
                                <base>/download/v<version>/<file>)
      GITHUB_TOKEN              optional, sent as a bearer token to the release host only

.EXAMPLE
    $env:ALCHEMYDROP_RELEASE_BASE = 'https://github.example.com/org/alchemydrop/releases'
    .\install.ps1 -Version 1.2.0
#>
[CmdletBinding()]
param(
    [string]$Version = '',
    [string]$InstallDir = '',
    [switch]$NoPath,
    [switch]$Uninstall
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
$InformationPreference = 'Continue'

$Prog = 'alchemydrop.exe'

function Write-Info {
    param([string]$Message)
    Write-Information $Message
}

function Exit-Install {
    param([string]$Message)
    [Console]::Error.WriteLine("install.ps1: error: $Message")
    exit 1
}

# Splits a Path value into entries, dropping empty ones.
function Get-PathEntry {
    param([string]$PathValue)
    if ([string]::IsNullOrEmpty($PathValue)) { return @() }
    return @($PathValue.Split(';') | Where-Object { $_ -ne '' })
}

function Test-SamePath {
    param([string]$Left, [string]$Right)
    return ($Left.TrimEnd('\') -ieq $Right.TrimEnd('\'))
}

if ([string]::IsNullOrEmpty($InstallDir)) {
    if ([string]::IsNullOrEmpty($env:LOCALAPPDATA)) {
        Exit-Install 'LOCALAPPDATA is not set; pass -InstallDir'
    }
    $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\AlchemyDrop'
}

function Clear-UserPathEntry {
    param([string]$Dir)
    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    $kept = @(Get-PathEntry $current | Where-Object { -not (Test-SamePath $_ $Dir) })
    if ($kept.Count -ne @(Get-PathEntry $current).Count) {
        [Environment]::SetEnvironmentVariable('Path', ($kept -join ';'), 'User')
        Write-Info "Removed $Dir from your user Path."
    }
}

if ($Uninstall) {
    $target = Join-Path $InstallDir $Prog
    if (Test-Path -LiteralPath $target) {
        Remove-Item -LiteralPath $target -Force
        Write-Info "Removed $target"
        # remove the folder only when nothing else is in it
        if (-not (Get-ChildItem -LiteralPath $InstallDir -Force)) {
            Remove-Item -LiteralPath $InstallDir -Force
        }
    } else {
        Write-Info "Nothing to remove: $target does not exist"
    }
    Clear-UserPathEntry $InstallDir
    Write-Info "Your settings and TLS identity (if any) were left in place; 'alchemydrop config list' shows where."
    exit 0
}

# ---- platform -------------------------------------------------------------------------------
# 64-bit Windows only. On Windows on ARM the x86_64 build runs under the built-in emulation.
if (-not [Environment]::Is64BitOperatingSystem) {
    Exit-Install 'AlchemyDrop needs 64-bit Windows 10 or 11 (there is no 32-bit build)'
}
# PowerShell 5.1 may default to TLS 1.0/1.1; the release host needs 1.2.
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    Write-Verbose 'could not enable TLS 1.2 explicitly; using the system default'
}

$Base = $env:ALCHEMYDROP_RELEASE_BASE
if ([string]::IsNullOrEmpty($Base)) {
    Exit-Install 'set ALCHEMYDROP_RELEASE_BASE to the releases URL (e.g. https://host/org/alchemydrop/releases)'
}
$Base = $Base.TrimEnd('/')
if ($Base -notmatch '^(https?|file)://') {
    Exit-Install 'ALCHEMYDROP_RELEASE_BASE must be an http(s) or file URL'
}

$Version = $Version.TrimStart('v')
if ($Version -ne '' -and $Version -notmatch '^[0-9][0-9A-Za-z.+-]*$') {
    Exit-Install "invalid version: $Version"
}

if ($Version -eq '') {
    $RootUrl = "$Base/latest/download"
} else {
    $RootUrl = "$Base/download/v$Version"
}

$Work = Join-Path ([IO.Path]::GetTempPath()) ('alchemydrop-install-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Work | Out-Null

function Get-Release {
    param([string]$Url, [string]$Destination)
    if ($Url.StartsWith('file://')) {
        $local = ([Uri]$Url).LocalPath
        if (-not (Test-Path -LiteralPath $local)) { Exit-Install "download failed: $Url" }
        Copy-Item -LiteralPath $local -Destination $Destination
        return
    }
    $headers = @{}
    if (-not [string]::IsNullOrEmpty($env:GITHUB_TOKEN)) {
        $headers['Authorization'] = "Bearer $($env:GITHUB_TOKEN)"
    }
    try {
        # -UseBasicParsing: PowerShell 5.1 would otherwise need Internet Explorer's engine
        Invoke-WebRequest -Uri $Url -OutFile $Destination -Headers $headers -UseBasicParsing
    } catch {
        Exit-Install "download failed: $Url ($($_.Exception.Message))"
    }
}

try {
    Write-Info "Downloading SHA256SUMS from $RootUrl"
    $sums = Join-Path $Work 'SHA256SUMS'
    Get-Release "$RootUrl/SHA256SUMS" $sums

    # The asset name is in the checksum file, so "latest" needs no API call.
    $asset = $null
    $expected = $null
    foreach ($line in Get-Content -LiteralPath $sums) {
        if ($line -match '^([0-9A-Fa-f]{64})\s+\*?(alchemydrop-[0-9][^\s/\\]*-windows-x86_64\.zip)\s*$') {
            $expected = $Matches[1].ToLowerInvariant()
            $asset = $Matches[2]
            break
        }
    }
    if (-not $asset) {
        Exit-Install 'SHA256SUMS lists no alchemydrop-<version>-windows-x86_64.zip'
    }
    if ($asset.Contains('..')) { Exit-Install "unexpected asset name: $asset" }

    Write-Info "Downloading $asset"
    $zip = Join-Path $Work $asset
    Get-Release "$RootUrl/$asset" $zip

    $actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        Exit-Install "checksum mismatch for $asset (expected $expected, got $actual); nothing was installed"
    }
    Write-Info "Checksum OK ($actual)"

    $extract = Join-Path $Work 'extract'
    Expand-Archive -LiteralPath $zip -DestinationPath $extract -Force
    $exe = Get-ChildItem -LiteralPath $extract -Recurse -File -Filter $Prog | Select-Object -First 1
    if (-not $exe) { Exit-Install "$asset contains no $Prog" }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    $target = Join-Path $InstallDir $Prog
    $staged = "$target.new"
    Copy-Item -LiteralPath $exe.FullName -Destination $staged -Force
    # a running alchemydrop.exe cannot be replaced; say so instead of failing obscurely
    try {
        Move-Item -LiteralPath $staged -Destination $target -Force
    } catch {
        Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
        Exit-Install "could not replace $target (is alchemydrop still running? close it and try again): $($_.Exception.Message)"
    }
    # remove the Mark-of-the-Web so SmartScreen does not prompt for a file the checksum already verified
    Unblock-File -LiteralPath $target

    if (-not $NoPath) {
        $current = [Environment]::GetEnvironmentVariable('Path', 'User')
        $entries = Get-PathEntry $current
        if (-not ($entries | Where-Object { Test-SamePath $_ $InstallDir })) {
            [Environment]::SetEnvironmentVariable('Path', ((@($entries) + $InstallDir) -join ';'), 'User')
            Write-Info "Added $InstallDir to your user Path (open a new terminal to use it)."
        }
    }

    $installed = & $target --version 2>$null
    if (-not $installed) { $installed = 'alchemydrop' }
    Write-Info "Installed $installed to $target"
    Write-Info "Next: run 'alchemydrop doctor' to check your network, then 'alchemydrop share <folder>'."
    Write-Info "On the first share Windows asks to allow network access: tick 'Private networks'."
} finally {
    Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
}
