<#
.SYNOPSIS
    Tests scripts/install.ps1 against a locally built fake release (file:// base): success, a
    tampered archive, a wrong version, and -Uninstall. The user Path is never touched (-NoPath),
    and everything lives in a temporary folder. Not run by the author on Windows.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
$InformationPreference = 'Continue'

$Install = Join-Path $PSScriptRoot 'install.ps1'
$Tmp = Join-Path ([IO.Path]::GetTempPath()) ('alchemydrop-install-test-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Tmp | Out-Null
$Ver = '9.9.9'
$Asset = "alchemydrop-$Ver-windows-x86_64.zip"
$Rel = Join-Path $Tmp "site\download\v$Ver"
New-Item -ItemType Directory -Path $Rel -Force | Out-Null

function Exit-Test {
    param([string]$Message)
    [Console]::Error.WriteLine("FAIL: $Message")
    exit 1
}

# A fake release: the archive holds a copy of whoami.exe renamed to alchemydrop.exe (it only needs to
# exist and be copyable; its --version output is not asserted).
$pkg = Join-Path $Tmp "pkg\alchemydrop-$Ver-windows-x86_64"
New-Item -ItemType Directory -Path $pkg -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32\whoami.exe') -Destination (Join-Path $pkg 'alchemydrop.exe')
Set-Content -LiteralPath (Join-Path $pkg 'README.md') -Value 'readme'
Compress-Archive -Path $pkg -DestinationPath (Join-Path $Rel $Asset)
$hash = (Get-FileHash -LiteralPath (Join-Path $Rel $Asset) -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -LiteralPath (Join-Path $Rel 'SHA256SUMS') -Value "$hash  $Asset"

$env:ALCHEMYDROP_RELEASE_BASE = ([Uri](Join-Path $Tmp 'site')).AbsoluteUri
Remove-Item Env:\GITHUB_TOKEN -ErrorAction SilentlyContinue
$dir = Join-Path $Tmp 'installed'

try {
    # 1. success
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $Install -Version $Ver -InstallDir $dir -NoPath
    if ($LASTEXITCODE -ne 0) { Exit-Test 'install failed' }
    if (-not (Test-Path -LiteralPath (Join-Path $dir 'alchemydrop.exe'))) { Exit-Test 'alchemydrop.exe was not installed' }
    Write-Information 'ok:   install'

    # 2. uninstall
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $Install -InstallDir $dir -Uninstall
    if (Test-Path -LiteralPath (Join-Path $dir 'alchemydrop.exe')) { Exit-Test 'uninstall left alchemydrop.exe' }
    Write-Information 'ok:   uninstall'

    # 3. tampered archive: checksum mismatch, nothing installed
    Add-Content -LiteralPath (Join-Path $Rel $Asset) -Value 'tampered'
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $Install -Version $Ver -InstallDir $dir -NoPath 2>$null
    if ($LASTEXITCODE -eq 0) { Exit-Test 'a tampered archive was installed' }
    if (Test-Path -LiteralPath (Join-Path $dir 'alchemydrop.exe')) { Exit-Test 'a tampered archive left a binary behind' }
    Write-Information 'ok:   tampered archive is refused'

    # 4. unknown version
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $Install -Version '0.0.1' -InstallDir $dir -NoPath 2>$null
    if ($LASTEXITCODE -eq 0) { Exit-Test 'an unknown version was installed' }
    Write-Information 'ok:   unknown version is refused'
    Write-Information 'test-install: all checks passed'
} finally {
    Remove-Item -LiteralPath $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
