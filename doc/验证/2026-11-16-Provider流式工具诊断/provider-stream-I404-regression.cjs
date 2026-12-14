const fs=require('node:fs');const {spawn}=require('node:child_process');const {createHash}=require('node:crypto');
const binary='src-tauri/target/debug/deps/tauri_app_lib-8141715cfc240107.exe';
const args=['provider_probe','provider_network','router::protocols','provider_credential','provider_verification','routing','route_token','codex','contract','provider_switch','--nocapture'];
const startedAt=new Date().toISOString();const testSha256=createHash('sha256').update(fs.readFileSync(binary)).digest('hex');const log=fs.openSync('.playwright-mcp/provider-stream-I404-regression.log','w');
const child=spawn(binary,args,{windowsHide:true,stdio:['ignore',log,log]});console.log(JSON.stringify({pid:child.pid,startedAt,testSha256}));
child.on('close',(code,signal)=>{fs.closeSync(log);const report={startedAt,endedAt:new Date().toISOString(),pid:child.pid,binary,testSha256,args,code,signal};fs.writeFileSync('.playwright-mcp/provider-stream-I404-regression.json',JSON.stringify(report,null,2));console.log(JSON.stringify(report));process.exitCode=code===0?0:1;});
