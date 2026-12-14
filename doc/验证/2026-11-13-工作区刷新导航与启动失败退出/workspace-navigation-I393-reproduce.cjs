const fs = require('node:fs');
const assert = require('node:assert/strict');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
(async () => {
  const browser = await chromium.launch({ headless: true, channel: 'chrome' });
  try {
    const page = await browser.newPage();
    page.setDefaultTimeout(60000);
    await page.goto('http://127.0.0.1:14393/.playwright-mcp/workspace-navigation-I393.html?hold=initialize&baseline=1', { waitUntil: 'domcontentloaded', timeout: 120000 });
    await page.waitForFunction(() => window.refreshFixture?.releaseList.length === 1);
    await page.getByRole('link', { name: '会话', exact: true }).click();
    await page.waitForTimeout(100);
    const result = await page.evaluate(() => ({ hash: location.hash, body: document.body.innerText, calls: window.refreshFixture.calls, closeBlocked: window.refreshFixture.requestClose(), closePrepareCalls: window.refreshFixture.prepareCloseCalls }));
    fs.writeFileSync('.playwright-mcp/workspace-navigation-I393-before.json', JSON.stringify(result, null, 2));
    assert.equal(result.hash, '#/providers', 'Before fixing, background refresh reproduces navigation block');
    assert(result.body.includes('请等待当前操作完成。'));
    assert.equal(result.closePrepareCalls, 0, 'Before fixing, background refresh also blocks close preparation');
    console.log('Reproduced: refresh blocks navigation and close preparation before initial reads complete');
  } finally { await browser.close(); }
})().catch(error => { fs.writeFileSync('.playwright-mcp/workspace-navigation-I393-reproduce-failure.json', JSON.stringify({ error: String(error) }, null, 2)); console.error(error); process.exitCode = 1; });
