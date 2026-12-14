const assert = require('node:assert/strict');
const fs = require('node:fs');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
const prior = JSON.parse(fs.readFileSync('.playwright-mcp/workspace-navigation-I393-final-desktop.json', 'utf8'));
const output = '.playwright-mcp/workspace-navigation-I393-final-restart.json';
const evidence = { realTauri: true, apiReplacement: false, transportResponseDelay: true, cases: [], errors: [] };
const record = (name, details = {}) => { evidence.cases.push({ name, ...details }); fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.log(name); };
let page;
(async () => {
  const browser = await chromium.connectOverCDP('http://127.0.0.1:61393');
  const context = browser.contexts()[0]; page = context.pages()[0]; page.setDefaultTimeout(60000);
  page.on('pageerror', error => evidence.errors.push(String(error)));
  const invoke = (command, args) => page.evaluate(({ command, args }) => window.__TAURI_INTERNALS__.invoke(command, args), { command, args });
  await page.waitForFunction(() => document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'));
  assert.deepEqual(await invoke('session_get', { sessionId: prior.session.sessionId }), prior.session);
  assert.deepEqual(await invoke('session_index_status', { operationId: prior.indexed.request.operationId }), prior.indexed);
  assert.deepEqual(await invoke('project_get', { projectId: prior.project.projectId }), prior.project);
  assert.deepEqual(await invoke('usage_summary', { query: { limit: 200 } }), prior.usage);
  assert.equal((await invoke('provider_list', { query: null, cursor: null, limit: 200 })).items.length, 0);
  record('真实进程重启后，会话30事件、原索引收据、单项目、用量与零Provider均保持');
  await page.getByRole('link', { name: '会话', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'));
  await page.getByText(prior.session.title, { exact: true }).waitFor();
  await page.screenshot({ path: '.playwright-mcp/workspace-navigation-I393-final-desktop-restart.png' });

  // 新文档仅延迟真实 app_initialize 原响应，模拟首次状态尚未交付；不改业务 API。
  await context.addInitScript(() => {
    const fetchOriginal = window.fetch.bind(window);
    const audit = window.bootCloseAudit = { commands: [], held: [] };
    window.fetch = async (...arguments_) => {
      const input = arguments_[0];
      const url = new URL(typeof input === 'string' ? input : input.url, location.href);
      const command = url.hostname === 'ipc.localhost' ? decodeURIComponent(url.pathname.slice(1)) : undefined;
      if (command) audit.commands.push(command);
      const response = await fetchOriginal(...arguments_);
      if (command === 'app_initialize') await new Promise(release => audit.held.push({ status: response.status, release }));
      return response;
    };
  });
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForFunction(() => window.bootCloseAudit?.held.length === 1 && document.querySelector('main[aria-busy="true"]'));
  const initialState = await page.evaluate(() => ({
    connected: document.querySelector('[aria-label="已连接本地数据库"]') !== null,
    refreshing: document.querySelector('button[aria-label="正在刷新实际状态"]') !== null,
    commands: window.bootCloseAudit.commands,
    heldStatus: window.bootCloseAudit.held[0].status,
  }));
  assert.equal(initialState.connected, false); assert.equal(initialState.refreshing, true); assert.equal(initialState.heldStatus, 200);
  await page.screenshot({ path: '.playwright-mcp/workspace-navigation-I393-final-desktop-boot-close.png' });
  const restoreCalls = [];
  page.on('request', request => { if (request.url() === 'http://ipc.localhost/app_prepare_close') restoreCalls.push(request.url()); });
  const closed = page.waitForEvent('close', { timeout: 30000 });
  await invoke('plugin:window|close', { label: 'main' }).catch(error => { if (!error.message.includes('closed')) throw error; });
  await closed;
  assert.equal(restoreCalls.length, 1); assert.deepEqual(evidence.errors, []);
  record('实际首次刷新未连接、原初始化响应尚未交付时，窗口关闭仍先执行一次退出恢复并结束', { initialState, restoreCalls });
  process.exit(0);
})().catch(async error => {
  evidence.failure = String(error);
  if (page) try { evidence.body = await page.locator('body').innerText(); await page.screenshot({ path: '.playwright-mcp/workspace-navigation-I393-final-restart-failure.png' }); } catch {}
  fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.error(error); process.exit(1);
});
