const fs = require('node:fs');
const assert = require('node:assert/strict');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
(async () => {
  const original = JSON.parse(fs.readFileSync('doc/验证/2026-11-12-原生日志桌面与刷新容量-首次索引.json'));
  console.log('prior keys', Object.keys(original));
  const browser = await chromium.connectOverCDP('http://127.0.0.1:61395');
  console.log('pages', browser.contexts()[0].pages().map(page => page.url()));
  const page = browser.contexts()[0].pages().find(page => page.url().startsWith('http://tauri.localhost'));
  if (!page) throw new Error('Actual Tauri page missing');
  const snapshot = await page.evaluate(async () => {
    const list = await window.__TAURI_INTERNALS__.invoke('session_search', { query: { tool: 'gemini_cli', limit: 200 } });
    const session = await window.__TAURI_INTERNALS__.invoke('session_get', { sessionId: list.items[0].sessionId });
    return session;
  });
  fs.writeFileSync('.playwright-mcp/portable-I394-gemini-inspect.json', JSON.stringify(snapshot, null, 2));
  const before = original.sessions.find(item => item.session.toolId === 'gemini_cli').session;
  const semantic = session => session.messageList.map(({ sequence, messageType, content, metadataJson, createdAt }) => ({ sequence, messageType, content, metadataJson, createdAt }));
  assert.equal(snapshot.messageCount, 21); assert.deepEqual(semantic(snapshot), semantic(before));
  fs.writeFileSync('.playwright-mcp/portable-I394-gemini-count-resolution.json', JSON.stringify({ currentMessageCount: snapshot.messageCount, previousMessageCount: before.messageCount, semanticMessagesEqualPriorI392: true, receiptIsMutationCountNotFinalCardinality: true }, null, 2));
  console.log(JSON.stringify({ before: before.messageList.map(message => ({ sequence: message.sequence, messageType: message.messageType, content: message.content, metadataJson: message.metadataJson })), after: snapshot.messageList.map(message => ({ sequence: message.sequence, messageType: message.messageType, content: message.content, metadataJson: message.metadataJson })) }, null, 2));
  process.exit(0);
})().catch(error => { console.error(error); process.exit(1); });
