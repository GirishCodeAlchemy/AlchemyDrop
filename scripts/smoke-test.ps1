<#
.SYNOPSIS
    Smoke test of a built alchemydrop.exe (the Windows counterpart of scripts/smoke-test.sh).

.DESCRIPTION
    1. --version runs;  2. doctor --json is valid JSON (exit 0 or 1);  3. share serves a fixture
    folder on loopback and /healthz answers;  4. alchemydrop get downloads it byte for byte;
    5. the share can be stopped;  6. with -UiFallback: share --ui either opens no window or
    prints "--ui unavailable", and keeps serving.
    Nothing leaves the machine. Not run by the author on Windows (see docs/PROGRESS.md).

.PARAMETER Binary
    Path to alchemydrop.exe.

.PARAMETER UiFallback
    Also check the --ui fallback (use on a runner without an interactive desktop).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Binary,
    [switch]$UiFallback
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
$InformationPreference = 'Continue'

$Bin = (Resolve-Path -LiteralPath $Binary).Path
$Tmp = Join-Path ([IO.Path]::GetTempPath()) ('alchemydrop-smoke-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $Tmp | Out-Null
$script:Share = $null

function Exit-Smoke {
    param([string]$Message)
    [Console]::Error.WriteLine("FAIL: $Message")
    foreach ($f in 'out', 'err') {
        $p = Join-Path $Tmp $f
        if (Test-Path -LiteralPath $p) {
            Get-Content -LiteralPath $p | ForEach-Object { [Console]::Error.WriteLine("  ${f}: $_") }
        }
    }
    exit 1
}

function Write-Pass {
    param([string]$Message)
    Write-Information "ok:   $Message"
}

function Start-Share {
    param([string[]]$Extra = @())
    $out = Join-Path $Tmp 'out'
    $err = Join-Path $Tmp 'err'
    Set-Content -LiteralPath $out -Value ''
    Set-Content -LiteralPath $err -Value ''
    $argList = @('share', (Join-Path $Tmp 'fixture'), '--bind', '127.0.0.1', '--port', '0', '--admin-port', '0') + $Extra
    $script:Share = Start-Process -FilePath $Bin -ArgumentList $argList -PassThru -NoNewWindow `
        -RedirectStandardOutput $out -RedirectStandardError $err
    for ($i = 0; $i -lt 200; $i++) {
        if (Select-String -LiteralPath $out -Pattern 'URL:' -Quiet) { break }
        if ($script:Share.HasExited) { Exit-Smoke 'share exited early' }
        Start-Sleep -Milliseconds 100
    }
    $line = Select-String -LiteralPath $out -Pattern 'URL:\s*(\S+)' | Select-Object -First 1
    if (-not $line) { Exit-Smoke 'share did not print its URL within 20 s' }
    $script:Url = $line.Matches[0].Groups[1].Value
    if ($script:Url -notmatch '^(http://[^/]+)/') { Exit-Smoke "could not read the share address from: $($script:Url)" }
    $script:BaseUrl = $Matches[1]
}

function Stop-Share {
    if ($script:Share -and -not $script:Share.HasExited) {
        Stop-Process -Id $script:Share.Id -Force
        $script:Share.WaitForExit()
    }
    $script:Share = $null
}

try {
    $env:ALCHEMYDROP_CONFIG_DIR = Join-Path $Tmp 'config'
    $env:ALCHEMYDROP_NO_BROWSER = '1'
    New-Item -ItemType Directory -Path (Join-Path $Tmp 'fixture\sub') -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $Tmp 'fixture\hello.txt') -Value 'hello from the smoke test' -NoNewline
    Set-Content -LiteralPath (Join-Path $Tmp 'fixture\sub\nested.txt') -Value 'nested' -NoNewline

    $version = & $Bin --version 2>&1
    if ($LASTEXITCODE -ne 0 -or "$version" -notmatch '^alchemydrop ') { Exit-Smoke "unexpected --version output: $version" }
    Write-Pass "$version"

    $json = & $Bin doctor --json
    if ($LASTEXITCODE -gt 1) { Exit-Smoke "doctor exited with $LASTEXITCODE" }
    $doctor = ($json -join "`n") | ConvertFrom-Json
    $ids = @($doctor.checks | ForEach-Object { $_.id })
    foreach ($need in 'interfaces', 'firewall', 'versions', 'webview2') {
        if ($ids -notcontains $need) { Exit-Smoke "doctor --json has no '$need' check (got: $($ids -join ', '))" }
    }
    Write-Pass "doctor --json (exit $LASTEXITCODE)"

    Start-Share
    $health = Invoke-WebRequest -Uri "$($script:BaseUrl)/healthz" -UseBasicParsing -TimeoutSec 5
    if ($health.StatusCode -ne 200) { Exit-Smoke '/healthz did not answer' }
    Write-Pass "share serves /healthz at $($script:BaseUrl)"

    $got = Join-Path $Tmp 'got'
    & $Bin get $script:Url -o $got | Out-Null
    if ($LASTEXITCODE -ne 0) { Exit-Smoke 'alchemydrop get failed' }
    foreach ($pair in @(@('hello.txt', 'fixture\hello.txt'), @('nested.txt', 'fixture\sub\nested.txt'))) {
        $copy = Get-ChildItem -LiteralPath $got -Recurse -File -Filter $pair[0] | Select-Object -First 1
        if (-not $copy) { Exit-Smoke "get did not produce $($pair[0])" }
        $same = (Get-FileHash -LiteralPath $copy.FullName).Hash -eq (Get-FileHash -LiteralPath (Join-Path $Tmp $pair[1])).Hash
        if (-not $same) { Exit-Smoke "downloaded $($pair[0]) differs" }
    }
    Write-Pass 'get downloaded the fixture byte for byte'
    Stop-Share
    Write-Pass 'the share stops'

    if ($UiFallback) {
        Start-Share -Extra @('--ui')
        for ($i = 0; $i -lt 100; $i++) {
            if (Select-String -LiteralPath (Join-Path $Tmp 'err') -Pattern '--ui unavailable' -SimpleMatch -Quiet) { break }
            Start-Sleep -Milliseconds 100
        }
        if (-not (Select-String -LiteralPath (Join-Path $Tmp 'err') -Pattern '--ui unavailable' -SimpleMatch -Quiet)) {
            Exit-Smoke "no '--ui unavailable' notice"
        }
        $health = Invoke-WebRequest -Uri "$($script:BaseUrl)/healthz" -UseBasicParsing -TimeoutSec 5
        if ($health.StatusCode -ne 200) { Exit-Smoke '/healthz did not answer after the --ui fallback' }
        Stop-Share
        Write-Pass '--ui falls back and keeps serving'
    }
    Write-Information 'smoke-test: all checks passed'
} finally {
    Stop-Share
    Remove-Item -LiteralPath $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
