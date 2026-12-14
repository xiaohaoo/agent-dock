param([ValidateSet('first', 'restart', 'recovery', 'recovery-restart')][string]$Scenario = 'first')
$ErrorActionPreference = 'Stop'
$launch = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot "portable-I394-$Scenario-launch.json") | ConvertFrom-Json
$browserProcessList = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($launch.processId) AND Name = 'msedgewebview2.exe'")
$expectedCache = Join-Path $launch.root 'config/webview'
if ($browserProcessList.Count -eq 0) { throw 'No real WebView2 child process observed' }
if (@($browserProcessList | Where-Object { -not $_.CommandLine -or -not $_.CommandLine.Contains($expectedCache) }).Count -ne 0) { throw 'WebView2 process exited during profile audit or its cache path differs from the fixed directory' }
$binary = Get-Item -LiteralPath (Join-Path $launch.root 'Agent Dock.exe')
$signature = Get-AuthenticodeSignature -LiteralPath $binary.FullName
[ordered]@{ scenario = $Scenario; processId = $launch.processId; expectedCache = $expectedCache; actualCachePathVerified = $true; browserProcessIdList = @($browserProcessList.ProcessId); productVersion = $binary.VersionInfo.ProductVersion; signatureStatus = $signature.Status.ToString(); executableSha256 = (Get-FileHash -LiteralPath $binary.FullName -Algorithm SHA256).Hash.ToLowerInvariant() } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot "portable-I394-$Scenario-profile.json") -Encoding utf8
