const fs = require('node:fs');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const base = 'doc/验证/2026-11-13-工作区刷新导航与启动失败退出';
const sha = file => createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const facts = JSON.parse(fs.readFileSync(base + '.json'));
for (const file of facts.archiveList) assert.equal(sha(file.path), file.sha256, file.path);
for (const file of facts.productionChange.sourceList) assert.equal(sha(file.path), file.sha256, file.path);
const traceabilityRun = spawnSync(process.execPath, ['.playwright-mcp/session-export-I382-traceability.cjs'], { encoding: 'utf8' });
assert.equal(traceabilityRun.status, 0); const traceability = JSON.parse(traceabilityRun.stdout);
const syntaxFileList = fs.readdirSync('.playwright-mcp').filter(file => file.includes('I393') && file.endsWith('.cjs'));
for (const file of syntaxFileList) {
  const check = spawnSync(process.execPath, ['--check', '.playwright-mcp/' + file], { encoding: 'utf8' });
  assert.equal(check.status, 0, file + check.stderr);
}
const gitCheck = spawnSync('git', ['diff', '--check'], { encoding: 'utf8' });
assert.equal(gitCheck.status, 0);
for (const [before, after] of [
  ['workspace-before.tsx', 'src/components/agent-dock-workspace.tsx'],
  ['api-before.ts', 'src/api.ts'], ['app-before.rs', 'src-tauri/src/commands/app.rs'],
]) {
  const check = spawnSync('git', ['diff', '--no-index', '--check', '.playwright-mcp/workspace-navigation-I393-' + before, after], { encoding: 'utf8' });
  assert.equal(check.status, 1); assert.equal(check.stdout, '');
}
const style = spawnSync('rustfmt', ['--check', '--edition', '2024', 'src-tauri/src/commands/app.rs'], { encoding: 'utf8' });
assert.equal(style.status, 0, style.stderr);
const processCheck = spawnSync('powershell', ['-NoProfile', '-Command', "Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '*dist-portable-smoke-I393*\\Agent Dock.exe' } | Select-Object -ExpandProperty ProcessId"], { encoding: 'utf8' });
assert.equal(processCheck.status, 0); assert.equal(processCheck.stdout.trim(), '');
const ports = spawnSync('powershell', ['-NoProfile', '-Command', "@(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.LocalPort -in @(14393,61393,61394) }).Count"], { encoding: 'utf8' });
assert.equal(ports.status, 0); assert.equal(ports.stdout.trim(), '0');
const powerShellCheck = spawnSync('powershell', ['-NoProfile', '-Command', "$scriptFileList = @(Get-ChildItem -LiteralPath .playwright-mcp -Filter '*I393*.ps1' -File); foreach ($scriptFile in $scriptFileList) { $parseTokens = $null; $parseErrors = $null; [void][System.Management.Automation.Language.Parser]::ParseFile($scriptFile.FullName, [ref]$parseTokens, [ref]$parseErrors); if ($parseErrors.Count -gt 0) { throw ($parseErrors | Out-String) } }; Write-Output $scriptFileList.Count"], { encoding: 'utf8' });
assert.equal(powerShellCheck.status, 0);
const record = { traceability, archiveFilesVerified: facts.archiveList.length, archiveBytes: facts.archiveList.reduce((sum, file) => sum + file.bytes, 0), finalSourceHashesVerified: true, sourceDiffBoundariesVerified: true, nodeScriptSyntaxChecked: syntaxFileList.length, powerShellScriptSyntaxChecked: Number(powerShellCheck.stdout.trim()), changedRustFormatting: true, gitDiffCheck: true, ownNativeProcessesRemaining: 0, ownListeningPortsRemaining: 0, earlierFullSuiteIsNotFinalSourceFullSuite: true, viteStoppedByInterrupt: true, viteWatchBusyWarnings: 'Test server observed EBUSY on native fixture files; all completed tests retained. Fixture directories added to test-only ignore list for replay; no production config changed.', goalStillIncomplete: true };
fs.writeFileSync(base + '-核对.json', JSON.stringify(record, null, 2) + '\n');
console.log(JSON.stringify(record, null, 2));
