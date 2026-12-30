# Starts ProtoGen locally using the compiled release binary serving the built UI.
# Pass -EnableBridge with -AccountId to activate the MT5, NT8 (SIM), or Sim Replay loop.
param(
    [switch]$EnableBridge,
    [string]$AccountId = "",
    [ValidateSet("mt5", "nt8", "sim")]
    [string]$Broker = "mt5",
    [int]$BridgePort = 19090,
    [string]$Nt8Host = "127.0.0.1",
    [int]$Nt8Port = 5559,
    [string]$Nt8Account = "Sim101",
    [string]$Contracts = "MESM26",
    [string]$Strategy = "donchian_trend",
    [string]$Timeframe = "H4",
    [string]$Symbols = "USDJPY,EURJPY,GBPJPY,XAUUSD",
    [string]$ServerTz = "Europe/Athens",
    [long]$Mt5Login = 0,
    [string]$Mt5Server = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$ServerExe = Join-Path $Root "target\release\pg-server.exe"
$UiDist = Join-Path $Root "ui\dist\index.html"

if ($EnableBridge -and [string]::IsNullOrWhiteSpace($AccountId)) {
    Write-Error "-AccountId is required when -EnableBridge is specified."
    exit 1
}

if (-not (Test-Path $ServerExe)) {
    Write-Host "Building pg-server release binary..."
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
    Push-Location $Root
    try {
        cargo build --release --bin pg-server
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    finally {
        Pop-Location
    }
}

if (-not (Test-Path $UiDist)) {
    Write-Host "Building Operating Center UI..."
    npm --prefix (Join-Path $Root "ui") run build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$ArgList = @("--serve-ui")
if ($EnableBridge) {
    $ArgList += @("--account-id", $AccountId, "--broker", $Broker, "--strategy", $Strategy, "--tf", $Timeframe)
    if ($Broker -eq "mt5") {
        $ArgList += @("--bridge-port", "$BridgePort", "--symbols", $Symbols, "--server-tz", $ServerTz)
        if ($Mt5Login -gt 0) {
            $ArgList += @("--mt5-login", "$Mt5Login")
        }
        if ($Mt5Server.Length -gt 0) {
            $ArgList += @("--mt5-server", "`"$Mt5Server`"")
        }
    }
    elseif ($Broker -eq "nt8") {
        $ArgList += @("--nt8-host", $Nt8Host, "--nt8-port", "$Nt8Port", "--nt8-account", "`"$Nt8Account`"", "--contracts", $Contracts)
    }
    else {
        $ArgList += @("--contracts", $Contracts)
    }
}

$Proc = Start-Process -FilePath $ServerExe -ArgumentList $ArgList -WorkingDirectory $Root -PassThru
$Healthy = $false
for ($i = 0; $i -lt 15; $i++) {
    Start-Sleep -Milliseconds 300
    if ($Proc.HasExited) {
        Write-Error "pg-server exited prematurely with code $($Proc.ExitCode)."
        exit 1
    }
    try {
        $Resp = Invoke-RestMethod -Uri "http://127.0.0.1:8787/api/v1/health" -TimeoutSec 1
        if ($Resp.ok -eq $true) {
            $Healthy = $true
            break
        }
    }
    catch {
        # Server still warming up.
    }
}

if (-not $Healthy) {
    Write-Warning "pg-server started (PID: $($Proc.Id)) but /api/v1/health did not respond within 4.5s."
} else {
    Write-Host "ProtoGen healthy (PID: $($Proc.Id))"
}
Write-Host "Operating Center URL: http://127.0.0.1:8787"
if ($EnableBridge) {
    Write-Host "Bridge mode: $Broker (account_id=$AccountId, strategy=$Strategy, tf=$Timeframe)"
}
Write-Host "Stop anytime with:    .\scripts\stop_protogen.ps1"
