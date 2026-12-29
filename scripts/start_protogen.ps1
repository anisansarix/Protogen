# Starts ProtoGen locally using the compiled release binary serving the built UI.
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

$Proc = Start-Process -FilePath $ServerExe -ArgumentList "--serve-ui" -WorkingDirectory $Root -PassThru
Write-Host "ProtoGen started (PID: $($Proc.Id))"
Write-Host "Operating Center URL: http://127.0.0.1:8787"
Write-Host "Stop anytime with:    .\scripts\stop_protogen.ps1"
