async page => {
 const records=[];const assert=(ok,message)=>{if(!ok)throw Error(message);};
 const root='http://127.0.0.1:1420/.playwright-mcp/routing-production-I403-ui.html';
 const open=async(query='')=>{await page.goto(root+'?case='+Math.random()+query);await page.getByText('Codex 原生配置',{exact:true}).waitFor();};
 const select=async()=>{await page.getByRole('combobox',{name:'首选 Provider',exact:true}).click();await page.getByRole('option',{name:'已核实样例',exact:true}).click();await page.getByRole('combobox',{name:'请求模型',exact:true}).click();await page.getByRole('option',{name:'route-model',exact:true}).click();};
 const review=async()=>{await select();await page.getByRole('button',{name:'预览路由接管…',exact:true}).click();await page.getByRole('dialog').waitFor();};
 const test=async(name,action)=>{try{await action();records.push({name,passed:true});}catch(error){records.push({name,passed:false,error:String(error)});}};
 await test('选择后才可预览，取消不发布且认证始终隐藏',async()=>{
  await open();assert(await page.getByRole('button',{name:'预览路由接管…'}).isDisabled(),'no selection');await review();
  assert(!(await page.locator('body').innerText()).includes('malicious-private'),'redaction');
  await page.getByRole('button',{name:'取消',exact:true}).click();
  assert(await page.evaluate(()=>window.nativeFixture.calls.filter(c=>c.action==='publish').length)===0,'cancel zero writes');
 });
 await test('确认发布保持预览请求和源摘要，刷新绑定后可以恢复',async()=>{
  await open();await review();await page.getByRole('button',{name:'确认发布',exact:true}).click();await page.getByText('Codex 路由配置已发布；请重启 Codex 后使用。',{exact:true}).waitFor();
  const sent=await page.evaluate(()=>window.nativeFixture.calls.find(c=>c.action==='publish').request);
  assert(sent.confirm&&sent.selection.sourceSha256==='c'.repeat(64)&&sent.selection.request.modelId==='route-model','review binding');
  await page.getByRole('button',{name:'预览直连恢复…',exact:true}).click();await page.getByRole('dialog').waitFor();await page.getByRole('button',{name:'确认发布',exact:true}).click();
  await page.getByText('Codex 直连配置已恢复；请重启 Codex。监听可在确认其他工具已恢复后停止。',{exact:true}).waitFor();
  assert(await page.evaluate(()=>window.nativeFixture.refreshCount)===2,'refresh both mutations');
 });
 await test('版本失败不进入确认发布',async()=>{
  await open();await page.evaluate(()=>window.nativeFixture.mode='preview-error');await select();await page.getByRole('button',{name:'预览路由接管…'}).click();await page.getByText('CLI 版本不在核实范围',{exact:true}).waitFor();assert(await page.getByRole('dialog').count()===0,'no dialog');
 });
 await test('外部修改失败保留操作 ID 并刷新实际状态',async()=>{
  await open();await review();await page.evaluate(()=>window.nativeFixture.mode='publish-error');await page.getByRole('button',{name:'确认发布',exact:true}).click();await page.getByText('操作未确认完成：',{exact:false}).waitFor();
  assert(await page.getByText('最近发布操作：',{exact:false}).isVisible(),'operation id');assert(await page.evaluate(()=>window.nativeFixture.refreshCount)===1,'refresh failure');
 });
 await test('错误收据不显示发布成功',async()=>{
  await open();await review();await page.evaluate(()=>window.nativeFixture.mode='wrong-receipt');await page.getByRole('button',{name:'确认发布',exact:true}).click();await page.getByText('原生配置发布尚未确认，请查看原操作。',{exact:false}).waitFor();assert(!(await page.locator('body').innerText()).includes('Codex 路由配置已发布；'),'no false success');
 });
 await test('预览中的操作禁用且不会重复请求',async()=>{
  await open();await select();await page.evaluate(()=>window.nativeFixture.mode='hold-preview');await page.getByRole('button',{name:'预览路由接管…'}).click();await page.getByText('正在核对实际环境并生成配置差异…',{exact:true}).waitFor();assert(await page.getByRole('button',{name:'预览路由接管…'}).isDisabled(),'pending disabled');await page.evaluate(()=>window.nativeFixture.release());await page.getByRole('dialog').waitFor();assert(await page.evaluate(()=>window.nativeFixture.calls.length)===1,'one request');await page.getByRole('button',{name:'取消',exact:true}).click();
 });
 for(const query of ['&offline=1','&stopped=1'])await test('无桌面连接或未监听禁用接管 '+query,async()=>{await open(query);assert(await page.getByRole('button',{name:'预览路由接管…'}).isDisabled(),'gated');});
 for(const width of [390,1280])for(const theme of ['light','dark'])await test('差异对话框布局 '+width+' '+theme,async()=>{
  await page.setViewportSize({width,height:950});await open("&theme="+theme);await review();
  assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'page overflow');
  await page.waitForFunction(()=>{const button=Array.from(document.querySelectorAll('button')).find(e=>e.textContent==='确认发布');return button&&button.getBoundingClientRect().height>=44;});
  assert((await page.getByRole('button',{name:'确认发布',exact:true}).boundingBox()).height>=44,'touch target after dialog entrance');
  await page.screenshot({path:'.playwright-mcp/routing-production-I403-'+width+'-'+theme+'.png',fullPage:true,animations:'disabled'});
 });
 return {records,passed:records.every(item=>item.passed),realComponents:true,ipcSubstitute:true,realTauri:false};
}
