const fs = require('node:fs');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const base = 'doc/验证/2026-11-14-项目真实桌面联合发布与路径身份';
const record = JSON.parse(fs.readFileSync(base + '.json', 'utf8'));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const run = (command, args) => {
  const completed = spawnSync(command, args, { encoding: 'utf8', windowsHide: true });
  assert.equal(completed.status, 0, completed.stdout + completed.stderr);
  return completed.stdout;
};
for (const entry of record.archiveList) {
  assert.equal(sha(fs.readFileSync(entry.sourcePath)), entry.sha256, entry.sourcePath);
  assert.equal(sha(fs.readFileSync(entry.archivePath)), entry.sha256, entry.archivePath);
}
const sources = JSON.parse(fs.readFileSync('.playwright-mcp/project-desktop-I399-source-after.json', 'utf8'));
for (const entry of sources.fileRecordList) assert.equal(sha(fs.readFileSync(entry.path)), entry.sha256, entry.path);
assert.equal(sha(fs.readFileSync(record.portable + '/Agent Dock.exe')), record.desktop.executableSha256);
assert.equal(sha(fs.readFileSync('src-tauri/target/release/tauri-app.exe')), record.desktop.executableSha256);
assert.equal(fs.readdirSync(record.portable + '/config').length, 0);
assert.equal(sha(fs.readFileSync(record.regression.testExecutable)), record.regression.testExecutableSha256);
assert.equal(sha(fs.readFileSync('dist-portable-windows-0.1.0-20261113-I394/Agent Dock.exe')), '4811144430cfdefb39a9af217f3a25579553cb57f6f641c3418c232660860ba0');
assert.equal(fs.readdirSync('dist-portable-windows-0.1.0-20261113-I394/config').length, 0);
for (const entry of record.archiveList.filter(entry => /\.(?:mjs|cjs)$/.test(entry.sourcePath))) run(process.execPath, ['--check', entry.sourcePath]);
run('rustfmt', ['--edition', '2024', '--config', 'skip_children=true', '--check', 'src-tauri/src/application/project_projection_service.rs', 'src-tauri/src/repository/project_repository/publication/completion.rs', 'src-tauri/src/tests/project_snapshot/project_projection/publication.rs', 'src-tauri/src/tests/project_snapshot/project_projection/publication/snapshot_identity.rs']);
run('git', ['diff', '--check']);
const traceability = JSON.parse(run(process.execPath, ['.playwright-mcp/session-export-I382-traceability.cjs']));
const ports = [...new Set(record.runList.flatMap(item => {
  const report = JSON.parse(fs.readFileSync(item.root + '/report.json', 'utf8'));
  return [report.debugPort, report.modelPort].filter(Number.isInteger);
}))];
const roots = record.runList.map(item => item.root.replaceAll('/', '\\'));
const processAudit = JSON.parse(run('pwsh', ['-NoProfile', '-Command', `$ErrorActionPreference='Stop'; $fixtureRoots=@(${roots.map(root => "'" + root.replaceAll("'", "''") + "'").join(',')}); $processList=@(Get-CimInstance Win32_Process | Where-Object { $candidate=$_; $candidate.ProcessId -ne $PID -and $candidate.CommandLine -and @($fixtureRoots | Where-Object { $candidate.CommandLine.Contains($_) }).Count -gt 0 } | Select-Object ProcessId,Name); $listeners=@(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.LocalPort -in @(${ports.join(',')}) } | Select-Object LocalAddress,LocalPort,OwningProcess); [ordered]@{processList=$processList;listeners=$listeners}|ConvertTo-Json -Depth 4`]));
assert.equal(processAudit.processList.length, 0);
assert.equal(processAudit.listeners.length, 0);
const checked = { increment: 'I399', checkedAt: new Date().toISOString(), archiveHashesMatch: true, archiveCount: record.archiveList.length, sourceHashesMatch: true, sourceCount: sources.fileRecordList.length, portableBinaryHashMatches: true, portableConfigEmpty: true, historicalI394Unchanged: true, testExecutableHashMatches: true, scriptSyntax: true, scopedRustFormat: true, gitDiffCheck: true, traceability, processAudit, goalComplete: false };
fs.writeFileSync(base + '-核对.json', JSON.stringify(checked, null, 2));
console.log(JSON.stringify(checked, null, 2));
