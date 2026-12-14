$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$env:RUSTFLAGS = '-C codegen-units=256 -C debuginfo=0 -C opt-level=0'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_BUILD_JOBS = '1'
$startedAt = [DateTime]::UtcNow
cmd.exe /d /c "cargo test --manifest-path src-tauri/Cargo.toml --offline -j 1 --lib -- --nocapture > .playwright-mcp/workspace-navigation-I393-rust.log 2>&1"
$testExitCode = $LASTEXITCODE
[ordered]@{ startedAt = $startedAt.ToString('o'); finishedAt = [DateTime]::UtcNow.ToString('o'); exitCode = $testExitCode; defaultTestConcurrency = $true; scope = 'all library tests, not ignored native tests' } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot 'workspace-navigation-I393-rust.json') -Encoding utf8
exit $testExitCode
