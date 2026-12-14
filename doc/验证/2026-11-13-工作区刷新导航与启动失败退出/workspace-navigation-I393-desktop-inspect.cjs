const fs = require('node:fs');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
(async () => {
  const browser = await chromium.connectOverCDP('http://127.0.0.1:61393');
  const page = browser.contexts()[0].pages()[0];
  await page.getByText('本地已连接', { exact: true }).waitFor({ timeout: 60000 });
  await page.waitForFunction(() => document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'), null, { timeout: 60000 });
  const facts = await page.evaluate(async () => ({
    url: location.href, runtime: navigator.userAgent,
    descriptor: Object.getOwnPropertyDescriptor(window.__TAURI_INTERNALS__, 'invoke'),
    paths: await window.__TAURI_INTERNALS__.invoke('app_initialize'),
    report: await window.__TAURI_INTERNALS__.invoke('session_discover_report'),
    sessions: await window.__TAURI_INTERNALS__.invoke('session_search', { query: { cursor: null, limit: 200 } }),
    alerts: [...document.querySelectorAll('[role="alert"]')].map(node => node.innerText),
  }));
  fs.writeFileSync('.playwright-mcp/workspace-navigation-I393-desktop-inspect.json', JSON.stringify(facts, null, 2));
  console.log(JSON.stringify(facts, null, 2)); await browser.close();
})().catch(error => { console.error(error); process.exitCode = 1; });
