const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { DatabaseSync } = require('node:sqlite');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const launch = read('.playwright-mcp/workspace-navigation-I393-final-restart-launch.json');
const exit = read('.playwright-mcp/workspace-navigation-I393-final-restart-exit.json');
const original = read('.playwright-mcp/workspace-navigation-I393-final-desktop.json');
const sourceEvidence = read('.playwright-mcp/session-native-I392-verified-generated.json');
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
assert.equal(exit.processId, launch.processId); assert.equal(exit.exitCode, 0);
let running = false;
try { process.kill(launch.processId, 0); running = true; } catch (error) { if (error.code !== 'ESRCH') throw error; }
assert.equal(running, false, 'Read-only offline checks require the actual program to have exited');
const database = new DatabaseSync(path.join(launch.root, 'config/config.db'), { readOnly: true });
assert.equal(database.prepare('PRAGMA integrity_check').get().integrity_check, 'ok');
assert.equal(database.prepare('PRAGMA user_version').get().user_version, 10);
const messages = database.prepare('SELECT id,session_id,sequence,message_type,content,metadata_json,created_at FROM session_messages ORDER BY session_id,sequence').all();
assert.equal(messages.length, 30);
const redact = value => value && typeof value === 'object' && Object.keys(value).length === 1 && typeof value['$serde_json::private::Number'] === 'string'
  ? Number(value['$serde_json::private::Number']) : Array.isArray(value) ? value.map(redact)
    : value && typeof value === 'object' ? Object.fromEntries(Object.entries(value).map(([key, item]) => [key, /(?:token|api_key|apikey|authorization|password|secret)/i.test(key) ? '<redacted>' : redact(item)])) : value;
const apiMessages = messages.map(message => ({ messageId: message.id, sequence: message.sequence, messageType: message.message_type, content: message.content, metadataJson: redact(JSON.parse(message.metadata_json)), createdAt: message.created_at }));
assert.deepEqual(apiMessages, original.session.messageList);
const sessions = database.prepare('SELECT id,tool_id,source_session_id,title,input_tokens,output_tokens FROM sessions ORDER BY id').all();
assert.equal(sessions.length, 1); assert.equal(sessions[0].id, original.session.sessionId);
const projects = database.prepare('SELECT id,name,directory,revision FROM projects ORDER BY id').all();
assert.deepEqual(projects.map(row => ({ ...row })), [{ id: original.project.projectId, name: original.project.name, directory: original.project.directoryId, revision: original.project.revision }]);
const receipts = database.prepare('SELECT operation_id,status FROM operations WHERE operation_id=?').all(original.indexed.request.operationId);
assert.deepEqual(receipts.map(row => ({ ...row })), [{ operation_id: original.indexed.request.operationId, status: 'completed' }]);
const credentials = database.prepare('SELECT COUNT(*) AS count FROM provider_credentials').get().count;
const providers = database.prepare('SELECT COUNT(*) AS count FROM providers').get().count;
assert.equal(credentials, 0); assert.equal(providers, 0);
const usage = database.prepare('SELECT COUNT(*) AS count,SUM(input_tokens) AS input_tokens,SUM(output_tokens) AS output_tokens,SUM(cache_read_tokens) AS cache_read_tokens FROM request_logs').get();
assert.equal(usage.count, 2); assert.equal(usage.input_tokens, 12); assert.equal(usage.output_tokens, 6); assert.equal(usage.cache_read_tokens, 8);
const pending = database.prepare('SELECT COUNT(*) AS count FROM pending_operations').get().count; assert.equal(pending, 0);
const sourceHashes = [...sourceEvidence.sourceList, ...sourceEvidence.rejectedCodexRun.sourceList].map(source => {
  const current = sha(fs.readFileSync(source.sourcePath)); assert.equal(current, source.sha256);
  return { path: source.sourcePath, sha256: current, bytes: source.bytes };
});
assert.equal(sha(fs.readFileSync(path.join(launch.root, 'Agent Dock.exe'))), launch.executableSha256);
assert.equal(sha(fs.readFileSync('src/components/agent-dock-workspace.tsx')), launch.workspaceSha256);
database.close();
const outcome = { programExited: true, readOnly: true, sqliteIntegrity: 'ok', schemaVersion: 10, sessionCount: sessions.length, messageCount: messages.length, messageRowsSha256: sha(JSON.stringify(messages)), projectCount: projects.length, originalIndexReceiptKept: true, providers, credentials, pending, usage: { ...usage }, sourceHashes, nativeExecutableSha256: launch.executableSha256, workspaceSha256: launch.workspaceSha256 };
fs.writeFileSync('.playwright-mcp/workspace-navigation-I393-final-offline.json', JSON.stringify(outcome, null, 2));
console.log(JSON.stringify(outcome, null, 2));
