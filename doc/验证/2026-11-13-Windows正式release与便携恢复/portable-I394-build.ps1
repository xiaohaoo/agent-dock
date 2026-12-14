$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS -or $env:CARGO_PROFILE_RELEASE_OPT_LEVEL -or $env:CARGO_PROFILE_RELEASE_LTO) { throw 'Release build must use the repository profile without inherited compiler overrides' }
$env:CARGO_NET_OFFLINE = 'true'
$env:CARGO_BUILD_JOBS = '1'
node .playwright-mcp/portable-I394-source.cjs before
if ($LASTEXITCODE -ne 0) { throw 'Source inventory failed' }
$beforeBinary = Get-Item -LiteralPath src-tauri/target/release/tauri-app.exe
$previousBinarySha256 = (Get-FileHash -LiteralPath $beforeBinary.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
$startedAt = [DateTime]::UtcNow
cmd.exe /d /c "npm run tauri build -- --no-bundle > .playwright-mcp/portable-I394-release-build.log 2>&1"
$buildExitCode = $LASTEXITCODE
$sourceCheckExitCode = $null
if ($buildExitCode -eq 0) {
    node .playwright-mcp/portable-I394-source.cjs after
    $sourceCheckExitCode = $LASTEXITCODE
}
[ordered]@{ startedAt = $startedAt.ToString('o'); finishedAt = [DateTime]::UtcNow.ToString('o'); buildExitCode = $buildExitCode; sourceCheckExitCode = $sourceCheckExitCode; profile = 'repository release, codegen-units=1,lto=true,opt-level=3,panic=abort,strip=true'; command = 'npm run tauri build -- --no-bundle'; cargoOffline = $true; cargoBuildJobs = 1; previousBinarySha256 = $previousBinarySha256; executableSha256 = $(if ($buildExitCode -eq 0) { (Get-FileHash -LiteralPath src-tauri/target/release/tauri-app.exe -Algorithm SHA256).Hash.ToLowerInvariant() } else { $null }) } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot 'portable-I394-release-build.json') -Encoding utf8
if ($buildExitCode -ne 0) { exit $buildExitCode }
exit $sourceCheckExitCode
