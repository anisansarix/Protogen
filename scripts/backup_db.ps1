# Backs up local SQLite WAL database files into ops/backups/<timestamp>/.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Stamp = Get-Date -Format "yyyyMMdd_HHmmss"
$Dest = Join-Path $Root "ops\backups\$Stamp"
New-Item -ItemType Directory -Force -Path $Dest | Out-Null

$Copied = 0
foreach ($Name in @("protogen.db", "protogen.db-wal", "protogen.db-shm")) {
    $Src = Join-Path $Root "data\$Name"
    if (Test-Path $Src) {
        Copy-Item -Path $Src -Destination (Join-Path $Dest $Name) -Force
        $Copied++
    }
}
Write-Host "Backed up $Copied SQLite file(s) to $Dest"
