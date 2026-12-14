const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const base = 'doc/验证/2026-11-13-Windows正式release与便携恢复';
assert(!fs.existsSync(`${base}.json`));
fs.mkdirSync(base, { recursive: false });
const generated = read('.playwright-mcp/session-native-I392-verified-generated.json');
const sources = fs.readdirSync('.playwright-mcp').filter(name => name.startsWith('portable-I394-') && fs.statSync(path.join('.playwright-mcp', name)).isFile()).map(name => ({ source: path.join('.playwright-mcp', name), name }));
const productionFiles = ['scripts/prepare-portable.mjs', 'scripts/prepare-portable.ps1', 'scripts/prepare-portable.sh', 'scripts/prepare-portable.test.mjs', 'package.json', 'package-lock.json', 'src-tauri/Cargo.toml', 'src-tauri/tauri.conf.json', 'src-tauri/capabilities/default.json', 'src-tauri/src/commands/app.rs', 'src-tauri/src/commands/backup.rs', 'src-tauri/src/application/backup_service.rs', 'src-tauri/src/platform/database_recovery.rs', 'src-tauri/src/platform/mod.rs', 'src-tauri/src/repository/database.rs', 'src-tauri/src/repository/backup_repository.rs', 'src/api.ts', 'src/components/agent-dock-workspace.tsx'];
for (const source of productionFiles) sources.push({ source, name: `source__${source.replaceAll('/', '__')}` });
for (const source of ['.playwright-mcp/session-native-I392-verified-generated.json', '.playwright-mcp/session-export-I382-traceability.cjs', 'doc/验证/2026-11-12-原生日志桌面与刷新容量-首次索引.json']) sources.push({ source, name: path.basename(source) });
for (const [index, source] of [...generated.sourceList, ...generated.rejectedCodexRun.sourceList].entries()) {
  assert.equal(sha(fs.readFileSync(source.sourcePath)), source.sha256);
  sources.push({ source: source.sourcePath, name: `native-source-${index + 1}__${path.basename(source.sourcePath)}` });
}
for (const file of ['README.txt', 'release-manifest.json']) sources.push({ source: path.join('dist-portable-windows-0.1.0-20261113-I394', file), name: `release__${file}` });
const archiveList = sources.map(source => {
  const bytes = fs.readFileSync(source.source);
  const target = path.join(base, source.name);
  fs.writeFileSync(target, bytes, { flag: 'wx' });
  assert.equal(sha(fs.readFileSync(target)), sha(bytes));
  return { sourcePath: source.source.replaceAll('\\', '/'), archivePath: target.replaceAll('\\', '/'), bytes: bytes.length, sha256: sha(bytes) };
});
const verified = read('.playwright-mcp/portable-I394-verified.json');
const record = {
  increment: 'I394', date: '2026-11-13', requirements: ['P1', 'P5', 'P8', 'P14', 'R10', 'U1', 'S1', 'T1', 'T5', 'T13', 'T15'],
  design: 'doc/实现方案.md §4.4 I394; §13.2/13.3; §22.13', productionChanges: false, all77WholeRequirementStatusesUnchanged: true,
  scope: { platform: 'Windows', officialRelease: true, realTauri: true, nativeWebView: 'WebView2', apiReplacement: false, responseDelay: false, sessionIndexSeeded: false, realAccount: false, managedCredentials: false, realActiveRouterTakeover: false, crossDeviceCloud: false, macLinuxVerified: false, signed: false, installer: false, nativeLogUpstream: 'I392 synthetic loopback', nativeVersions: ['Claude Code 2.1.220', 'Codex 0.162.1', 'Gemini CLI 0.64.0'] },
  build: read('.playwright-mcp/portable-I394-release-build.json'), artifact: read('.playwright-mcp/portable-I394-artifact.json'),
  validation: verified, packagingRegression: { pass: 9, fail: 0, milliseconds: 422.1655 },
  desktop: read('.playwright-mcp/portable-I394-desktop.json'), restart: read('.playwright-mcp/portable-I394-restart.json'), recovery: read('.playwright-mcp/portable-I394-recovery.json'), recoveryRestart: read('.playwright-mcp/portable-I394-recovery-restart.json'),
  restartOffline: read('.playwright-mcp/portable-I394-restart-offline.json'), recoveryOffline: read('.playwright-mcp/portable-I394-recovery-restart-offline.json'),
  failures: [
    { case: 'Provider post-save route expectation', artifacts: ['portable-I394-provider-route-failure.json', 'portable-I394-provider-route-failure.png'], resolution: 'harness follows actual detail route; resumed same DB and reused existing Provider' },
    { case: 'Gemini mutation count confused with final cardinality', artifacts: ['portable-I394-gemini-count-failure.json', 'portable-I394-gemini-count-failure.png', 'portable-I394-gemini-count-resolution.json', 'portable-I394-gemini-comparison.log'], resolution: '23 mutations and 21 final events recorded separately; original receipts retained' },
    { case: 'Inspection attached downloads CDP page', originalStackArchived: false, successArtifact: 'portable-I394-gemini-comparison.log', resolution: 'select tauri.localhost page after download' },
    { case: 'Short recovery profile audit raced UI close', artifact: 'portable-I394-recovery-profile-failure.json', originalAuditRemainsFailed: true, resolution: 'audit sequentially before UI close in subsequent recovery-restart process; that later process alone passes' },
    { case: 'Offline quarantine assertion only enumerated parent directory', artifacts: ['portable-I394-offline-before.cjs', 'portable-I394-quarantine-failure.log', 'portable-I394-quarantine-failure.json'], resolution: 'assert unique operation UUID-v4 subdirectory and exact original config.db hash; no product changes' },
    { case: 'Documentation generator backtick syntax', artifacts: ['portable-I394-document-before.txt', 'portable-I394-document-failure.log', 'portable-I394-document-failure.json'], resolution: 'parse-time failure changed no docs; corrected generator syntax' },
  ],
  status: { verified: 'Only documented Windows release/portable/24 accumulated desktop checks/9 packaging checks/readonly consistency sub-scope', implementedUnverified: 'Existing implementations beyond this exact platform/sample, including Linux cache, real-account and keychain combinations, retain prior per-item status', incomplete: 'Full three-platform delivery and all remaining requirement combinations', pendingDecision: 'Existing §20.2 decisions including Messages inbound cross-protocol streaming initial usage remain gated', firstRunAllPassed: false, goalComplete: false },
  archiveList,
};
fs.writeFileSync(`${base}.json`, JSON.stringify(record, null, 2));
const check = { increment: 'I394', traceability: verified.traceability, sourceFilesVerified: verified.sourceFiles, sourceFingerprint: verified.sourceFingerprint, sourceScopeExcludesUnlistedAssets: true, archiveFilesVerified: archiveList.length, archiveBytes: archiveList.reduce((sum, file) => sum + file.bytes, 0), officialReleaseSha256: verified.releaseSha256, releaseCleanConfigEmpty: true, desktopChecks: verified.caseList.map(item => ({ phase: item.phase, count: item.count })), packagingTests: 9, actualCacheAuditsPassed: 3, firstRecoveryCacheAuditRemainsFailed: true, nodeScriptSyntaxChecked: verified.finalAudit.nodeScriptList.length, powerShellScriptSyntaxChecked: verified.finalAudit.powerShellScriptList.length, ownAppProcessesRemaining: 0, ownListeningPortsRemaining: 0, gitDiffCheck: true, readOnlyRecoveryVerified: true, originalBadDatabaseHashKept: true, all77WholeRequirementStatusesUnchanged: true, goalStillIncomplete: true };
fs.writeFileSync(`${base}-核对.json`, JSON.stringify(check, null, 2));
console.log(JSON.stringify(check, null, 2));
