const assert = require('node:assert/strict');
const fs = require('node:fs');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
const output = '.playwright-mcp/workspace-navigation-I393-final-desktop.json';
const evidence = { realTauri: true, apiReplacement: false, databaseSeeded: false, transportResponseDelay: true, cases: [], errors: [] };
const record = (name, details = {}) => { evidence.cases.push({ name, ...details }); fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.log(name); };
let page;
(async () => {
  const browser = await chromium.connectOverCDP('http://127.0.0.1:61393');
  page = browser.contexts()[0].pages()[0]; page.setDefaultTimeout(60000);
  page.on('pageerror', error => evidence.errors.push(String(error)));
  const closeRequestList = [];
  page.on('request', request => { if (request.url() === 'http://ipc.localhost/app_prepare_close') closeRequestList.push({ command: 'app_prepare_close', time: Date.now() }); });
  if (process.argv.includes('--resume')) await page.reload({ waitUntil: 'domcontentloaded' });
  const invoke = (command, args) => page.evaluate(({ command, args }) => window.__TAURI_INTERNALS__.invoke(command, args), { command, args });
  const idle = () => page.waitForFunction(() => document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'));
  const hashIs = hash => page.waitForFunction(hash => location.hash === hash, hash);
  await idle();
  evidence.paths = await invoke('app_initialize');
  const report = await invoke('session_discover_report');
  const source = report.fileList.find(file => file.toolId === 'codex' && file.exists); assert(source);
  await page.getByRole('link', { name: '会话', exact: true }).click(); await hashIs('#/sessions'); await idle();
  const previous = await invoke('session_index_latest', { toolId: 'codex', relativePath: source.filePath });
  if (previous) {
    await page.evaluate(query => { location.hash = '/sessions/index?' + query; }, new URLSearchParams({ toolId: 'codex', filePath: source.filePath, operationId: previous.request.operationId }).toString());
  } else {
    const sourceRow = page.getByText(source.filePath, { exact: true }).locator('..').locator('..');
    await sourceRow.getByRole('button', { name: '索引', exact: true }).click();
    await page.getByRole('checkbox', { name: '确认读取此日志并更新本地索引，连续处理至当前末尾', exact: true }).check();
    await page.getByRole('button', { name: '开始索引', exact: true }).click();
  }
  await page.getByText('本批已提交', { exact: true }).waitFor();
  await page.getByText('无待处理完整批次', { exact: true }).waitFor(); await idle();
  const indexed = await invoke('session_index_latest', { toolId: 'codex', relativePath: source.filePath });
  assert.equal(indexed.status.status, 'completed'); assert.equal(indexed.result.indexedMessageCount, 30);
  const sessionList = await invoke('session_search', { query: { tool: 'codex', limit: 200 } });
  assert.equal(sessionList.items.length, 1);
  const session = await invoke('session_get', { sessionId: sessionList.items[0].sessionId });
  evidence.session = session; evidence.indexed = indexed;
  record('正式数据库中的原生日志30事件及完成收据一致，继续使用首次明确确认的索引', { source, sessionId: session.sessionId, operationId: indexed.request.operationId, reenteredPriorReceipt: Boolean(previous) });

  await page.evaluate(() => {
    const originalFetch = window.fetch.bind(window);
    const audit = window.navigationAudit = { commands: [], held: [], holdCommand: null };
    window.fetch = async (...arguments_) => {
      const url = new URL(typeof arguments_[0] === 'string' ? arguments_[0] : arguments_[0].url, location.href);
      const command = url.hostname === 'ipc.localhost' ? decodeURIComponent(url.pathname.slice(1)) : undefined;
      if (command) audit.commands.push(command);
      const response = await originalFetch(...arguments_);
      if (command && command === audit.holdCommand) {
        // 真实 Rust 响应已返回，只推迟交付原 Response；不改状态、Header、正文或错误。
        await new Promise(release => audit.held.push({ command, status: response.status, release }));
      }
      return response;
    };
  });
  const hold = command => page.evaluate(command => { window.navigationAudit.holdCommand = command; }, command);
  const held = count => page.waitForFunction(count => window.navigationAudit.held.length >= count, count);
  const release = () => page.evaluate(() => { window.navigationAudit.holdCommand = null; window.navigationAudit.held.splice(0).forEach(item => item.release()); });
  const clean = async () => assert.deepEqual(await page.getByRole('alert').allTextContents(), []);

  await page.getByRole('button', { name: '返回会话列表', exact: true }).click();
  await hashIs('#/sessions');
  // 等待新路由表单挂载，避免把旧页面的空闲按钮当作新一轮刷新结束。
  await page.getByRole('button', { name: '查询已索引会话', exact: true }).waitFor();
  await idle();
  for (const [label, hash] of [['Providers', '#/providers'], ['Prompt', '#/prompts'], ['会话', '#/sessions']]) {
    await hold('provider_list');
    await page.getByRole('button', { name: '刷新实际状态', exact: true }).click(); await held(1);
    assert.equal(await page.locator('main').getAttribute('aria-busy'), 'true');
    await page.getByRole('link', { name: label, exact: true }).click(); await hashIs(hash); await held(2);
    await clean(); await release(); await idle(); await clean();
    record('真实刷新响应在途时侧栏可进入' + label + '，释放原响应后仍无旧状态或队列错误');
  }

  await hold('provider_list');
  await page.getByRole('button', { name: '刷新实际状态', exact: true }).click(); await held(1);
  await page.evaluate(() => { location.hash = '/usage'; }); await hashIs('#/usage'); await held(2);
  await release(); await idle(); await clean();
  await hold('provider_list');
  await page.getByRole('button', { name: '刷新实际状态', exact: true }).click(); await held(1);
  await page.goBack(); await hashIs('#/sessions'); await held(2); await release(); await idle();
  record('真实IPC刷新中直接hash和历史后退可用');

  await hold('provider_list');
  await page.evaluate(sessionId => { location.hash = '/sessions/' + sessionId; }, session.sessionId);
  await held(1);
  const viewer = page.getByRole('dialog', { name: session.title, exact: true }); await viewer.waitFor();
  await viewer.getByRole('button', { name: '关闭', exact: true }).click(); await hashIs('#/sessions');
  await held(2); await release(); await idle(); await clean();
  assert.deepEqual(await invoke('session_get', { sessionId: session.sessionId }), session);
  record('真实30事件会话在背景刷新期间关闭返回，原始索引内容保持');

  await page.evaluate(() => { location.hash = '/providers/new'; }); await idle();
  await page.getByLabel('名称', { exact: true }).fill('I393 未保存桌面草稿');
  await page.getByRole('link', { name: '会话', exact: true }).click();
  const draftDialog = page.getByRole('dialog', { name: '丢弃未保存修改', exact: true });
  await draftDialog.waitFor(); await draftDialog.getByRole('button', { name: '取消', exact: true }).click();
  assert.equal(await page.getByLabel('名称', { exact: true }).inputValue(), 'I393 未保存桌面草稿');
  await page.evaluate(() => { location.hash = '/sessions'; });
  const routerDialog = page.getByRole('dialog', { name: '离开当前页面', exact: true });
  await routerDialog.waitFor(); await routerDialog.getByRole('button', { name: '丢弃并离开', exact: true }).click();
  await hashIs('#/sessions'); await idle();
  assert.equal((await invoke('provider_list', { query: null, cursor: null, limit: 200 })).items.length, 0);
  record('桌面侧栏草稿取消保留、hash明确丢弃导航；未生成Provider记录');

  await page.evaluate(() => { location.hash = '/projects/new'; }); await idle();
  await page.getByLabel('项目名称', { exact: false }).fill('I393 真实提交保护');
  await page.getByLabel('目录标识', { exact: false }).fill('projects/i393-native');
  await hold('project_save');
  await page.getByRole('button', { name: '保存快照', exact: true }).click(); await held(1);
  const committed = await invoke('project_list', { request: { limit: 200 } });
  assert.equal(committed.items.length, 1);
  await page.getByRole('link', { name: '会话', exact: true }).click();
  assert.equal(await page.evaluate(() => location.hash), '#/projects/new');
  await page.evaluate(() => { location.hash = '/sessions'; });
  await page.getByText('操作正在执行，请等待结果后离开；当前操作不会被中断。', { exact: true }).waitFor();
  await hashIs('#/projects/new');
  const priorCloseCount = await page.evaluate(() => window.navigationAudit.commands.filter(command => command === 'app_prepare_close').length);
  await invoke('plugin:window|close', { label: 'main' });
  await page.getByText('操作正在提交，请等待结果后关闭。', { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => window.navigationAudit.commands.filter(command => command === 'app_prepare_close').length), priorCloseCount);
  await page.screenshot({ path: '.playwright-mcp/workspace-navigation-I393-final-desktop-submitting.png' });
  await release(); await hashIs('#/projects'); await idle();
  evidence.project = (await invoke('project_list', { request: { limit: 200 } })).items[0];
  assert.equal(evidence.project.name, 'I393 真实提交保护');
  record('真实SQLite已提交、原响应未交付时，侧栏/hash/窗口关闭均仍保护操作；释放后仅生成一个项目');

  assert.deepEqual(await invoke('session_get', { sessionId: session.sessionId }), session);
  evidence.usage = await invoke('usage_summary', { query: { limit: 200 } });
  await hold('provider_list');
  await page.getByRole('button', { name: '刷新实际状态', exact: true }).click(); await held(1);
  await page.getByRole('link', { name: '会话', exact: true }).click(); await hashIs('#/sessions'); await held(2);
  await page.screenshot({ path: '.playwright-mcp/workspace-navigation-I393-final-desktop-refreshing.png' });
  await release(); await idle(); await clean();
  assert.deepEqual(evidence.errors, []);
  evidence.commands = await page.evaluate(() => window.navigationAudit.commands);
  record('真实桌面定向检查无脚本异常；两份截图记录刷新与提交的不同状态');

  await hold('provider_list');
  await page.getByRole('button', { name: '刷新实际状态', exact: true }).click(); await held(1);
  const closePromise = page.waitForEvent('close', { timeout: 30000 });
  await invoke('plugin:window|close', { label: 'main' }).catch(error => { if (!error.message.includes('closed')) throw error; });
  await closePromise;
  assert.equal(closeRequestList.length, 1);
  record('真实窗口在背景刷新响应被暂停时先调用退出恢复再正常退出，保留持久索引与项目', { closeRequestList });
  process.exit(0);
})().catch(async error => {
  evidence.failure = String(error);
  if (page) try { evidence.body = await page.locator('body').innerText(); await page.screenshot({ path: '.playwright-mcp/workspace-navigation-I393-final-desktop-failure.png' }); } catch {}
  fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.error(error); process.exit(1);
});
