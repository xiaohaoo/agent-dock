const fs = require('node:fs');
const assert = require('node:assert/strict');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
const output = '.playwright-mcp/workspace-navigation-I393-regression.json';
const evidence = { realWorkspace: true, ipcReplacement: true, realTauri: false, cases: [], errors: [] };
const save = () => fs.writeFileSync(output, JSON.stringify(evidence, null, 2));
const record = (name, details = {}) => { evidence.cases.push({ name, ...details }); save(); console.log(name); };
let browser, page;
const open = async (parameters = '') => {
  if (page) await page.close();
  page = await browser.newPage();
  page.setDefaultTimeout(60000);
  page.on('pageerror', error => evidence.errors.push(String(error)));
  await page.goto('http://127.0.0.1:14393/.playwright-mcp/workspace-navigation-I393.html' + parameters, { waitUntil: 'domcontentloaded', timeout: 120000 });
  await page.waitForFunction(() => window.refreshFixture?.requestClose);
};
const idle = () => page.waitForFunction(() => !!document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'));
const released = () => page.evaluate(() => { window.refreshFixture.hold = null; window.refreshFixture.releaseList.splice(0).forEach(release => release()); });
const hashIs = hash => page.waitForFunction(hash => location.hash === hash, hash);
const noBusyNotice = async () => assert(!/请等待当前操作完成|操作正在执行/.test(await page.locator('body').innerText()));

(async () => {
  browser = await chromium.launch({ headless: true, channel: 'chrome' });

  await open('?hold=initialize');
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 1);
  assert.equal(await page.locator('main').getAttribute('aria-busy'), 'true');
  await page.getByText('正在读取实际状态，可切换页面。', { exact: true }).waitFor();
  assert(await page.getByRole('button', { name: '正在刷新实际状态', exact: true }).isDisabled());
  await page.getByRole('link', { name: '会话', exact: true }).click();
  await hashIs('#/sessions');
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 2);
  await noBusyNotice();
  await released(); await idle();
  const calls = await page.evaluate(() => window.refreshFixture.calls);
  assert.equal(calls.filter(call => call.name === 'initialize').length, 2);
  assert.equal(calls.filter(call => call.name === 'providers').length, 1);
  record('首次刷新中侧栏立即导航；旧初始化响应不触发后续批次，刷新提示和禁用状态准确', { calls });

  await open('?hold=initialize');
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 1);
  await page.evaluate(() => { location.hash = '/usage'; });
  await hashIs('#/usage');
  await page.getByRole('heading', { name: '用量', exact: true }).waitFor();
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 2);
  await noBusyNotice(); await released(); await idle();
  record('首次刷新中直接修改 hash 进入用量，无忙碌拦截或草稿误报');

  await open(); await idle();
  await page.evaluate(() => { window.refreshFixture.hold = 'initialize'; });
  await page.getByRole('link', { name: '会话', exact: true }).click();
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 1);
  await page.goBack(); await hashIs('#/providers');
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 2);
  await released(); await idle(); await noBusyNotice();
  await page.goForward(); await hashIs('#/sessions'); await idle();
  record('页面重新挂载刷新期间，浏览器后退和前进均保持正确位置');

  await open(); await idle();
  await page.evaluate(() => { window.refreshFixture.hold = 'providers'; });
  await page.getByRole('button', { name: '刷新实际状态', exact: true }).click();
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 1);
  await page.getByRole('link', { name: 'Prompt', exact: true }).click();
  await hashIs('#/prompts');
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 2);
  await released(); await idle(); await noBusyNotice();
  record('已连接后的手动刷新中仍可切换页面');

  await open('?route=%23%2Fsessions%2F11111111-1111-4111-8111-111111111111&hold=initialize');
  const viewer = page.getByRole('dialog', { name: 'I393 会话返回夹具', exact: true });
  await viewer.waitFor();
  await viewer.getByRole('button', { name: '关闭', exact: true }).click();
  await hashIs('#/sessions');
  await released(); await idle(); await noBusyNotice();
  record('会话详情可在背景刷新中关闭并返回列表');

  await open('?route=%23%2Fproviders%2Fnew'); await idle();
  await page.getByLabel('名称', { exact: true }).fill('未保存的 Provider 草稿');
  await page.getByRole('link', { name: '会话', exact: true }).click();
  const discard = page.getByRole('dialog', { name: '丢弃未保存修改', exact: true });
  await discard.waitFor(); await discard.getByRole('button', { name: '取消', exact: true }).click();
  assert.equal(await page.getByLabel('名称', { exact: true }).inputValue(), '未保存的 Provider 草稿');
  assert.equal(await page.evaluate(() => location.hash), '#/providers/new');
  await page.evaluate(() => { location.hash = '/sessions'; });
  const blocker = page.getByRole('dialog', { name: '离开当前页面', exact: true });
  await blocker.waitFor(); await blocker.getByRole('button', { name: '继续编辑', exact: true }).click();
  assert.equal(await page.getByLabel('名称', { exact: true }).inputValue(), '未保存的 Provider 草稿');
  await page.getByRole('link', { name: '会话', exact: true }).click();
  await discard.getByRole('button', { name: '确认', exact: true }).click();
  await hashIs('#/sessions'); await idle();
  record('草稿的侧栏/直接 hash 确认保留，取消保留输入，明确确认后才离开');

  await open('?route=%23%2Fproviders%2Fnew'); await idle();
  await page.getByLabel('名称', { exact: true }).fill('路由确认草稿');
  await page.evaluate(() => { location.hash = '/sessions'; });
  const secondBlocker = page.getByRole('dialog', { name: '离开当前页面', exact: true });
  await secondBlocker.waitFor(); await secondBlocker.getByRole('button', { name: '丢弃并离开', exact: true }).click();
  await hashIs('#/sessions'); await idle();
  record('路由阻断器明确丢弃后导航成功，无重复确认');

  await open('?route=%23%2Fprojects%2Fnew'); await idle();
  await page.getByLabel('项目名称', { exact: false }).fill('I393 提交保护');
  await page.getByLabel('目录标识', { exact: false }).fill('projects/i393');
  await page.evaluate(() => { window.projectFixture.holdSave = true; window.projectFixture.mode = 'save-error'; });
  await page.getByRole('button', { name: '保存快照', exact: true }).click();
  await page.waitForFunction(() => window.projectFixture.resolveSave);
  const beforeCloseCalls = await page.evaluate(() => { window.refreshFixture.requestClose(); return window.refreshFixture.prepareCloseCalls; });
  assert.equal(beforeCloseCalls, 0);
  await page.getByRole('link', { name: '会话', exact: true }).click();
  assert.equal(await page.evaluate(() => location.hash), '#/projects/new');
  await page.evaluate(() => { location.hash = '/sessions'; });
  await page.getByText('操作正在执行，请等待结果后离开；当前操作不会被中断。', { exact: true }).waitFor();
  await hashIs('#/projects/new');
  assert.equal(await page.getByRole('button', { name: '刷新实际状态', exact: true }).count(), 1);
  await page.evaluate(() => { window.projectFixture.resolveSave(); });
  await page.getByRole('alert').filter({ hasText: '保存失败' }).waitFor();
  assert.equal(await page.getByLabel('项目名称', { exact: false }).inputValue(), 'I393 提交保护');
  const operationID = await page.evaluate(() => window.projectFixture.callList.find(call => call.action === 'save').request.operationId);
  await page.evaluate(() => { window.projectFixture.mode = 'success'; window.projectFixture.holdSave = false; });
  await page.getByRole('button', { name: '保存快照', exact: true }).click();
  await hashIs('#/projects'); await idle();
  const submittedIDs = await page.evaluate(() => window.projectFixture.callList.filter(call => call.action === 'save').map(call => call.request.operationId));
  assert.deepEqual(submittedIDs, [operationID, operationID]);
  record('真实表单提交中侧栏/hash/关闭继续阻断；失败保留草稿，重试复用原操作 ID', { submittedIDs });

  await open('?hold=initialize');
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 1);
  assert.equal(await page.evaluate(() => window.refreshFixture.requestClose()), true);
  await page.waitForFunction(() => window.refreshFixture.closeCalls === 1);
  assert.equal(await page.evaluate(() => window.refreshFixture.prepareCloseCalls), 1);
  record('首次刷新尚未连接时，窗口关闭先恢复再请求关闭');

  await open('?hold=initialize');
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 1);
  await page.evaluate(() => { window.refreshFixture.holdClose = true; window.refreshFixture.requestClose(); });
  await page.waitForFunction(() => window.refreshFixture.resolveClose);
  await released();
  await page.waitForFunction(() => window.refreshFixture.done.some(call => call.name === 'wslDiscover'));
  await page.getByRole('link', { name: '会话', exact: true }).click();
  assert.equal(await page.evaluate(() => location.hash), '#/providers');
  assert(await page.getByRole('button', { name: '刷新实际状态', exact: true }).isDisabled());
  await page.evaluate(() => { window.refreshFixture.requestClose(); });
  assert.equal(await page.evaluate(() => window.refreshFixture.prepareCloseCalls), 1);
  await page.evaluate(() => { window.refreshFixture.resolveClose(); });
  await page.waitForFunction(() => window.refreshFixture.closeCalls === 1);
  record('刷新完成不能清除仍在途的退出恢复保护；重复关闭不重复提交');

  await open('?hold=initialize');
  await page.waitForFunction(() => window.refreshFixture.releaseList.length === 1);
  await page.evaluate(() => { window.refreshFixture.failClose = true; window.refreshFixture.requestClose(); });
  const closeFailure = page.getByRole('dialog', { name: '退出前恢复失败', exact: true });
  await closeFailure.waitFor();
  assert.equal(await page.evaluate(() => window.refreshFixture.closeCalls), 0);
  assert(await closeFailure.getByRole('button', { name: '返回应用', exact: true }).isEnabled());
  assert(await closeFailure.getByRole('button', { name: '重试恢复并退出', exact: true }).isEnabled());
  assert(await closeFailure.getByRole('button', { name: /等待 .* 秒/ }).isDisabled());
  await page.evaluate(() => { window.refreshFixture.failClose = false; });
  await closeFailure.getByRole('button', { name: '重试恢复并退出', exact: true }).click();
  await page.waitForFunction(() => window.refreshFixture.closeCalls === 1);
  assert.equal(await page.evaluate(() => window.refreshFixture.prepareCloseCalls), 2);
  record('背景刷新未结束时，退出恢复失败不销毁窗口；重试可用，强制退出保留等待期');

  await open('?offline=1');
  await page.getByRole('alert').filter({ hasText: '数据库离线' }).waitFor();
  await page.evaluate(() => { window.refreshFixture.requestClose(); });
  await page.waitForFunction(() => window.refreshFixture.closeCalls === 1);
  assert.equal(await page.evaluate(() => window.refreshFixture.prepareCloseCalls), 1);
  record('刷新失败并处于未连接状态时，真实桌面关闭资格仍要求退出恢复');

  await open('?offline=1');
  await page.getByRole('alert').filter({ hasText: '数据库离线' }).waitFor();
  await page.evaluate(async () => {
    const { api } = await import('/src/api.ts');
    api.prepareClose = async () => { window.refreshFixture.prepareCloseCalls++; return null; };
    window.refreshFixture.requestClose();
  });
  await page.waitForFunction(() => window.refreshFixture.closeCalls === 1);
  assert.equal(await page.evaluate(() => window.refreshFixture.prepareCloseCalls), 1);
  assert.equal(await page.getByRole('dialog', { name: '退出前恢复失败', exact: true }).count(), 0);
  record('后端明确报告初始化失败未创建运行时时，正常退出且不伪造运行状态');

  assert.deepEqual(evidence.errors, []);
  record('全部定向回归通过，无浏览器运行异常');
  await browser.close();
})().catch(async error => {
  evidence.failure = String(error);
  if (page) try { evidence.body = await page.locator('body').innerText(); await page.screenshot({ path: '.playwright-mcp/workspace-navigation-I393-failure.png' }); } catch {}
  save(); console.error(error); if (browser) await browser.close(); process.exitCode = 1;
});
