const assert = require('node:assert/strict');
const fs = require('node:fs');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
const scenario = process.argv[2] || 'before';
const output = `.playwright-mcp/workspace-navigation-I393-recovery-${scenario}.json`;
const evidence = { scenario, realTauri: true, apiReplacement: false, databaseCorruptedOnlyInNewFixture: true, cases: [], errors: [] };
let page;
const record = (name, details = {}) => { evidence.cases.push({ name, ...details }); fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.log(name); };
(async () => {
  const browser = await chromium.connectOverCDP('http://127.0.0.1:61394');
  page = browser.contexts()[0].pages()[0]; page.setDefaultTimeout(60000);
  page.on('pageerror', error => evidence.errors.push(String(error)));
  const invoke = (command, args) => page.evaluate(({ command, args }) => window.__TAURI_INTERNALS__.invoke(command, args), { command, args });
  const closeResponses = [];
  page.on('response', async response => {
    if (response.url() === 'http://ipc.localhost/app_prepare_close') closeResponses.push({ status: response.status(), body: await response.text() });
  });
  if (scenario !== 'restart') {
    await page.getByRole('heading', { name: '数据库恢复', exact: true }).waitFor();
    const initializationError = await invoke('app_initialize').then(() => { throw new Error('Corrupt primary must fail initialize'); }, error => error);
    const candidates = await invoke('backup_recovery_candidates');
    assert.equal(candidates.length, 1);
    if (scenario === 'final') assert.equal(candidates[0].status, 'valid');
    record('真实损坏主库初始化失败，独立恢复点状态明确', { initializationError, candidates });
    if (scenario === 'final') {
      await page.getByRole('button', { name: '恢复并重启', exact: true }).click();
      const confirm = page.getByRole('dialog');
      await confirm.getByRole('button', { name: '确认', exact: true }).click();
      await page.getByText('恢复文件已发布。请完全退出并重新启动 Agent Dock 后继续使用。', { exact: true }).waitFor();
      record('真实恢复操作发布候选并提示完整退出重启，当前失败上下文不被伪装为已连接');
    }
  } else {
    await page.waitForFunction(() => document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'));
    const initialized = await invoke('app_initialize');
    const projects = await invoke('project_list', { request: { query: null, cursor: null, projectId: null, limit: 200 } });
    const sessions = await invoke('session_search', { query: { limit: 200 } });
    assert.equal(projects.items.length, 1); assert.equal(sessions.items.length, 1);
    record('真实恢复后新进程打开主库，项目和30事件会话保留', { initialized, projects, sessions });
  }
  const startedAt = Date.now();
  const closed = page.waitForEvent('close', { timeout: 60000 });
  await invoke('plugin:window|close', { label: 'main' });
  if (scenario === 'before') {
    const failure = page.getByRole('dialog', { name: '退出前恢复失败', exact: true });
    await failure.waitFor();
    assert(await failure.getByRole('button', { name: /等待 .* 秒/ }).isDisabled());
    await page.screenshot({ path: '.playwright-mcp/workspace-navigation-I393-recovery-before.png' });
    record('修正前复现：无运行时仍返回主库错误，正常关闭误入30秒强制退出等待', { closeResponses });
    await failure.getByRole('button', { name: '强制退出', exact: true }).click();
  }
  await closed;
  assert.equal(closeResponses.length, 1);
  if (scenario === 'final') {
    assert.equal(closeResponses[0].status, 200); assert.equal(closeResponses[0].body, 'null');
  } else if (scenario === 'restart') {
    assert.equal(closeResponses[0].status, 200); assert.equal(JSON.parse(closeResponses[0].body).listening, false);
  }
  assert.deepEqual(evidence.errors, []);
  record(scenario === 'before' ? '修正前隔离进程经明确强制退出结束' : '修正后正常关闭，未进入恢复失败对话框', { closeResponses, closeElapsedMs: Date.now() - startedAt });
  process.exit(0);
})().catch(async error => {
  evidence.failure = String(error);
  if (page) try { evidence.body = await page.locator('body').innerText(); await page.screenshot({ path: `.playwright-mcp/workspace-navigation-I393-recovery-${scenario}-failure.png` }); } catch {}
  fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.error(error); process.exit(1);
});
