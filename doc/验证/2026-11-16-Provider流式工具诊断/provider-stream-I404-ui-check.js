async page => {
 const records=[];const assert=(ok,message)=>{if(!ok)throw Error(message);};
 const root='http://127.0.0.1:1420/.playwright-mcp/provider-stream-I404-ui.html';
 const path='/providers/check?providerId=55555555-5555-4555-8555-555555555555';
 const open=async()=>{await page.evaluate(()=>window.unmountProbeFixture?.());await page.goto(root+'?case='+Math.random()+'#'+path);await page.getByText('协议检查隔离夹具',{exact:true}).waitFor();};
 const range=async()=>{await page.getByRole('combobox',{name:'检查范围',exact:true}).click();await page.getByRole('option',{name:'文本与 JSON/SSE 工具回传（6 次请求）',exact:true}).click();};
 const start=async()=>{await page.getByRole('checkbox',{name:'确认发送六次检查请求',exact:true}).check();await page.getByRole('button',{name:'开始协议检查',exact:true}).click();await page.waitForFunction(()=>location.hash.includes('operationId='));};
 const test=async(name,action)=>{try{await action();records.push({name,passed:true});}catch(error){records.push({name,passed:false,error:String(error)});}};
 await test('默认两步兼容与切换六步范围撤销计费确认',async()=>{
  await open();await page.getByRole('checkbox',{name:'确认发送两次检查请求',exact:true}).check();await range();
  assert(!(await page.getByRole('checkbox',{name:'确认发送六次检查请求',exact:true}).isChecked()),'确认必须清空');
  assert(await page.getByRole('button',{name:'开始协议检查',exact:true}).isDisabled(),'重新确认前不可提交');
  assert(await page.getByText('工具诊断只回传内置测试字符串',{exact:false}).isVisible(),'说明范围');
 });
 await test('键盘选择范围并保留未保存草稿',async()=>{
  await open();const select=page.getByRole('combobox',{name:'检查范围',exact:true});await select.focus();await page.keyboard.press('Space');await page.keyboard.press('End');await page.keyboard.press('Enter');
  await page.getByRole('checkbox',{name:'确认发送六次检查请求',exact:true}).waitFor();
  await page.getByRole('button',{name:'返回 Providers',exact:true}).click();const dialog=page.getByRole('dialog');await dialog.waitFor();await dialog.getByRole('button',{name:/取消|继续编辑/}).click();
  assert(await page.getByRole('combobox',{name:'检查范围',exact:true}).textContent()==='文本与 JSON/SSE 工具回传（6 次请求）','保留草稿');
 });
 await test('六步请求字段与六步进度实际呈现',async()=>{
  await open();await range();await start();
  assert(await page.evaluate(()=>window.probeFixture.callList.find(item=>item.action==='start').request.profile)==='text_and_streaming_tools','typed profile');
  await page.evaluate(()=>{Object.values(window.probeFixture.taskMap)[0].status.progressCurrent=3;});
  await page.getByText('已完成 3 / 6 项检查',{exact:true}).waitFor();assert(await page.getByRole('progressbar',{name:'协议检查进度'}).getAttribute('aria-valuenow')==='50','50 percent');
 });
 await test('历史六步成功准确说明工具范围与未知能力',async()=>{
  await page.evaluate(()=>{const s=window.probeFixture;s.finish(Object.keys(s.taskMap)[0]);});await page.getByText('文本与流式工具检查通过',{exact:true}).waitFor();
  assert(await page.getByText('完成 6 / 6',{exact:false}).isVisible(),'六步成功');
  assert(await page.getByText('其他模型、图片、思考及订阅账号兼容仍未核实。',{exact:false}).isVisible(),'不扩大范围');
  await page.getByRole('button',{name:'准备新的检查',exact:true}).click();await page.waitForFunction(()=>!location.hash.includes('operationId='));
  assert(await page.getByRole('button',{name:'开始协议检查',exact:true}).isDisabled(),'新任务重新确认');
 });
 await test('丢失启动回执按原UUID重试并保留范围',async()=>{
  await open();await range();await page.evaluate(()=>window.probeFixture.mode='start-lost');await page.getByRole('checkbox',{name:'确认发送六次检查请求',exact:true}).check();await page.getByRole('button',{name:'开始协议检查',exact:true}).click();await page.getByText('启动结果未确认：',{exact:false}).waitFor();
  await page.evaluate(()=>window.probeFixture.mode='success');await page.getByRole('button',{name:'开始协议检查',exact:true}).click();await page.waitForFunction(()=>location.hash.includes('operationId='));
  const requests=await page.evaluate(()=>window.probeFixture.callList.filter(item=>item.action==='start').map(item=>item.request));assert(requests.length===2&&JSON.stringify(requests[0])===JSON.stringify(requests[1]),'原请求重试');
 });
 await test('失败结果显示检查范围而不声称六步通过',async()=>{
  await open();await range();await start();await page.evaluate(()=>{const s=window.probeFixture;const id=Object.keys(s.taskMap)[0];s.taskMap[id].status.progressCurrent=2;s.finish(id,'failed');});
  await page.getByText('协议检查失败',{exact:true}).waitFor();assert(await page.getByText('完成 2 / 6',{exact:false}).isVisible(),'保留实际完成数');assert(await page.getByText('本次检查范围为基础文本、工具调用与结果回传的 JSON/SSE',{exact:false}).isVisible(),'仅说明范围');
 });
 await test('取消扩展检查保持六步总数',async()=>{
  await open();await range();await start();
  await page.getByRole('button',{name:'取消检查',exact:true}).click();await page.getByText('检查已取消',{exact:true}).waitFor();assert(await page.getByText('完成 0 / 6',{exact:false}).isVisible(),'取消六步');
 });
 await test('历史旧结果缺少profile仍显示两步',async()=>{
  await open();await page.getByRole('checkbox',{name:'确认发送两次检查请求',exact:true}).check();await page.getByRole('button',{name:'开始协议检查',exact:true}).click();await page.waitForFunction(()=>location.hash.includes('operationId='));
  await page.evaluate(()=>{const s=window.probeFixture;s.finish(Object.keys(s.taskMap)[0]);});await page.getByText('基础协议检查通过',{exact:true}).waitFor();assert(await page.getByText('完成 2 / 2',{exact:false}).isVisible(),'legacy total');
 });
 await test('历史四步检查仍保持四步范围',async()=>{
  await open();await page.getByRole('combobox',{name:'检查范围',exact:true}).click();await page.getByRole('option',{name:'文本与工具回传（4 次请求）',exact:true}).click();await page.getByRole('checkbox',{name:'确认发送四次检查请求',exact:true}).check();await page.getByRole('button',{name:'开始协议检查',exact:true}).click();await page.waitForFunction(()=>location.hash.includes('operationId='));await page.evaluate(()=>{const s=window.probeFixture;s.finish(Object.keys(s.taskMap)[0]);});await page.getByText('文本与工具检查通过',{exact:true}).waitFor();assert(await page.getByText('完成 4 / 4',{exact:false}).isVisible(),'legacy tools total');assert(await page.getByText('流式工具调用、其他模型、图片、思考及订阅账号兼容仍未核实。',{exact:false}).isVisible(),'legacy scope');
 });
 for(const width of [390,1280])for(const theme of ['light','dark'])await test('布局 '+width+' '+theme,async()=>{
  await open();await range();await page.setViewportSize({width,height:950});await page.evaluate(async theme=>{document.documentElement.classList.toggle('dark',theme==='dark');await document.fonts.ready;},theme);
  assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'不得水平溢出');
  const select=page.getByRole('combobox',{name:'检查范围',exact:true});assert((await select.boundingBox()).height>=44,'44px touch target');
  await page.screenshot({path:'.playwright-mcp/provider-stream-I404-'+width+'-'+theme+'.png',fullPage:true,animations:'disabled'});
 });
 return{records,passed:records.every(item=>item.passed),realComponents:true,ipcSubstitute:true,realTauri:false};
}
