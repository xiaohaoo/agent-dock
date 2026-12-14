const fs = require('node:fs');
const { chromium } = require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
const root = process.argv[2];
const report = JSON.parse(fs.readFileSync(root + '/report.json', 'utf8'));
(async () => {
  const browser = await chromium.connectOverCDP('http://127.0.0.1:' + report.debugPort);
  const page = browser.contexts()[0].pages().find(page => page.url().startsWith('http://tauri.localhost'));
  const snapshot = await page.evaluate(() => ({ hash: location.hash, dialogs: [...document.querySelectorAll('[role=dialog]')].map(element => element.innerText), inputs: [...document.querySelectorAll('input')].map(input => ({ id: input.id, type: input.type })), headings: [...document.querySelectorAll('h2,h3')].map(element => element.textContent) }));
  fs.writeFileSync(root + '/inspection.json', JSON.stringify(snapshot, null, 2));
  console.log(JSON.stringify(snapshot, null, 2));
  await browser.close();
})();
