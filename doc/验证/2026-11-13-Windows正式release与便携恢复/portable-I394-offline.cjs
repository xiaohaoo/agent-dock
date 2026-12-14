const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { DatabaseSync } = require('node:sqlite');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const phase = process.argv[2] || 'restart';
assert(['restart', 'recovery-restart'].includes(phase));
const original = read('.playwright-mcp/portable-I394-desktop.json');
const launch = read(`.playwright-mcp/portable-I394-${phase}-launch.json`);
const exit = read(`.playwright-mcp/portable-I394-${phase}-exit.json`);
const sourceEvidence = read('.playwright-mcp/session-native-I392-verified-generated.json');
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
assert.equal(exit.processId, launch.processId); assert.equal(exit.exitCode, 0);
let running = false;
try { process.kill(exit.processId, 0); running = true; } catch (error) { if (error.code !== 'ESRCH') throw error; }
assert.equal(running, false);
const database = new DatabaseSync(path.join(launch.root, 'config/config.db'), { readOnly: true });
assert.equal(database.prepare('PRAGMA integrity_check').get().integrity_check, 'ok');
assert.equal(database.prepare('PRAGMA user_version').get().user_version, 10);
// 与既有API边界保持相同的敏感键投影和Serde数值表达，仅用于逐字段比较已索引固定样例。
const redact = value => value && typeof value === 'object' && Object.keys(value).length === 1 && typeof value['$serde_json::private::Number'] === 'string'
  ? Number(value['$serde_json::private::Number']) : Array.isArray(value) ? value.map(redact)
    : value && typeof value === 'object' ? Object.fromEntries(Object.entries(value).map(([key, item]) => [key, /(?:token|api_key|apikey|authorization|password|secret)/i.test(key) ? '<redacted>' : redact(item)])) : value;
const sessionList = original.sessionList.map(session => {
  const messages = database.prepare('SELECT id,session_id,sequence,message_type,content,metadata_json,created_at FROM session_messages WHERE session_id=? ORDER BY sequence').all(session.sessionId);
  const apiMessages = messages.map(message => ({ messageId: message.id, sequence: message.sequence, messageType: message.message_type, content: message.content, metadataJson: redact(JSON.parse(message.metadata_json)), createdAt: message.created_at }));
  assert.deepEqual(apiMessages, session.messageList); assert.equal(messages.length, session.messageCount);
  return { sessionId: session.sessionId, toolId: session.toolId, messageCount: messages.length, rawRowsSha256: sha(JSON.stringify(messages)) };
});
assert.equal(database.prepare('SELECT COUNT(*) AS count FROM sessions').get().count, 3);
assert.equal(database.prepare('SELECT COUNT(*) AS count FROM session_messages').get().count, 60);
const provider = database.prepare('SELECT id,name,name_zh,base_url,protocol,auth_type,revision FROM providers').get();
assert.equal(provider.id, original.keepProvider.providerId); assert.equal(provider.name, original.keepProvider.name);
assert.equal(provider.revision, original.keepProvider.revision); assert.equal(provider.auth_type, 'none');
assert.equal(database.prepare('SELECT COUNT(*) AS count FROM provider_credentials').get().count, 0);
assert.equal(database.prepare('SELECT COUNT(*) AS count FROM pending_operations').get().count, 0);
const project = database.prepare('SELECT id,name,directory,revision FROM projects').get();
assert.deepEqual({ ...project }, { id: original.project.projectId, name: original.project.name, directory: original.project.directoryId, revision: original.project.revision });
for (const indexed of original.indexList) assert.equal(database.prepare('SELECT status FROM operations WHERE operation_id=?').get(indexed.request.operationId).status, 'completed');
const usage = database.prepare('SELECT COUNT(*) AS count,SUM(input_tokens) AS input_tokens,SUM(output_tokens) AS output_tokens,SUM(cache_read_tokens) AS cache_read_tokens FROM request_logs').get();
assert.deepEqual({ ...usage }, { count: 6, input_tokens: 30, output_tokens: 18, cache_read_tokens: 16 });
const sourceHashes = [...sourceEvidence.sourceList, ...sourceEvidence.rejectedCodexRun.sourceList].map(source => {
  const hash = sha(fs.readFileSync(source.sourcePath)); assert.equal(hash, source.sha256); return { path: source.sourcePath, sha256: hash };
});
assert.equal(sourceHashes.length, 4);
database.close();
const packageRoot = 'dist-portable-windows-0.1.0-20261113-I394';
const manifest = read(path.join(packageRoot, 'release-manifest.json'));
assert.deepEqual(fs.readdirSync(path.join(packageRoot, 'config')), []);
assert.equal(sha(fs.readFileSync(path.join(packageRoot, 'Agent Dock.exe'))), manifest.executableSha256);
assert.equal(manifest.executableSha256, launch.executableSha256);
let recovery = null;
if (phase === 'recovery-restart') {
  const setup = read('.playwright-mcp/portable-I394-recovery-setup.json');
  assert.equal(sha(fs.readFileSync(setup.source)), setup.candidateSha256);
  assert.equal(sha(fs.readFileSync(setup.candidate)), setup.candidateSha256);
  assert.equal(fs.existsSync(path.join(launch.root, 'config/recovery/database-recovery.json')), false);
  const quarantineRoot = path.join(launch.root, 'config/recovery/quarantine');
  // 产品按恢复操作UUID隔离原库；核对实际文件，不以空顶层枚举替代保留性验证。
  const operationDirectories = fs.readdirSync(quarantineRoot, { withFileTypes: true });
  assert.equal(operationDirectories.length, 1);
  const operationDirectory = operationDirectories[0];
  assert(operationDirectory.isDirectory());
  assert.match(operationDirectory.name, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  const quarantinedPrimary = path.join(quarantineRoot, operationDirectory.name, 'config.db');
  assert(fs.lstatSync(quarantinedPrimary).isFile());
  const quarantinedSha256 = sha(fs.readFileSync(quarantinedPrimary));
  assert.equal(quarantinedSha256, setup.corruptPrimarySha256);
  recovery = { realProductBackupSha256: setup.candidateSha256, sourceAndCandidateHashesKept: true, originalCorruptPrimaryQuarantined: true, quarantinedPrimary, quarantinedSha256, recoveryOperationId: operationDirectory.name, recoveryIntentCompleted: true };
}
const record = { phase, programExitedZero: true, readOnly: true, integrity: 'ok', schema: 10, sessionList, provider: { ...provider }, project: { ...project }, usage: { ...usage }, providerCredentials: 0, pendingOperations: 0, originalIndexReceiptsKept: true, sourceHashes, cleanReleaseConfigStillEmpty: true, releaseExecutableSha256: manifest.executableSha256, recovery };
fs.writeFileSync(`.playwright-mcp/portable-I394-${phase}-offline.json`, JSON.stringify(record, null, 2));
console.log(JSON.stringify(record, null, 2));
