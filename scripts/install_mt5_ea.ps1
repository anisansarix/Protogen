# Copies the compiled ProtoGenBridge.ex5 EA into the local MT5 Terminal Experts folder.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$EaSrc = Join-Path $Root "mql5\ProtoGenBridge.ex5"

if (-not (Test-Path $EaSrc)) {
    Write-Host "Compiling mql5/ProtoGenBridge.mq5 with MetaEditor64..."
    & "C:\Program Files\MetaTrader 5\MetaEditor64.exe" /compile:"$Root\mql5\ProtoGenBridge.mq5" /log:"$Root\ops\logs\mql5_compile.log"
    Start-Sleep -Seconds 3
}

if (-not (Test-Path $EaSrc)) {
    Write-Error "ProtoGenBridge.ex5 not found at $EaSrc"
    exit 1
}

$Installed = 0
Get-ChildItem "$env:APPDATA\MetaQuotes\Terminal" -Directory -ErrorAction SilentlyContinue | ForEach-Object {
    $DestDir = Join-Path $_.FullName "MQL5\Experts"
    if (Test-Path $DestDir) {
        $DestFile = Join-Path $DestDir "ProtoGenBridge.ex5"
        Copy-Item -Path $EaSrc -Destination $DestFile -Force
        Write-Host "Installed EA -> $DestFile"
        $Installed++
    }
}

if ($Installed -eq 0) {
    Write-Error "No MT5 Terminal MQL5\Experts folder found under %APPDATA%\MetaQuotes\Terminal."
    exit 1
}
Write-Host "Done! In MT5 Navigator, right-click Expert Advisors -> Refresh, then drag ProtoGenBridge onto any chart (DEMO account)."
