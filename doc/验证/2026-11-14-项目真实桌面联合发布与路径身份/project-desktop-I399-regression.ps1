$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$testBinary = 'src-tauri/target/debug/deps/tauri_app_lib-dfb06fa5759292fc.exe'
$before = Get-Content -Raw -LiteralPath .playwright-mcp/project-desktop-I399-source-before.json | ConvertFrom-Json
foreach ($entry in $before.fileRecordList) {
    if ((Get-FileHash -LiteralPath $entry.path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $entry.sha256) { throw "Changed source: $($entry.path)" }
}
$startedAt = [DateTime]::UtcNow
& $testBinary project_snapshot application::project_projection_service tests::provider_switch tests::codex_direct tests::gemini_direct tests::config_operation tests::config_group --nocapture *> .playwright-mcp/project-desktop-I399-regression.log
$testExitCode = $LASTEXITCODE
$afterMatches = $true
foreach ($entry in $before.fileRecordList) {
    if ((Get-FileHash -LiteralPath $entry.path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $entry.sha256) { $afterMatches = $false }
}
[ordered]@{startedAt=$startedAt.ToString('o');finishedAt=[DateTime]::UtcNow.ToString('o');exitCode=$testExitCode;sourceUnchanged=$afterMatches;testExecutable=$testBinary;testExecutableSha256=(Get-FileHash -LiteralPath $testBinary -Algorithm SHA256).Hash.ToLowerInvariant();sourceFingerprint=$before.fingerprint;defaultConcurrency=$true;compilerOverrides=$false} | ConvertTo-Json | Set-Content -LiteralPath .playwright-mcp/project-desktop-I399-regression.json -Encoding utf8
Get-Content -LiteralPath .playwright-mcp/project-desktop-I399-regression.log -Tail 14
if (-not $afterMatches) { throw 'Source changed during regression' }
exit $testExitCode
