# Stops running ProtoGen server processes cleanly.
$ErrorActionPreference = "SilentlyContinue"
$Procs = Get-Process -Name "pg-server" -ErrorAction SilentlyContinue
if ($Procs) {
    $Procs | Stop-Process -Force
    Write-Host "Stopped $($Procs.Count) pg-server process(es)."
} else {
    Write-Host "No running pg-server process found."
}
