const fs = require('node:fs');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const base = 'doc/验证/2026-11-13-项目Skills中文文件名发布与恢复';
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
  assert.equal(output.status, 0, output.stdout + output.stderr);
  return output.stdout;
};
const traceability = JSON.parse(run(process.execPath, ['.playwright-mcp/session-export-I382-traceability.cjs']));
for (const script of record.archiveList.filter(entry => entry.sourcePath.endsWith('.cjs'))) run(process.execPath, ['--check', script.sourcePath]);
run('pwsh', ['-NoProfile', '-Command', "$ErrorActionPreference='Stop'; Get-ChildItem -LiteralPath .playwright-mcp -Filter project-skill-filenames-I396-*.ps1 | ForEach-Object { $syntaxErrors=$null; [System.Management.Automation.Language.Parser]::ParseFile($_.FullName,[ref]$null,[ref]$syntaxErrors) | Out-Null; if ($syntaxErrors.Count) { throw ($syntaxErrors | Out-String) } }"]);
const changedSources = [
  'src-tauri/src/domain/project.rs', 'src-tauri/src/platform/lock.rs',
  'src-tauri/src/tests/target_lock.rs', 'src-tauri/src/tests/restore_point.rs',
  'src-tauri/src/tests/project_snapshot/project_projection/skills/unicode_directories.rs',
  'src-tauri/src/tests/project_snapshot/project_projection/skills/unicode_directories/filenames.rs',
];
run('rustfmt', ['--edition', '2024', '--config', 'skip_children=true', '--check', ...changedSources]);
run('git', ['diff', '--check']);
const releaseFile = 'dist-portable-windows-0.1.0-20261113-I394/Agent Dock.exe';
const releaseSha256 = sha(fs.readFileSync(releaseFile));
assert.equal(releaseSha256, '4811144430cfdefb39a9af217f3a25579553cb57f6f641c3418c232660860ba0');
assert.equal(fs.readdirSync('dist-portable-windows-0.1.0-20261113-I394/config').length, 0);
const ownedProcesses = JSON.parse(run('pwsh', ['-NoProfile', '-Command', "ConvertTo-Json -InputObject @((Get-CimInstance Win32_Process | Where-Object { $_.ProcessId -in @(88892,37476,75360) -or $_.Name -eq 'tauri_app_lib-93539bb6d483a727.exe' }) | Select-Object ProcessId,Name)"]));
assert.equal(ownedProcesses.length, 0);
const outcome = { increment: 'I396', verifiedAt: new Date().toISOString(), traceability, archives: record.archiveList.length, sourceFiles: record.production.sourceList.length, archiveHashesMatchSources: true, scriptSyntax: true, scopedRustFormat: true, gitDiffCheck: true, ownedProcesses, releaseSha256, releaseConfigEmpty: true, releaseContainsI395I396: false, goalComplete: false };
fs.writeFileSync(base + '-核对.json', JSON.stringify(outcome, null, 2));
console.log(JSON.stringify(outcome, null, 2));
