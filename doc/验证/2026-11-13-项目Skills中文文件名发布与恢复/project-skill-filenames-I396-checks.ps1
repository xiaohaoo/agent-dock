param([ValidateSet('regression', 'production')][string]$Phase = 'regression')
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$sourceList = @('src-tauri/src/platform/lock.rs', 'src-tauri/src/tests/project_snapshot/project_projection/skills/unicode_directories/filenames.rs', 'src-tauri/src/domain/project.rs', 'src-tauri/src/domain/backup.rs', 'src-tauri/src/application/project_projection_service.rs', 'src-tauri/src/application/project_projection_service/authorization.rs', 'src-tauri/src/repository/project_repository/publication.rs', 'src-tauri/src/platform/filesystem.rs', 'src-tauri/src/tests/restore_point.rs', 'src-tauri/src/tests/project_snapshot/project_projection/skills.rs', 'src-tauri/src/tests/project_snapshot/project_projection/skills/unicode_directories.rs', 'src-tauri/src/tests/target_lock.rs', 'src-tauri/src/tests/file_publish/missing_parent.rs')
$before = @($sourceList | ForEach-Object { [ordered]@{ path = $_; sha256 = (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant() } })
$startedAt = [DateTime]::UtcNow
if ($Phase -eq 'regression') {
    $env:RUSTFLAGS = '-C codegen-units=256 -C debuginfo=0 -C opt-level=0'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_BUILD_JOBS = '1'
    cmd.exe /d /c "cargo test --manifest-path src-tauri/Cargo.toml --offline -j 1 --lib -- project_snapshot application::project_projection_service tests::file_publish tests::target_lock platform::lock tests::restore_point tests::config_operation tests::config_group tests::skill_native_sync tests::skill_capture --nocapture > .playwright-mcp/project-skill-filenames-I396-regression.log 2>&1"
} else {
    Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
    Remove-Item Env:CARGO_INCREMENTAL -ErrorAction SilentlyContinue
    Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
    $env:CARGO_BUILD_JOBS = '1'
    cmd.exe /d /c "cargo check --manifest-path src-tauri/Cargo.toml --offline -j 1 --lib > .playwright-mcp/project-skill-filenames-I396-production.log 2>&1"
}
$checkExitCode = $LASTEXITCODE
$after = @($sourceList | ForEach-Object { [ordered]@{ path = $_; sha256 = (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant() } })
$unchanged = ($before | ConvertTo-Json -Compress) -eq ($after | ConvertTo-Json -Compress)
[ordered]@{ phase = $Phase; startedAt = $startedAt.ToString('o'); finishedAt = [DateTime]::UtcNow.ToString('o'); exitCode = $checkExitCode; sourceList = $after; sourceUnchangedDuringCheck = $unchanged; testCompilerOverrides = ($Phase -eq 'regression'); defaultTestConcurrency = $true } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $PSScriptRoot "project-skill-filenames-I396-$Phase.json") -Encoding utf8
Get-Content -LiteralPath (Join-Path $PSScriptRoot "project-skill-filenames-I396-$Phase.log") -Tail 12
if (-not $unchanged) { throw 'Source changed during check' }
exit $checkExitCode
