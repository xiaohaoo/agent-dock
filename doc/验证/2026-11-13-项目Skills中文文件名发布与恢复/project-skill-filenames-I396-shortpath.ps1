$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class I396ShortPath {
[DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
public static extern uint GetShortPathName(string longPath, StringBuilder shortPath, uint capacity);
}
"@
$probeRoot = Join-Path $env:TEMP ('agent-dock-I396-alias-' + [Guid]::NewGuid())
[IO.Directory]::CreateDirectory($probeRoot) | Out-Null
$probePath = Join-Path $probeRoot '说明-文件名观察.json'
[IO.File]::WriteAllText($probePath, 'isolated alias probe')
$buffer = New-Object Text.StringBuilder 32768
$count = [I396ShortPath]::GetShortPathName($probePath, $buffer, $buffer.Capacity)
[ordered]@{ probePath=$probePath; resultLength=$count; win32Error=[Runtime.InteropServices.Marshal]::GetLastWin32Error(); returnedPath=$buffer.ToString(); actualAlias=($count -gt 0 -and $buffer.ToString() -cne $probePath); lockAliasVerified=$false } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $PSScriptRoot 'project-skill-filenames-I396-shortpath.json') -Encoding utf8
[IO.File]::Delete($probePath)
[IO.Directory]::Delete($probeRoot)