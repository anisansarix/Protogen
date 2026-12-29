# Starts ProtoGen locally using the compiled release binary serving the built UI.
# Pass -EnableBridge to activate the DEMO-ONLY MT5 TCP bridge listener on 127.0.0.1:19090.
param(
    [switch]$EnableBridge,
    [int]$BridgePort = 19090,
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

if (-not (Test-Path $ServerExe)) {
    Write-Host "Building pg-server release binary..."
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
    Push-Location $Root
    cargo build --release --bin pg-server
    if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }
    Pop-Location
}

if (-not (Test-Path $UiDist)) {
    Write-Host "Building Operating Center UI..."
    npm --prefix (Join-Path $Root "ui") run build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$ArgList = @("--serve-ui")
if ($EnableBridge) {
    $ArgList += @(
        "--bridge-port", "$BridgePort",
        "--strategy", "$Strategy",
        "--tf", "$Timeframe",
        "--symbols", "$Symbols",
        "--server-tz", "$ServerTz"
    )
    if ($Mt5Login -gt 0) {
        $ArgList += @("--mt5-login", "$Mt5Login")
    }
    if ($Mt5Server.Length -gt 0) {
        $ArgList += @("--mt5-server", "$Mt5Server")
    }
}

$Proc = Start-Process -FilePath $ServerExe -ArgumentList $ArgList -WorkingDirectory $Root -PassThru
Write-Host "ProtoGen started (PID: $($Proc.Id))"
Write-Host "Operating Center URL: http://127.0.0.1:8787"
if ($EnableBridge) {
    Write-Host "MT5 DEMO Bridge TCP:  127.0.0.1:$BridgePort (strategy=$Strategy, tf=$Timeframe, symbols=$Symbols)"
}
Write-Host "Stop anytime with:    .\scripts\stop_protogen.ps1"
