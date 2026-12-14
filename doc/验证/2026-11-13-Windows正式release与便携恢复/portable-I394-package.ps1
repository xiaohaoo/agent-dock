$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$buildRecord = Get-Content -Raw -LiteralPath .playwright-mcp/portable-I394-release-build.json | ConvertFrom-Json
if ($buildRecord.buildExitCode -ne 0 -or $buildRecord.sourceCheckExitCode -ne 0) { throw 'An unchanged-source official release build must pass first' }
cmd.exe /d /c "npm run package:portable:windows -- -OutputDirectory dist-portable-windows-0.1.0-20261113-I394 -BinaryPath src-tauri/target/release/tauri-app.exe > .playwright-mcp/portable-I394-package-release.log 2>&1"
if ($LASTEXITCODE -ne 0) { throw 'Release packaging failed; existing directory must not be reused' }
cmd.exe /d /c "npm run package:portable:windows -- -OutputDirectory dist-portable-smoke-I394-20261113 -BinaryPath src-tauri/target/release/tauri-app.exe > .playwright-mcp/portable-I394-package-smoke.log 2>&1"
if ($LASTEXITCODE -ne 0) { throw 'Smoke packaging failed' }
cmd.exe /d /c "npm run package:portable:windows -- -OutputDirectory dist-portable-windows-0.1.0-20261113-I394 -BinaryPath src-tauri/target/release/tauri-app.exe > .playwright-mcp/portable-I394-package-repeat.log 2>&1"
$repeatExitCode = $LASTEXITCODE
if ($repeatExitCode -eq 0) { throw 'Packaging must refuse an existing directory' }
node .playwright-mcp/portable-I394-artifact.cjs
if ($LASTEXITCODE -ne 0) { throw 'Portable artifact verification failed' }
