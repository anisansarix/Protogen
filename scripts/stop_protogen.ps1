# Stops running ProtoGen server processes belonging to this workspace.
# Attempts graceful shutdown first before escalating to -Force.
$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Split-Path -Parent $PSScriptRoot)).Path
$TargetExe = (Join-Path $Root "target\release\pg-server.exe").ToLowerInvariant()

$Procs = @(Get-Process -Name "pg-server" -ErrorAction SilentlyContinue | Where-Object {
    $_.Path -and $_.Path.ToLowerInvariant().StartsWith($Root.ToLowerInvariant())
})

if ($Procs.Count -eq 0) {
    Write-Host "No running pg-server process found for workspace $Root."
    exit 0
}

foreach ($Proc in $Procs) {
    Write-Host "Stopping pg-server PID $($Proc.Id) ($($Proc.Path))..."
    try {
        $null = $Proc.CloseMainWindow()
    }
    catch {
        # Headless console process may not expose a main window.
    }
    if (-not $Proc.WaitForExit(3000)) {
        Write-Warning "PID $($Proc.Id) did not exit gracefully within 3s; forcing termination."
        Stop-Process -Id $Proc.Id -Force
        $null = $Proc.WaitForExit(3000)
    }
}
Write-Host "Stopped $($Procs.Count) pg-server process(es) cleanly (expected path: $TargetExe)."
