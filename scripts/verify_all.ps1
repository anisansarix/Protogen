# Runs the full ProtoGen v2.0 release verification gate.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"

Push-Location $Root
try {
    Write-Host "[1/5] cargo fmt --check"
    cargo fmt --check
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[2/5] cargo clippy --workspace --all-targets -- -D warnings"
    cargo clippy --workspace --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[3/5] cargo test --workspace"
    cargo test --workspace --quiet
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[4/5] UI lint & build"
    npm --prefix ui run lint
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    npm --prefix ui run build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[5/5] pg-mcp release smoke test (allowlist + forbidden tool rejection)"
    $McpExe = Join-Path $Root "target\release\pg-mcp.exe"
    if (-not (Test-Path $McpExe)) {
        Write-Host "Building release pg-mcp.exe..."
        cargo build --release -p pg-mcp
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    $InputLines = @(
        '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}',
        '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}',
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"pg_place_order","arguments":{}}}',
        '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"pg_close_position","arguments":{}}}',
        '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"pg_modify_order","arguments":{}}}',
        '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"pg_edit_limits","arguments":{}}}'
    ) -join "`n"
    $OutLines = @($InputLines | & $McpExe)
    if ($OutLines.Count -lt 6) {
        Write-Error "pg-mcp returned fewer than 6 responses ($($OutLines.Count))"
        exit 1
    }
    $ById = @{}
    foreach ($Line in $OutLines) {
        $Parsed = $Line | ConvertFrom-Json
        $ById["$($Parsed.id)"] = $Parsed
    }
    if (-not $ById.ContainsKey("1") -or $ById["1"].result.serverInfo.exposesLiveOrderTools -ne $false) {
        Write-Error "pg-mcp initialize failed serverInfo.exposesLiveOrderTools=false check"
        exit 1
    }
    foreach ($BadId in @("3", "4", "5", "6")) {
        if (-not $ById.ContainsKey($BadId) -or $ById[$BadId].error.code -ne -32601) {
            Write-Error "pg-mcp did not reject forbidden tool request id=$BadId with -32601"
            exit 1
        }
    }
}
finally {
    Pop-Location
}
Write-Host "ALL v2.0 RELEASE GATES PASSED."
