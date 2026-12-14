async page => {
 const reports=[];
 for(const theme of ['light','dark']) {
  await page.goto('http://127.0.0.1:1420/.playwright-mcp/routing-production-I403-ui.html?theme='+theme);
  await page.getByRole('combobox',{name:'首选 Provider',exact:true}).click();await page.getByRole('option',{name:'已核实样例',exact:true}).click();
  await page.getByRole('combobox',{name:'请求模型',exact:true}).click();await page.getByRole('option',{name:'route-model',exact:true}).click();
  await page.getByRole('button',{name:'预览路由接管…',exact:true}).click();await page.getByRole('dialog').waitFor();
  await page.screenshot({path:'.playwright-mcp/routing-production-I403-contrast-'+theme+'.png',animations:'disabled'});
  reports.push({theme,...await page.getByRole('dialog').evaluate(dialog=>{
   const canvas=document.createElement('canvas');canvas.width=canvas.height=1;const ctx=canvas.getContext('2d');
   const lum=rgb=>rgb.slice(0,3).map(v=>{v/=255;return v<=.04045?v/12.92:((v+.055)/1.055)**2.4;}).reduce((s,v,i)=>s+v*[.2126,.7152,.0722][i],0);
   const samples=Array.from(dialog.querySelectorAll('p,h2,th,td,button,caption,span[data-slot="badge"]')).filter(e=>e.textContent.trim()&&!e.disabled).map(e=>{
    const ancestors=[];let p=e;while(p){ancestors.unshift(p);p=p.parentElement;}ctx.clearRect(0,0,1,1);
    for(const ancestor of ancestors){ctx.fillStyle=getComputedStyle(ancestor).backgroundColor;ctx.fillRect(0,0,1,1);}const bg=Array.from(ctx.getImageData(0,0,1,1).data);
    ctx.fillStyle=getComputedStyle(e).color;ctx.fillRect(0,0,1,1);const fg=Array.from(ctx.getImageData(0,0,1,1).data);
    return{tag:e.tagName,text:e.textContent.slice(0,25),fg,bg,contrast:(Math.max(lum(fg),lum(bg))+.05)/(Math.min(lum(fg),lum(bg))+.05)};
   });return{samples,passed:samples.every(s=>s.contrast>=4.5)};
  })});
 }
 return {reports,passed:reports.every(r=>r.passed)};
}
