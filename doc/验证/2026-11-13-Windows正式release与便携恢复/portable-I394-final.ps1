$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$nodeScriptList = @(Get-ChildItem -LiteralPath $PSScriptRoot -File | Where-Object { $_.Name.StartsWith('portable-I394-') -and $_.Extension -in @('.cjs', '.mjs') })
foreach ($script in $nodeScriptList) {
    node --check $script.FullName
    if ($LASTEXITCODE -ne 0) { throw "Node syntax failed: $($script.Name)" }
}
$powerShellScriptList = @(Get-ChildItem -LiteralPath $PSScriptRoot -File | Where-Object { $_.Name.StartsWith('portable-I394-') -and $_.Extension -eq '.ps1' })
foreach ($script in $powerShellScriptList) {
    $parseTokens = $null
    $parseErrors = $null
    $null = [Management.Automation.Language.Parser]::ParseFile($script.FullName, [ref]$parseTokens, [ref]$parseErrors)
    if ($parseErrors.Count -ne 0) { throw "PowerShell syntax failed: $($script.Name)" }
}
$scenarioList = @('first', 'restart', 'recovery', 'recovery-restart')
$processRecordList = foreach ($scenario in $scenarioList) {
    $launch = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot "portable-I394-$scenario-launch.json") | ConvertFrom-Json
    $termination = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot "portable-I394-$scenario-exit.json") | ConvertFrom-Json
    if ($launch.processId -ne $termination.processId -or $termination.exitCode -ne 0) { throw 'Launch and exit receipts differ or exit failed' }
    if (Get-Process -Id $launch.processId -ErrorAction SilentlyContinue) { throw "Original app PID still present: $($launch.processId)" }
    $executablePath = Join-Path $launch.root 'Agent Dock.exe'
    if (Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq $executablePath }) { throw 'Smoke executable still running' }
    if ((Get-FileHash -LiteralPath $executablePath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $launch.executableSha256) { throw 'Launched binary hash changed' }
    [ordered]@{ scenario = $scenario; processId = $launch.processId; exitCode = $termination.exitCode; noProcessRemaining = $true; executableSha256 = $launch.executableSha256 }
}
$remainingListenerList = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.LocalPort -in @(61395, 61396, 23795) })
if ($remainingListenerList.Count -ne 0) { throw 'Smoke/debug port remains listening' }
git diff --check
if ($LASTEXITCODE -ne 0) { throw 'Git diff check failed' }
[ordered]@{ checkedAt = [DateTime]::UtcNow.ToString('o'); nodeScriptList = @($nodeScriptList.Name); powerShellScriptList = @($powerShellScriptList.Name); processRecordList = @($processRecordList); listeningPorts = @(); gitDiffCheck = 'passed' } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $PSScriptRoot 'portable-I394-final.json') -Encoding utf8
Write-Output "Syntax: $($nodeScriptList.Count) Node, $($powerShellScriptList.Count) PowerShell. Four app exits verified; no own app or listeners remain."
