[CmdletBinding()]
param(
    [string]$OutputDirectory = "dist-portable",
    [string]$BinaryPath = ""
)

$ErrorActionPreference = "Stop"
$scriptPath = Join-Path $PSScriptRoot "prepare-portable.mjs"
# 参数保持独立传递，输出目录必须全新；不覆盖现有运行配置。
& node $scriptPath $OutputDirectory $BinaryPath
if ($LASTEXITCODE -ne 0) {
    throw "便携打包未完成，请核对输出目录；已有目录不会被复用。"
}
