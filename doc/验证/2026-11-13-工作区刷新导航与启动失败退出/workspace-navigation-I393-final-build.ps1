$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$env:RUSTFLAGS = '-C codegen-units=256 -C debuginfo=0 -C opt-level=0'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_BUILD_JOBS = '1'
$startedAt = [DateTime]::UtcNow
cmd.exe /d /c "npm run build > .playwright-mcp/workspace-navigation-I393-final-frontend.log 2>&1"
$frontendExitCode = $LASTEXITCODE
if ($frontendExitCode -ne 0) { exit $frontendExitCode }
cmd.exe /d /c "cargo build --manifest-path src-tauri/Cargo.toml --offline -j 1 --features tauri/custom-protocol > .playwright-mcp/workspace-navigation-I393-final-native.log 2>&1"
$nativeExitCode = $LASTEXITCODE
[ordered]@{ startedAt = $startedAt.ToString('o'); finishedAt = [DateTime]::UtcNow.ToString('o'); frontendExitCode = $frontendExitCode; nativeExitCode = $nativeExitCode; embeddedFrontend = $true } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot 'workspace-navigation-I393-final-build.json') -Encoding utf8
if ($nativeExitCode -ne 0) { exit $nativeExitCode }
cmd.exe /d /c "cargo test --manifest-path src-tauri/Cargo.toml --offline -j 1 --lib routing_queue -- --nocapture > .playwright-mcp/workspace-navigation-I393-final-routing-tests.log 2>&1"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
cmd.exe /d /c "cargo test --manifest-path src-tauri/Cargo.toml --offline -j 1 --lib database_recovery -- --nocapture > .playwright-mcp/workspace-navigation-I393-final-recovery-tests.log 2>&1"
exit $LASTEXITCODE
