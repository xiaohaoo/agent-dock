const fs = require('node:fs');
const assert = require('node:assert/strict');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
(async () => {
  const browser = await chromium.launch({ headless: true, channel: 'chrome' });
  const results = [];
  try {
    for (const colorScheme of ['light', 'dark']) {
      const context = await browser.newContext({ colorScheme, reducedMotion: 'reduce' });
      const page = await context.newPage();
      await page.goto('http://127.0.0.1:14393/.playwright-mcp/workspace-navigation-I393.html?hold=initialize', { waitUntil: 'domcontentloaded', timeout: 120000 });
      await page.waitForFunction(() => window.refreshFixture?.releaseList.length === 1);
      const style = await page.getByRole('button', { name: '正在刷新实际状态', exact: true }).locator('svg').evaluate(node => ({ animationName: getComputedStyle(node).animationName, dark: document.documentElement.classList.contains('dark') }));
      assert.equal(style.animationName, 'none'); assert.equal(style.dark, colorScheme === 'dark');
      const sessionsLink = page.getByRole('link', { name: '会话', exact: true });
      await sessionsLink.focus(); await page.keyboard.press('Enter');
      await page.waitForFunction(() => location.hash === '#/sessions');
      await page.getByText('正在读取实际状态，可切换页面。', { exact: true }).waitFor();
      results.push({ colorScheme, motionReduced: true, animationName: style.animationName, keyboardNavigation: true, liveReadStatus: true });
      await context.close();
    }
    fs.writeFileSync('.playwright-mcp/workspace-navigation-I393-accessibility.json', JSON.stringify({ realWorkspace: true, ipcReplacement: true, results }, null, 2));
    console.log(JSON.stringify(results, null, 2));
  } finally { await browser.close(); }
})().catch(error => { fs.writeFileSync('.playwright-mcp/workspace-navigation-I393-accessibility-failure.json', JSON.stringify({ error: String(error) }, null, 2)); console.error(error); process.exitCode = 1; });
