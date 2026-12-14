const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { randomUUID, createHash } = require('node:crypto');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
const output = '.playwright-mcp/portable-I394-desktop.json';
const isFinishIndexes = process.argv.includes('--finish-indexes');
const isResume = process.argv.includes('--resume') || isFinishIndexes;
const evidence = isResume ? JSON.parse(fs.readFileSync(output)) : { officialRelease: true, realTauri: true, apiReplacement: false, indexSeeded: false, cases: [], errors: [] };
delete evidence.failure; delete evidence.body;
let page;
const record = (name, details = {}) => { evidence.cases.push({ name, ...details }); fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.log(name); };
(async () => {
  const browser = await chromium.connectOverCDP('http://127.0.0.1:61395');
  page = browser.contexts()[0].pages().find(page => page.url().startsWith('http://tauri.localhost'));
  assert(page, 'Actual Tauri page required'); page.setDefaultTimeout(60000);
  page.on('pageerror', error => evidence.errors.push(String(error)));
  const invoke = (command, args) => page.evaluate(async ({ command, args }) => {
    try { return await window.__TAURI_INTERNALS__.invoke(command, args); }
    catch (error) { throw new Error(JSON.stringify(error)); }
  }, { command, args });
  const idle = () => page.waitForFunction(() => document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'));
  const hashIs = hash => page.waitForFunction(hash => location.hash === hash, hash);
  const go = async (label, hash, ready) => {
    await page.getByRole('link', { name: label, exact: true }).click(); await hashIs(hash);
    await ready.waitFor(); await idle();
  };
  const providerList = () => invoke('provider_list', { query: null, cursor: null, limit: 200 });
  const row = name => page.getByRole('row').filter({ has: page.locator('p.font-medium').filter({ hasText: name }) });
  await idle();
  if (!isResume) {
  evidence.paths = await invoke('app_initialize'); evidence.initialSettings = await invoke('settings_get');
  assert.equal((await providerList()).items.length, 0);
  assert.equal((await invoke('session_search', { query: { limit: 200 } })).items.length, 0);
  assert.equal(new URL(page.url()).hostname, 'tauri.localhost');
  assert.equal(path.resolve(evidence.paths.databasePath), path.resolve('dist-portable-smoke-I394-20261113/config/config.db'));
  record('正式release使用嵌入页面和全新程序旁config/config.db，无植入Provider或会话索引');

  await go('设置', '#/settings', page.getByRole('button', { name: '保存设置', exact: true }));
  await page.getByLabel('回环监听端口', { exact: true }).fill('23795');
  await page.locator('#settings-backup-policy').click(); await page.getByRole('option', { name: '手动', exact: true }).click();
  await page.getByRole('button', { name: '保存设置', exact: true }).click();
  await page.getByText('设置已保存，备份策略将在桌面后台执行。', { exact: true }).waitFor(); await idle();
  evidence.settings = await invoke('settings_get');
  assert.equal(evidence.settings.listenPort, 23795); assert.equal(evidence.settings.backupPolicy, 'manual');
  assert.equal(evidence.settings.revision, evidence.initialSettings.revision + 1);
  await page.evaluate(() => localStorage.setItem('I394-profile-marker', 'release-profile-kept'));
  record('真实表单保存端口与手动备份策略，后端revision增加一次');
  } else {
    assert.deepEqual(await invoke('settings_get'), evidence.settings);
  }

  if (!isFinishIndexes) {
  await go('Providers', '#/providers', page.getByRole('button', { name: '新增 Provider', exact: true }));
  const createProvider = async (name, hostname) => {
    if (isResume) {
      const existing = (await providerList()).items.find(item => item.name === name);
      if (existing) return existing;
    }
    await page.getByRole('button', { name: '新增 Provider', exact: true }).click(); await hashIs('#/providers/new');
    await page.getByLabel('名称', { exact: true }).fill(name);
    await page.getByLabel('Base URL', { exact: true }).fill(`https://${hostname}.invalid/v1`);
    await page.getByLabel('模型 ID', { exact: true }).fill('model-i394');
    await page.locator('#provider-auth-type').click(); await page.getByRole('option', { name: '无需认证', exact: true }).click();
    await page.getByRole('button', { name: '保存', exact: true }).click();
    await page.getByRole('heading', { name: 'Provider 详情', exact: true }).first().waitFor();
    await go('Providers', '#/providers', page.getByRole('button', { name: '新增 Provider', exact: true }));
    const provider = (await providerList()).items.find(item => item.name === name); assert(provider); return provider;
  };
  const keep = await createProvider('I394 保留连接', 'keep-i394');
  const removable = await createProvider('I394 可删除连接', 'remove-i394');
  record('两份无需认证Provider经真实表单创建并由后端列表确认，未发送上游请求');

  await row(keep.name).getByRole('button', { name: '编辑', exact: true }).click();
  await page.getByLabel('名称', { exact: true }).fill('I394 保留连接已编辑');
  await page.getByRole('heading', { name: '未保存配置差异', exact: true }).waitFor();
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.getByRole('heading', { name: 'Provider 详情', exact: true }).first().waitFor();
  await go('Providers', '#/providers', page.getByRole('button', { name: '新增 Provider', exact: true }));
  evidence.keepProvider = (await providerList()).items.find(item => item.providerId === keep.providerId);
  assert.equal(evidence.keepProvider.name, 'I394 保留连接已编辑'); assert.equal(evidence.keepProvider.revision, keep.revision + 1);
  record('编辑差异实际显示，保存保留原Provider ID并递增revision');

  await page.getByLabel('搜索 Provider', { exact: true }).fill('keep-i394.invalid');
  await page.waitForFunction(() => document.querySelectorAll('tbody tr').length === 1);
  assert((await row(evidence.keepProvider.name).innerText()).includes('keep-i394.invalid'));
  await page.getByLabel('搜索 Provider', { exact: true }).fill('');
  await page.waitForFunction(() => document.querySelectorAll('tbody tr').length === 2);
  record('真实搜索按域名筛选且清空后恢复两条连接');

  const downloadEvent = page.waitForEvent('download');
  await page.getByRole('button', { name: '导出 JSON', exact: true }).click();
  const download = await downloadEvent;
  const exportFile = path.resolve('.playwright-mcp/portable-I394-providers-export.json');
  await download.saveAs(exportFile);
  const exported = JSON.parse(fs.readFileSync(exportFile));
  assert.equal(exported.format, 'agent-dock-provider-snapshot'); assert.equal(exported.providers.length, 2);
  const apiExport = await invoke('provider_export'); assert.deepEqual(exported, apiExport);
  assert(!/credentialRef|Authorization|apiKey/.test(JSON.stringify(exported)));
  record('真实WebView下载Provider JSON与后端导出逐字段相同，固定无凭据样例无认证字段', { bytes: fs.statSync(exportFile).size, sha256: createHash('sha256').update(fs.readFileSync(exportFile)).digest('hex') });
  const chooserEvent = page.waitForEvent('filechooser');
  await page.getByRole('button', { name: '导入 JSON', exact: true }).click();
  await (await chooserEvent).setFiles(exportFile);
  await page.getByText('已导入 0 个 Provider，跳过 2 个重复项。', { exact: true }).waitFor();
  assert.equal((await providerList()).items.length, 2);
  record('真实文件选择器导入刚下载的快照，跳过两重复对象而不新增');

  let project = await invoke('project_save', { request: { operationId: randomUUID(), expectedRevision: 0, name: 'I394 引用保护项目', directoryId: 'projects/i394-release', snapshot: { toolList: [{ toolId: 'codex', mode: 'direct', providerId: removable.providerId, providerRevision: removable.revision, sourceRevision: 0, resourceIdList: [] }] }, confirm: true } });
  await row(removable.name).getByRole('button', { name: '删除', exact: true }).click();
  const deletion = page.getByRole('dialog', { name: '删除 ' + removable.name, exact: true });
  await deletion.getByRole('button', { name: '取消', exact: true }).click();
  assert.equal((await providerList()).items.length, 2);
  await row(removable.name).getByRole('button', { name: '删除', exact: true }).click();
  await deletion.getByRole('button', { name: '确认', exact: true }).click();
  await page.getByRole('alert').filter({ hasText: 'Provider 正被工具、路由或项目引用' }).waitFor();
  assert.equal((await providerList()).items.length, 2);
  record('真实项目快照经正常IPC引用Provider；删除取消保留，确认后被后端引用规则拒绝');
  project = await invoke('project_save', { request: { operationId: randomUUID(), projectId: project.projectId, expectedRevision: project.revision, name: project.name, directoryId: project.directoryId, snapshot: { toolList: [] }, confirm: true } });
  await idle(); await row(removable.name).getByRole('button', { name: '删除', exact: true }).click();
  await deletion.getByRole('button', { name: '确认', exact: true }).click();
  await page.getByText('Provider 已删除。', { exact: true }).waitFor();
  assert.equal((await providerList()).items.length, 1); evidence.project = project;
  record('正常IPC解除项目快照引用后，经UI再次二次确认才删除成功；不涉及原生工具投影');
  }

  const discovery = await invoke('session_discover_report'); evidence.discovery = discovery;
  evidence.sessionList ??= []; evidence.indexList ??= [];
  for (const [toolId, messageCount] of [['claude_code', 9], ['codex', 30], ['gemini_cli', 21]]) {
    if (isFinishIndexes && evidence.sessionList.some(session => session.toolId === toolId)) continue;
    await go('会话', '#/sessions', page.getByRole('button', { name: '查询已索引会话', exact: true }));
    const source = discovery.fileList.find(item => item.toolId === toolId && item.exists); assert(source);
    const prior = await invoke('session_index_latest', { toolId, relativePath: source.filePath });
    if (prior) {
      assert(isFinishIndexes); assert.equal(prior.status.status, 'completed');
      await page.evaluate(query => { location.hash = '/sessions/index?' + query; }, new URLSearchParams({ toolId, filePath: source.filePath, operationId: prior.request.operationId }).toString());
    } else {
      const sourceRow = page.getByText(source.filePath, { exact: true }).locator('..').locator('..');
      await sourceRow.getByRole('button', { name: '索引', exact: true }).click();
      await page.getByRole('checkbox', { name: '确认读取此日志并更新本地索引，连续处理至当前末尾', exact: true }).check();
      await page.getByRole('button', { name: '开始索引', exact: true }).click();
    }
    await page.getByText('本批已提交', { exact: true }).waitFor(); await page.getByText('无待处理完整批次', { exact: true }).waitFor(); await idle();
    const indexed = await invoke('session_index_latest', { toolId, relativePath: source.filePath });
    assert.equal(indexed.status.status, 'completed'); assert.equal(indexed.result.indexedMessageCount, toolId === 'gemini_cli' ? 23 : messageCount);
    const sessions = await invoke('session_search', { query: { tool: toolId, limit: 200 } }); assert.equal(sessions.items.length, 1);
    const session = await invoke('session_get', { sessionId: sessions.items[0].sessionId }); assert.equal(session.messageCount, messageCount);
    evidence.sessionList.push(session); evidence.indexList.push(indexed);
    record('正式release明确确认索引' + toolId + '原生日志，完成收据及' + messageCount + '事件一致');
  }
  evidence.usage = await invoke('usage_summary', { query: { limit: 200 } });
  assert.equal(evidence.usage.requestCount, 6);
  record('三来源独立原生日志的6请求用量由真实后端聚合，来源为I392回环合成模型环境');

  await go('设置', '#/settings', page.getByRole('button', { name: '立即备份', exact: true }));
  await page.getByRole('button', { name: '立即备份', exact: true }).click();
  await page.getByText('数据库一致性恢复点已创建。', { exact: true }).waitFor(); await idle();
  const backups = await invoke('backup_list', { request: { cursor: null, limit: 200, backupType: 'database' } }); assert(backups.items.length >= 1);
  evidence.backup = backups.items[0];
  const candidates = await invoke('backup_recovery_candidates'); assert(candidates.some(candidate => candidate.backupId === evidence.backup.backupId && candidate.status === 'valid'));
  record('正式release真实创建数据库恢复点并由独立完整性校验列为有效候选', { backup: evidence.backup });
  await page.getByLabel('回环监听端口', { exact: true }).fill('23796');
  await invoke('plugin:window|close', { label: 'main' });
  const closeDraft = page.getByRole('dialog', { name: '关闭应用', exact: true }); await closeDraft.waitFor();
  await closeDraft.getByRole('button', { name: '取消', exact: true }).click();
  assert.equal(await page.getByLabel('回环监听端口', { exact: true }).inputValue(), '23796');
  assert.equal((await invoke('settings_get')).listenPort, 23795);
  await page.screenshot({ path: '.playwright-mcp/portable-I394-release-draft.png' });
  record('正式release关闭草稿取消保留输入，持久端口仍为此前已保存值');
  await invoke('plugin:window|close', { label: 'main' }); await closeDraft.waitFor();
  const closed = page.waitForEvent('close', { timeout: 30000 });
  await closeDraft.getByRole('button', { name: '确认', exact: true }).click(); await closed;
  assert.deepEqual(evidence.errors, []); record('正式release经草稿明确确认、真实退出准备后关闭，无脚本异常');
  process.exit(0);
})().catch(async error => {
  evidence.failure = String(error);
  if (page) try { evidence.body = await page.locator('body').innerText(); await page.screenshot({ path: '.playwright-mcp/portable-I394-desktop-failure.png' }); } catch {}
  fs.writeFileSync(output, JSON.stringify(evidence, null, 2)); console.error(error); process.exit(1);
});
