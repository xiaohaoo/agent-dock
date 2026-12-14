const fs = require('node:fs');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const base = 'doc/验证/2026-11-14-Codex项目联合发布与入口名恢复';
const record = JSON.parse(fs.readFileSync(base + '.json', 'utf8'));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
for (const entry of record.archiveList) {
  assert.equal(sha(fs.readFileSync(entry.archivePath)), entry.sha256, entry.archivePath);
  assert.equal(sha(fs.readFileSync(entry.sourcePath)), entry.sha256, entry.sourcePath);
}
for (const source of record.production.sourceList) assert.equal(sha(fs.readFileSync(source.path)), source.sha256, source.path);
assert.equal(sha(fs.readFileSync(record.testExecutable.path)), record.testExecutable.sha256);
assert(record.nativeRunList[3].report.postPreviewExternalChangeRejected);
const run = (command, args) => {
  const output = spawnSync(command, args, { encoding: 'utf8', windowsHide: true });
  assert.equal(output.status, 0, output.stdout + output.stderr); return output.stdout;
};
const traceability = JSON.parse(run(process.execPath, ['.playwright-mcp/session-export-I382-traceability.cjs']));
for (const source of record.archiveList.filter(item => /\.(?:cjs|mjs)$/.test(item.sourcePath))) run(process.execPath, ['--check', source.sourcePath]);
for (const source of record.archiveList.filter(item => /\.py$/.test(item.sourcePath))) run('py', ['-m', 'py_compile', source.sourcePath]);
run('pwsh', ['-NoProfile', '-Command', "$ErrorActionPreference='Stop'; $syntaxErrors=$null; [System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path -LiteralPath '.playwright-mcp/project-codex-I398-checks.ps1').Path,[ref]$null,[ref]$syntaxErrors) | Out-Null; if ($syntaxErrors.Count) { throw ($syntaxErrors | Out-String) }"]);
const rustFiles = record.production.sourceList.filter(item => /\.rs$/.test(item.path)).map(item => item.path);
run('rustfmt', ['--edition', '2024', '--config', 'skip_children=true', '--check', ...rustFiles]);
run('git', ['diff', '--check']);
const releaseSha256 = sha(fs.readFileSync('dist-portable-windows-0.1.0-20261113-I394/Agent Dock.exe'));
assert.equal(releaseSha256, '4811144430cfdefb39a9af217f3a25579553cb57f6f641c3418c232660860ba0');
assert.equal(fs.readdirSync('dist-portable-windows-0.1.0-20261113-I394/config').length, 0);
const roots = record.nativeRunList.map(item => item.report.root);
const ports = record.nativeRunList.map(item => {
  if (item.root.includes('project-codex-I398-')) {
    const config = fs.readFileSync(item.root + '/native/config.toml', 'utf8');
    const url = config.match(/base_url\s*=\s*"([^"\r\n]+)"/)?.[1]; assert(url); return +new URL(url).port;
  }
  const config = JSON.parse(fs.readFileSync(item.root + '/native/settings.json', 'utf8'));
  return +new URL(config.env.ANTHROPIC_BASE_URL).port;
});
const audit = JSON.parse(run('pwsh', ['-NoProfile', '-Command', `$ErrorActionPreference='Stop'; $rootList=@(${roots.map(root => "'" + root.replaceAll("'", "''") + "'").join(',')}); $processList=@(Get-CimInstance Win32_Process | Where-Object { $process=$_; $process.Name -eq 'tauri_app_lib-93539bb6d483a727.exe' -or ($process.CommandLine -and @($rootList | Where-Object { $process.CommandLine.Contains($_) }).Count -gt 0 -and $process.ProcessId -ne $PID) } | Select-Object ProcessId,Name); $listenerList=@(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.LocalPort -in @(${ports.join(',')}) } | Select-Object LocalAddress,LocalPort,OwningProcess); [ordered]@{processList=$processList;listenerList=$listenerList} | ConvertTo-Json -Depth 4`]));
assert.equal(audit.processList.length, 0); assert.equal(audit.listenerList.length, 0);
const outcome = { increment: 'I398', verifiedAt: new Date().toISOString(), traceability, archives: record.archiveList.length, sourceFiles: record.production.sourceList.length, archiveHashesMatchSources: true, nativeTestBinaryHashMatches: true, scriptSyntax: true, scopedRustFormat: true, gitDiffCheck: true, audit, releaseSha256, releaseConfigEmpty: true, releaseContainsI395ThroughI398: false, goalComplete: false };
fs.writeFileSync(base + '-核对.json', JSON.stringify(outcome, null, 2));
console.log(JSON.stringify(outcome, null, 2));
