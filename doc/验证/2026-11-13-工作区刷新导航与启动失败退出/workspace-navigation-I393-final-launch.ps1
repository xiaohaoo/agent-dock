param([ValidateSet('first', 'restart', 'bootclose')][string]$Scenario = 'first')
$ErrorActionPreference = 'Stop'
$workspaceRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$fixtureRoot = Join-Path $workspaceRoot 'dist-portable-smoke-I393-navigation-final-20261113'
$binaryPath = Join-Path $fixtureRoot 'Agent Dock.exe'
$markerPath = Join-Path $fixtureRoot '.agent-dock-I393-fixture'
if ($Scenario -eq 'first') {
    if (Test-Path -LiteralPath $fixtureRoot) { throw 'The desktop fixture directory must be new' }
    $build = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'workspace-navigation-I393-final-build.json') | ConvertFrom-Json
    if ($build.nativeExitCode -ne 0) { throw 'An embedded native build must succeed first' }
    New-Item -ItemType Directory -Path $fixtureRoot | Out-Null
    Set-Content -LiteralPath $markerPath -Value 'I393 isolated native navigation verification' -Encoding utf8
    Copy-Item -LiteralPath (Join-Path $workspaceRoot 'src-tauri/target/debug/tauri-app.exe') -Destination $binaryPath
    New-Item -ItemType Directory -Path (Join-Path $fixtureRoot 'unused-hermes') | Out-Null
}
if (-not (Test-Path -LiteralPath $markerPath -PathType Leaf)) { throw 'Fixture marker missing' }
if (Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq $binaryPath }) { throw 'The desktop fixture is already running' }
$generated = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'session-native-I392-verified-generated.json') | ConvertFrom-Json
$startInfo = [Diagnostics.ProcessStartInfo]::new($binaryPath)
$startInfo.WorkingDirectory = $fixtureRoot
$startInfo.UseShellExecute = $false
$startInfo.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
if ($startInfo.Environment.ContainsKey('WEBVIEW2_USER_DATA_FOLDER')) { throw 'The cache override must not be set' }
$startInfo.Environment['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS'] = '--remote-debugging-address=127.0.0.1 --remote-debugging-port=61393'
$startInfo.Environment['CLAUDE_CONFIG_DIR'] = ($generated.runList | Where-Object toolId -eq 'claude_code').fixtureRoot
$startInfo.Environment['CODEX_HOME'] = ($generated.runList | Where-Object toolId -eq 'codex').fixtureRoot
$startInfo.Environment['GEMINI_CLI_HOME'] = Join-Path ($generated.runList | Where-Object toolId -eq 'gemini_cli').fixtureRoot 'home'
$startInfo.Environment['HERMES_HOME'] = Join-Path $fixtureRoot 'unused-hermes'
$geminiLauncher = [IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $generated.nativePaths.gemini) '../../../.bin'))
$startInfo.Environment['PATH'] = @((Split-Path -Parent $generated.nativePaths.claude), (Split-Path -Parent $generated.nativePaths.codex), $geminiLauncher, (Split-Path -Parent $generated.nativePaths.node22), (Join-Path $env:SystemRoot 'System32')) -join ';'
$applicationProcess = [Diagnostics.Process]::Start($startInfo)
$evidence = [ordered]@{
    scenario = $Scenario; processId = $applicationProcess.Id; root = $fixtureRoot; port = 61393
    executableSha256 = (Get-FileHash -LiteralPath $binaryPath -Algorithm SHA256).Hash.ToLowerInvariant()
    workspaceSha256 = (Get-FileHash -LiteralPath (Join-Path $workspaceRoot 'src/components/agent-dock-workspace.tsx') -Algorithm SHA256).Hash.ToLowerInvariant()
    frontendBuild = 'workspace-navigation-I393-final-frontend.log'; nativeBuild = 'workspace-navigation-I393-final-native.log'
    cacheOverrideEnvironment = $false; nativeHomesIsolated = $true; startedAt = [DateTime]::UtcNow.ToString('o')
}
$evidence | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $PSScriptRoot "workspace-navigation-I393-final-$Scenario-launch.json") -Encoding utf8
$evidence | ConvertTo-Json -Depth 5
$applicationProcess.WaitForExit()
[ordered]@{ scenario = $Scenario; processId = $applicationProcess.Id; exitCode = $applicationProcess.ExitCode; exitedAt = [DateTime]::UtcNow.ToString('o') } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot "workspace-navigation-I393-final-$Scenario-exit.json") -Encoding utf8
Write-Output "Application exit code: $($applicationProcess.ExitCode)"
exit $applicationProcess.ExitCode
