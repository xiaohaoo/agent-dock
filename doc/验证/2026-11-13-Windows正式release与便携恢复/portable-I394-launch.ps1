param([ValidateSet('first', 'restart', 'recovery', 'recovery-restart')][string]$Scenario = 'first')
$ErrorActionPreference = 'Stop'
$workspaceRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$isRecovery = $Scenario.StartsWith('recovery')
$fixtureRoot = Join-Path $workspaceRoot $(if ($isRecovery) { 'dist-portable-smoke-I394-recovery-20261113' } else { 'dist-portable-smoke-I394-20261113' })
$binaryPath = Join-Path $fixtureRoot 'Agent Dock.exe'
$artifacts = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'portable-I394-artifact.json') | ConvertFrom-Json
if ($isRecovery) {
    $setup = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'portable-I394-recovery-setup.json') | ConvertFrom-Json
    if ($setup.root -ne $fixtureRoot) { throw 'Recovery directory must match verified fixture setup' }
} elseif (-not ($artifacts.directoryList | Where-Object { $_.root -eq $fixtureRoot })) { throw 'Smoke directory must match verified release artifact' }
if ((Get-FileHash -LiteralPath $binaryPath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $artifacts.build.executableSha256) { throw 'Executable does not match the official build' }
if (Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq $binaryPath }) { throw 'Smoke application already running' }
if ($Scenario -eq 'first' -and @(Get-ChildItem -LiteralPath (Join-Path $fixtureRoot 'config') -Force).Count -ne 0) { throw 'First launch requires a pristine packaged config directory' }
$generated = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'session-native-I392-verified-generated.json') | ConvertFrom-Json
$startInfo = [Diagnostics.ProcessStartInfo]::new($binaryPath)
$startInfo.WorkingDirectory = $fixtureRoot
$startInfo.UseShellExecute = $false
$startInfo.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
if ($startInfo.Environment.ContainsKey('WEBVIEW2_USER_DATA_FOLDER')) { throw 'The cache override must not be set' }
$debugPort = if ($isRecovery) { 61396 } else { 61395 }
$startInfo.Environment['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS'] = "--remote-debugging-address=127.0.0.1 --remote-debugging-port=$debugPort"
$startInfo.Environment['CLAUDE_CONFIG_DIR'] = ($generated.runList | Where-Object toolId -eq 'claude_code').fixtureRoot
$startInfo.Environment['CODEX_HOME'] = ($generated.runList | Where-Object toolId -eq 'codex').fixtureRoot
$startInfo.Environment['GEMINI_CLI_HOME'] = Join-Path ($generated.runList | Where-Object toolId -eq 'gemini_cli').fixtureRoot 'home'
$startInfo.Environment['HERMES_HOME'] = Join-Path $fixtureRoot 'unused-hermes'
$geminiLauncher = [IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $generated.nativePaths.gemini) '../../../.bin'))
$startInfo.Environment['PATH'] = @((Split-Path -Parent $generated.nativePaths.claude), (Split-Path -Parent $generated.nativePaths.codex), $geminiLauncher, (Split-Path -Parent $generated.nativePaths.node22), (Join-Path $env:SystemRoot 'System32')) -join ';'
$applicationProcess = [Diagnostics.Process]::Start($startInfo)
$record = [ordered]@{ scenario = $Scenario; processId = $applicationProcess.Id; root = $fixtureRoot; port = $debugPort; profile = 'official release'; executableSha256 = (Get-FileHash -LiteralPath $binaryPath -Algorithm SHA256).Hash.ToLowerInvariant(); cacheOverrideEnvironment = $false; nativeHomesIsolated = $true; startedAt = $applicationProcess.StartTime.ToUniversalTime().ToString('o') }
$record | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot "portable-I394-$Scenario-launch.json") -Encoding utf8
$record | ConvertTo-Json
$applicationProcess.WaitForExit()
[ordered]@{ scenario = $Scenario; processId = $applicationProcess.Id; exitCode = $applicationProcess.ExitCode; exitedAt = [DateTime]::UtcNow.ToString('o') } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot "portable-I394-$Scenario-exit.json") -Encoding utf8
Write-Output "Application exit code: $($applicationProcess.ExitCode)"
exit $applicationProcess.ExitCode
