param([ValidateSet('before', 'final', 'restart')][string]$Scenario = 'before', [switch]$ObserveExisting)
$ErrorActionPreference = 'Stop'
$workspaceRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$directorySuffix = if ($Scenario -eq 'before') { 'before' } else { 'final' }
$fixtureRoot = Join-Path $workspaceRoot "dist-portable-smoke-I393-recovery-$directorySuffix-20261113"
$binaryPath = Join-Path $fixtureRoot 'Agent Dock.exe'
if ($Scenario -ne 'restart') {
    if (Test-Path -LiteralPath $fixtureRoot) { throw 'Use a new recovery fixture directory' }
    $sourceRoot = Join-Path $workspaceRoot 'dist-portable-smoke-I393-navigation-20261113'
    if (Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq (Join-Path $sourceRoot 'Agent Dock.exe') }) { throw 'Source fixture must have exited' }
    New-Item -ItemType Directory -Path (Join-Path $fixtureRoot 'config/backups/database') | Out-Null
    Set-Content -LiteralPath (Join-Path $fixtureRoot '.agent-dock-I393-fixture') -Value 'Isolated I393 corrupt database close fixture' -Encoding utf8
    $binarySource = if ($Scenario -eq 'before') { Join-Path $sourceRoot 'Agent Dock.exe' } else { Join-Path $workspaceRoot 'src-tauri/target/debug/tauri-app.exe' }
    Copy-Item -LiteralPath $binarySource -Destination $binaryPath
    node (Join-Path $PSScriptRoot 'workspace-navigation-I393-recovery-candidate.cjs') (Join-Path $fixtureRoot 'config/backups/database/39300000-0000-4000-8000-000000000001.db') | Set-Content -LiteralPath (Join-Path $PSScriptRoot "workspace-navigation-I393-recovery-$Scenario-candidate.json") -Encoding utf8
    if ($LASTEXITCODE -ne 0) { throw 'Consistent recovery candidate preparation failed' }
    [IO.File]::WriteAllText((Join-Path $fixtureRoot 'config/config.db'), 'I393 intentionally corrupt isolated database')
}
if (-not (Test-Path -LiteralPath (Join-Path $fixtureRoot '.agent-dock-I393-fixture'))) { throw 'Fixture marker missing' }
$existingProcess = @(Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq $binaryPath })
if ($existingProcess.Count -gt 0 -and -not ($ObserveExisting -and $Scenario -eq 'restart' -and $existingProcess.Count -eq 1)) { throw 'Recovery fixture already running' }
$primarySha256Before = if ($existingProcess.Count -eq 0) { (Get-FileHash -LiteralPath (Join-Path $fixtureRoot 'config/config.db') -Algorithm SHA256).Hash.ToLowerInvariant() } else { $null }
$startInfo = [Diagnostics.ProcessStartInfo]::new($binaryPath)
$startInfo.WorkingDirectory = $fixtureRoot
$startInfo.UseShellExecute = $false
$startInfo.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
if ($startInfo.Environment.ContainsKey('WEBVIEW2_USER_DATA_FOLDER')) { throw 'No cache override permitted' }
$startInfo.Environment['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS'] = '--remote-debugging-address=127.0.0.1 --remote-debugging-port=61394'
foreach ($toolDirectoryName in @('CLAUDE_CONFIG_DIR', 'CODEX_HOME', 'GEMINI_CLI_HOME', 'HERMES_HOME')) {
    $startInfo.Environment[$toolDirectoryName] = Join-Path $fixtureRoot "unused-$toolDirectoryName"
}
$applicationProcess = if ($existingProcess.Count -eq 1) { Get-Process -Id $existingProcess[0].ProcessId } else { [Diagnostics.Process]::Start($startInfo) }
[ordered]@{ scenario = $Scenario; processId = $applicationProcess.Id; root = $fixtureRoot; executableSha256 = (Get-FileHash -LiteralPath $binaryPath -Algorithm SHA256).Hash.ToLowerInvariant(); startedAt = $applicationProcess.StartTime.ToUniversalTime().ToString('o'); observedAfterLauncherHashFailure = [bool]$ObserveExisting; primarySha256Before = $primarySha256Before; candidateSha256 = (Get-FileHash -LiteralPath (Join-Path $fixtureRoot 'config/backups/database/39300000-0000-4000-8000-000000000001.db') -Algorithm SHA256).Hash.ToLowerInvariant() } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot "workspace-navigation-I393-recovery-$Scenario-launch.json") -Encoding utf8
$applicationProcess.WaitForExit()
[ordered]@{ scenario = $Scenario; processId = $applicationProcess.Id; exitCode = $applicationProcess.ExitCode; exitedAt = [DateTime]::UtcNow.ToString('o'); primarySha256After = (Get-FileHash -LiteralPath (Join-Path $fixtureRoot 'config/config.db') -Algorithm SHA256).Hash.ToLowerInvariant() } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot "workspace-navigation-I393-recovery-$Scenario-exit.json") -Encoding utf8
Write-Output "Application exit code: $($applicationProcess.ExitCode)"
exit $applicationProcess.ExitCode
