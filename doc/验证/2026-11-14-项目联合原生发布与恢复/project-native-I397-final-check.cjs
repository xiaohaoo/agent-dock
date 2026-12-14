const fs = require('node:fs');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const base = 'doc/验证/2026-11-14-项目联合原生发布与恢复';
const record = JSON.parse(fs.readFileSync(base + '.json', 'utf8'));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
for (const entry of record.archiveList) {
  assert.equal(sha(fs.readFileSync(entry.archivePath)), entry.sha256, entry.archivePath);
  assert.equal(sha(fs.readFileSync(entry.sourcePath)), entry.sha256, entry.sourcePath);
}
for (const entry of record.production.sourceList) assert.equal(sha(fs.readFileSync(entry.path)), entry.sha256, entry.path);
assert.equal(sha(fs.readFileSync(record.testExecutable.path)), record.testExecutable.sha256);
const run = (command, args) => {
  const output = spawnSync(command, args, { encoding: 'utf8', windowsHide: true });
  assert.equal(output.status, 0, output.stdout + output.stderr); return output.stdout;
};
const traceability = JSON.parse(run(process.execPath, ['.playwright-mcp/session-export-I382-traceability.cjs']));
for (const script of record.archiveList.filter(entry => /\.(?:cjs|mjs)$/.test(entry.sourcePath))) run(process.execPath, ['--check', script.sourcePath]);
run('py', ['-m', 'py_compile', '.playwright-mcp/project-native-I397-audit.py']);
run('pwsh', ['-NoProfile', '-Command', "$ErrorActionPreference='Stop'; $syntaxErrors=$null; [System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path -LiteralPath '.playwright-mcp/project-native-I397-checks.ps1').Path,[ref]$null,[ref]$syntaxErrors) | Out-Null; if ($syntaxErrors.Count) { throw ($syntaxErrors | Out-String) }"]);
run('rustfmt', ['--edition', '2024', '--config', 'skip_children=true', '--check',
  'src-tauri/src/application/project_projection_service.rs',
  'src-tauri/src/tests/project_snapshot/project_projection.rs',
  'src-tauri/src/tests/project_snapshot/project_projection/publication.rs',
  'src-tauri/src/tests/project_snapshot/project_projection/publication/mcp_rebase.rs',
  'src-tauri/src/tests/project_snapshot/project_projection/native_claude.rs',
]);
run('git', ['diff', '--check']);
const releaseFile = 'dist-portable-windows-0.1.0-20261113-I394/Agent Dock.exe';
const releaseSha256 = sha(fs.readFileSync(releaseFile));
assert.equal(releaseSha256, '4811144430cfdefb39a9af217f3a25579553cb57f6f641c3418c232660860ba0');
assert.equal(fs.readdirSync('dist-portable-windows-0.1.0-20261113-I394/config').length, 0);
const processIds = record.nativeRunList.map(item => item.report.testProcessId);
const audit = JSON.parse(run('pwsh', ['-NoProfile', '-Command', `$ErrorActionPreference='Stop'; $rootList=@(${record.nativeRunList.map(item => "'" + item.report.root.replaceAll("'", "''") + "'").join(',')}); $processList=@(Get-CimInstance Win32_Process | Where-Object { $process=$_; ($process.ProcessId -in @(${processIds.join(',')})) -or $process.Name -eq 'tauri_app_lib-93539bb6d483a727.exe' -or ($process.CommandLine -and @($rootList | Where-Object { $process.CommandLine.Contains($_) }).Count -gt 0 -and $process.ProcessId -ne $PID) } | Select-Object ProcessId,Name); $listenerList=@(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.LocalPort -in @(${record.nativeRunList.map(item => {
  // 端口仅从配置结构中读取，绝不输出认证字段。
  const settings = JSON.parse(fs.readFileSync(item.root + '/native/settings.json', 'utf8'));
  return Number(new URL(settings.env.ANTHROPIC_BASE_URL).port);
}).join(',')}) } | Select-Object LocalAddress,LocalPort,OwningProcess); [ordered]@{processList=$processList; listenerList=$listenerList} | ConvertTo-Json -Depth 4`]));
assert.equal(audit.processList.length, 0); assert.equal(audit.listenerList.length, 0);
const outcome = { increment: 'I397', verifiedAt: new Date().toISOString(), traceability, archives: record.archiveList.length, sourceFiles: record.production.sourceList.length, archiveHashesMatchSources: true, nativeTestBinaryHashMatches: true, scriptSyntax: true, scopedRustFormat: true, gitDiffCheck: true, audit, releaseSha256, releaseConfigEmpty: true, releaseContainsI395I396I397: false, goalComplete: false };
fs.writeFileSync(base + '-核对.json', JSON.stringify(outcome, null, 2));
console.log(JSON.stringify(outcome, null, 2));
