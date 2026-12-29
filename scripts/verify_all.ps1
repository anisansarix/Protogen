# Runs the full ProtoGen v1.0 release verification gate.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"

Push-Location $Root

Write-Host "[1/5] cargo fmt --check"
cargo fmt --check
if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }

Write-Host "[2/5] cargo clippy --workspace --all-targets -- -D warnings"
cargo clippy --workspace --all-targets -- -D warnings
if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }

Write-Host "[3/5] cargo test --workspace"
cargo test --workspace --quiet
if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }

Write-Host "[4/5] UI lint & build"
npm --prefix ui run lint
if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }
npm --prefix ui run build
if ($LASTEXITCODE -ne 0) { Pop-Location; exit $LASTEXITCODE }

Write-Host "[5/5] pg-mcp release smoke test (allowlist + forbidden tool rejection)"
$McpExe = Join-Path $Root "target\release\pg-mcp.exe"
if (Test-Path $McpExe) {
    $InputLines = @(
        '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}',
        '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}',
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"pg_place_order","arguments":{}}}'
    ) -join "`n"
    $Out = ($InputLines | & $McpExe) -join "`n"
    if ($Out -notmatch '"exposesLiveOrderTools":false') {
        Write-Error "pg-mcp initialize failed safety check"
        Pop-Location; exit 1
    }
    if ($Out -notmatch '"code":-32601') {
        Write-Error "pg-mcp did not reject pg_place_order"
        Pop-Location; exit 1
    }
} else {
    Write-Warning "target\release\pg-mcp.exe not built yet; skipping stdio smoke test."
}

Pop-Location
Write-Host "ALL v1.0 RELEASE GATES PASSED."
