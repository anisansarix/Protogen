# Copies the compiled ProtoGenBridge.ex5 EA into a targeted MT5 Terminal Experts folder.
# Always confirm the target terminal is a DEMO account before deploying.
param(
    [string]$TerminalFilter = "",
    [switch]$Compile,
    [switch]$ForceAll
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Mq5Src = Join-Path $Root "mql5\ProtoGenBridge.mq5"
$EaSrc = Join-Path $Root "mql5\ProtoGenBridge.ex5"
$LogDir = Join-Path $Root "ops\logs"
$LogFile = Join-Path $LogDir "mql5_compile.log"

$NeedsCompile = $Compile -or (-not (Test-Path $EaSrc)) -or (
    (Test-Path $Mq5Src) -and ((Get-Item $Mq5Src).LastWriteTimeUtc -gt (Get-Item $EaSrc).LastWriteTimeUtc)
)

if ($NeedsCompile) {
    $MetaEditor = "C:\Program Files\MetaTrader 5\MetaEditor64.exe"
    if (-not (Test-Path $MetaEditor)) {
        Write-Error "MetaEditor64.exe not found at '$MetaEditor'. Compile mql5/ProtoGenBridge.mq5 manually first."
        exit 1
    }
    New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
    Write-Host "Compiling mql5/ProtoGenBridge.mq5 with MetaEditor64..."
    $Proc = Start-Process -FilePath $MetaEditor -ArgumentList @("/compile:`"$Mq5Src`"", "/log:`"$LogFile`"") -Wait -PassThru
    if ($Proc.ExitCode -ne 0 -and -not (Test-Path $EaSrc)) {
        Write-Error "MetaEditor64 compile failed (exit $($Proc.ExitCode)). Check $LogFile."
        exit 1
    }
    if (Test-Path $LogFile) {
        $LogText = Get-Content -Path $LogFile -Raw
        if ($LogText -match "([1-9]\d*)\s+error") {
            Write-Error "MQL5 compile reported errors. Check $LogFile."
            exit 1
        }
    }
}

if (-not (Test-Path $EaSrc)) {
    Write-Error "ProtoGenBridge.ex5 not found at $EaSrc"
    exit 1
}

$Targets = @(Get-ChildItem "$env:APPDATA\MetaQuotes\Terminal" -Directory -ErrorAction SilentlyContinue | Where-Object {
    $Dir = Join-Path $_.FullName "MQL5\Experts"
    (Test-Path $Dir) -and ([string]::IsNullOrEmpty($TerminalFilter) -or $_.FullName -like "*$TerminalFilter*")
})

if ($Targets.Count -eq 0) {
    Write-Error "No matching MT5 Terminal MQL5\Experts folder found."
    exit 1
}
if ($Targets.Count -gt 1 -and -not $ForceAll) {
    Write-Error "Found $($Targets.Count) MT5 terminals. Pass -TerminalFilter <id> to target one DEMO terminal, or -ForceAll to update all."
    exit 1
}

foreach ($Term in $Targets) {
    $DestFile = Join-Path $Term.FullName "MQL5\Experts\ProtoGenBridge.ex5"
    Copy-Item -Path $EaSrc -Destination $DestFile -Force
    Write-Host "Installed EA -> $DestFile"
}
Write-Host "Done! In MT5 Navigator, right-click Expert Advisors -> Refresh, then drag ProtoGenBridge onto a DEMO chart."
