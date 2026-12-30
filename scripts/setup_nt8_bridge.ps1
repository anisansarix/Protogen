<#
.SYNOPSIS
    Installs ProtoGenNt8Bridge.cs into the real NinjaTrader 8 AddOns folder
    (OneDrive-safe) and syncs PROTOGEN_BRIDGE_TOKEN from data\.protogen_bridge_token.
#>
param(
    [string]$TokenPath = (Join-Path (Split-Path -Parent $PSScriptRoot) "data\.protogen_bridge_token"),
    [switch]$LaunchNt8
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$src = Join-Path $repoRoot "ninjatrader\ProtoGenNt8Bridge.cs"
if (-not (Test-Path $src)) {
    throw "Source file not found: $src"
}

$docsDir = [Environment]::GetFolderPath("MyDocuments")
$addOnsDir = Join-Path $docsDir "NinjaTrader 8\bin\Custom\AddOns"
$dst = Join-Path $addOnsDir "ProtoGenNt8Bridge.cs"

if (-not (Test-Path $addOnsDir)) {
    New-Item -ItemType Directory -Force -Path $addOnsDir | Out-Null
}

Copy-Item -Path $src -Destination $dst -Force

$srcHash = (Get-FileHash -Path $src -Algorithm SHA256).Hash
$dstHash = (Get-FileHash -Path $dst -Algorithm SHA256).Hash
if ($srcHash -ne $dstHash) {
    throw "SHA-256 mismatch after copy! src=$srcHash dst=$dstHash"
}

Write-Host "Copied ProtoGenNt8Bridge.cs to: $dst" -ForegroundColor Green
Write-Host "SHA-256 verified: $srcHash"

# Warn if a stale second copy exists in the non-redirected Documents folder.
$altDst = Join-Path $env:USERPROFILE "Documents\NinjaTrader 8\bin\Custom\AddOns\ProtoGenNt8Bridge.cs"
if ($altDst -ne $dst -and (Test-Path $altDst)) {
    $altHash = (Get-FileHash -Path $altDst -Algorithm SHA256).Hash
    if ($altHash -ne $srcHash) {
        Write-Warning "Stale copy detected at $altDst (NT8 uses $dst)."
    }
}

# Sync PROTOGEN_BRIDGE_TOKEN (User env var) without printing the secret.
if (Test-Path $TokenPath) {
    $tok = (Get-Content -Path $TokenPath -Raw).Trim()
    if ($tok.Length -lt 16) {
        throw "Bridge token in '$TokenPath' is shorter than 16 characters."
    }
    [Environment]::SetEnvironmentVariable("PROTOGEN_BRIDGE_TOKEN", $tok, "User")
    $env:PROTOGEN_BRIDGE_TOKEN = $tok
    Write-Host "PROTOGEN_BRIDGE_TOKEN synced to User environment (length=$($tok.Length))." -ForegroundColor Green
} else {
    Write-Warning "Token file not found yet: $TokenPath. Start pg-server once to generate it, then re-run this script."
}

if ($LaunchNt8) {
    $nt8Exe = "C:\Program Files\NinjaTrader 8\bin\NinjaTrader.exe"
    if (Test-Path $nt8Exe) {
        Write-Host "Launching NinjaTrader 8 with PROTOGEN_BRIDGE_TOKEN inherited..."
        Start-Process -FilePath $nt8Exe
    } else {
        Write-Warning "NinjaTrader.exe not found at $nt8Exe"
    }
} else {
    Write-Host ""
    Write-Host "Next steps:"
    Write-Host "  1. Close & reopen NinjaTrader 8 (or re-run with -LaunchNt8 so it inherits the token)."
    Write-Host "  2. In NT8: New -> NinjaScript Editor -> press F5 to compile (0 errors)."
    Write-Host "  3. Confirm you pass ACTIVE front-month contract symbols (not expired months)."
}
