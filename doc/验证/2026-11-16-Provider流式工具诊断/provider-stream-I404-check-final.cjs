const fs=require('node:fs');const {spawn}=require('node:child_process');
const startedAt=new Date().toISOString();const args=['check','--manifest-path','src-tauri/Cargo.toml','--offline','--lib','-j','1'];const log=fs.openSync('.playwright-mcp/provider-stream-I404-check-final.log','w');
const child=spawn('cargo',args,{env:{...process.env,RUSTC_BOOTSTRAP:'1'},windowsHide:true,stdio:['ignore',log,log]});console.log(JSON.stringify({pid:child.pid,startedAt}));
child.on('close',(code,signal)=>{fs.closeSync(log);const report={startedAt,endedAt:new Date().toISOString(),pid:child.pid,args,code,signal};fs.writeFileSync('.playwright-mcp/provider-stream-I404-check-final.json',JSON.stringify(report,null,2));console.log(JSON.stringify(report));process.exitCode=code===0?0:1;});
