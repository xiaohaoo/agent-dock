const fs = require('node:fs');
const assert = require('node:assert/strict');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
const phase = process.argv[2] || 'recovery';
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const original = read('.playwright-mcp/portable-I394-desktop.json');
const setup = read('.playwright-mcp/portable-I394-recovery-setup.json');
const output = `.playwright-mcp/portable-I394-${phase}.json`;
const evidence = { phase, officialRelease: true, realProductBackup: true, apiReplacement: false, cases: [], errors: [] };
const record = (name, details = {}) => { evidence.cases.push({ name, ...details }); fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.log(name); };
let page;
(async () => {
  const browser = await chromium.connectOverCDP('http://127.0.0.1:61396');
  page = browser.contexts()[0].pages()[0]; page.setDefaultTimeout(60000);
  page.on('pageerror', error => evidence.errors.push(String(error)));
  const invoke = (command, args) => page.evaluate(({ command, args }) => window.__TAURI_INTERNALS__.invoke(command, args), { command, args });
  const responses = [];
  page.on('response', async response => { if (response.url() === 'http://ipc.localhost/app_prepare_close') responses.push({ status: response.status(), body: await response.text() }); });
  if (phase === 'recovery') {
    await page.getByRole('heading', { name: '数据库恢复', exact: true }).waitFor();
    const candidates = await invoke('backup_recovery_candidates');
    assert.equal(candidates.length, 1); assert.equal(candidates[0].status, 'valid');
    assert.equal(candidates[0].contentHash, setup.candidateSha256);
    record('真实坏主库启动后，正式release创建的原数据库恢复点独立校验为有效候选', { candidates });
    await page.getByRole('button', { name: '恢复并重启', exact: true }).click();
    await page.getByRole('dialog', { name: '恢复数据库', exact: true }).getByRole('button', { name: '确认', exact: true }).click();
    await page.getByText('恢复文件已发布。请完全退出并重新启动 Agent Dock 后继续使用。', { exact: true }).waitFor();
    await page.screenshot({ path: '.playwright-mcp/portable-I394-release-recovery.png' });
    record('真实UI明确确认后发布恢复点，保留损坏原库并要求完整重启');
  } else {
    assert.equal(phase, 'recovery-restart');
    await page.waitForFunction(() => document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'));
    assert.deepEqual(await invoke('settings_get'), original.settings);
    const providers = await invoke('provider_list', { query: null, cursor: null, limit: 200 });
    assert.deepEqual(providers.items, [original.keepProvider]);
    assert.deepEqual(await invoke('project_get', { projectId: original.project.projectId }), original.project);
    for (const session of original.sessionList) assert.deepEqual(await invoke('session_get', { sessionId: session.sessionId }), session);
    assert.deepEqual(await invoke('usage_summary', { query: { limit: 200 } }), original.usage);
    record('正式release从真实恢复点重启，设置/Provider/项目/三会话60事件/6请求用量逐字段保持');
  }
  const closed = page.waitForEvent('close', { timeout: 30000 });
  await invoke('plugin:window|close', { label: 'main' }).catch(error => { if (!String(error).includes('closed')) throw error; });
  await closed; assert.equal(responses.length, 1); assert.equal(responses[0].status, 200);
  if (phase === 'recovery') assert.equal(responses[0].body, 'null');
  else assert.equal(JSON.parse(responses[0].body).listening, false);
  assert.deepEqual(evidence.errors, []);
  record('正常关闭先一次真实退出准备，按是否存在运行时返回明确结果', { responses });
  process.exit(0);
})().catch(async error => {
  evidence.failure = String(error);
  if (page) try { evidence.body = await page.locator('body').innerText(); await page.screenshot({ path: `.playwright-mcp/portable-I394-${phase}-failure.png` }); } catch {}
  fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.error(error); process.exit(1);
});
