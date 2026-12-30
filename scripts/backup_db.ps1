# Atomically backs up the live SQLite WAL database using SQLite's Online Backup API
# and verifies the backup with PRAGMA integrity_check. Never blindly copies live WAL/SHM files.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Src = Join-Path $Root "data\protogen.db"
if (-not (Test-Path $Src)) {
    Write-Error "Source database not found: $Src"
    exit 1
}

$Stamp = Get-Date -Format "yyyyMMdd_HHmmss"
$DestDir = Join-Path $Root "ops\backups\$Stamp"
New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
$Dest = Join-Path $DestDir "protogen.db"

$Python = Get-Command python -ErrorAction SilentlyContinue
if ($null -eq $Python) {
    Write-Error "python is required for atomic SQLite online backup (sqlite3.Connection.backup)."
    exit 1
}

$PyScript = @'
import sqlite3, sys
src_path, dst_path = sys.argv[1], sys.argv[2]
src = sqlite3.connect(src_path, timeout=30.0)
dst = sqlite3.connect(dst_path)
try:
    with dst:
        src.backup(dst)
    row = dst.execute("PRAGMA integrity_check").fetchone()
    if not row or row[0] != "ok":
        raise RuntimeError(f"backup integrity_check failed: {row!r}")
    print(f"Verified SQLite backup integrity_check={row[0]}")
finally:
    dst.close()
    src.close()
'@

& $Python.Source -c $PyScript $Src $Dest
if ($LASTEXITCODE -ne 0) {
    Write-Error "Atomic SQLite backup failed (exit $LASTEXITCODE)"
    exit $LASTEXITCODE
}
Write-Host "Backed up verified SQLite snapshot to $Dest"
