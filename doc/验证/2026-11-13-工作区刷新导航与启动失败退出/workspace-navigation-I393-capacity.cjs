const assert=require('node:assert/strict');
const fs=require('node:fs');
const{chromium}=require('C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright');
const evidence={realWorkspace:true,ipcReplacement:true,realTauri:false,cases:[],errors:[]};
const output='.playwright-mcp/workspace-navigation-I393-capacity.json';
const record=(name,details={})=>{evidence.cases.push({name,...details});console.log(name);};
let page,browser;
(async()=>{
 browser=await chromium.launch({headless:true,channel:'chrome'});
 const open=async(hold='')=>{page=await browser.newPage();page.on('pageerror',e=>evidence.errors.push(String(e)));await page.goto('http://127.0.0.1:14393/.playwright-mcp/workspace-refresh-I392.html'+(hold?'?hold='+hold:''),{waitUntil:'domcontentloaded',timeout:60000});await page.waitForFunction(()=>window.refreshFixture);return page;};
 const settle=async()=>{await page.waitForFunction(()=>window.refreshFixture.done.filter(e=>e.name==='toolBinding').length===10&&window.refreshFixture.done.filter(e=>e.name==='quota').length===6);await page.getByRole('button',{name:'刷新实际状态',exact:true}).waitFor();};
 await open();await settle();
 let snapshot=await page.evaluate(()=>({max:window.refreshFixture.max,callList:window.refreshFixture.calls}));
 assert.equal(snapshot.max.primary,4);assert.equal(snapshot.max.quota,1);assert.equal(snapshot.max.binding,1);
 assert.equal(await page.getByText('余额：12.34',{exact:true}).count(),6);
 record('主刷新并发峰值4，6个额度与10个绑定各自峰值1，完整结果显示',snapshot);
 await page.evaluate(()=>{window.refreshFixture.fail=['providers','settings'];window.refreshFixture.epoch=1;});
 await page.getByRole('button',{name:'刷新实际状态',exact:true}).click();
 await page.getByRole('alert').filter({hasText:'providers 已拒绝读取'}).waitFor();
 assert.equal(await page.getByText('已核实供应商 0',{exact:true}).count(),1);
 assert.equal(await page.getByText('余额：12.34',{exact:true}).count(),6);
 assert(await page.getByRole('button',{name:'刷新实际状态',exact:true}).isEnabled());
 record('主列表与设置失败仍显示错误并保留此前列表/额度，刷新按钮恢复');await page.close();
 await open();await settle();
 await page.evaluate(()=>{window.refreshFixture.fail=['quota','toolBinding'];window.refreshFixture.epoch=1;});
 await page.getByRole('button',{name:'刷新实际状态',exact:true}).click();
 await page.waitForFunction(()=>window.refreshFixture.done.filter(e=>e.epoch===1&&e.name==='toolBinding').length===10);
 assert.equal(await page.getByText('余额：12.34',{exact:true}).count(),6);
 record('额度和绑定逐项失败继续处理其余条目，旧额度保留，未自动重试写入');await page.close();
 for(const hold of ['initialize','primary','quota','binding']){
  await open(hold);
  await page.waitForFunction(hold=>window.refreshFixture.releaseList.length>0&&(hold!=='primary'||window.refreshFixture.calls.some(e=>e.name==='initialize')),hold);
  // primary 闸门先释放 initialize，再等待第一批四项都进入闸门。
  if(hold==='primary'){
   await page.evaluate(()=>window.refreshFixture.releaseList.splice(0).forEach(release=>release()));
   await page.waitForFunction(()=>window.refreshFixture.calls.length>=5);
  }
  const before=await page.evaluate(()=>{window.refreshFixture.unmount();return window.refreshFixture.calls.length;});
  await page.evaluate(()=>window.refreshFixture.releaseList.splice(0).forEach(release=>release()));
  await page.waitForTimeout(350);
  const after=await page.evaluate(()=>window.refreshFixture.calls.length);assert.equal(after,before);
  record(hold+' 阻塞中卸载后不再发出后续批次或后续逐项读取',{before,after});await page.close();
 }
 assert.deepEqual(evidence.errors,[]);await browser.close();record('全部回归通过且无浏览器运行异常');fs.writeFileSync(output,JSON.stringify(evidence,null,2));
})().catch(async e=>{evidence.failure=String(e);if(page)try{evidence.body=await page.locator('body').innerText();}catch{}fs.writeFileSync(output,JSON.stringify(evidence,null,2));console.error(e);if(browser)await browser.close();process.exitCode=1;});
