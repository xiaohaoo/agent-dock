$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$env:RUSTFLAGS = '-C codegen-units=256 -C debuginfo=0 -C opt-level=0'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_BUILD_JOBS = '1'
$startedAt = [DateTime]::UtcNow
cmd.exe /d /c "cargo build --manifest-path src-tauri/Cargo.toml --offline -j 1 --features tauri/custom-protocol > .playwright-mcp/workspace-navigation-I393-native-build.log 2>&1"
$buildExitCode = $LASTEXITCODE
[ordered]@{ startedAt = $startedAt.ToString('o'); finishedAt = [DateTime]::UtcNow.ToString('o'); exitCode = $buildExitCode; embeddedFrontend = $true } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot 'workspace-navigation-I393-native-build.json') -Encoding utf8
exit $buildExitCode
