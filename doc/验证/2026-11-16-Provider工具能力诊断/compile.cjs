const fs = require('node:fs');
const {spawn} = require('node:child_process');
const args = ['rustc', '--manifest-path', 'src-tauri/Cargo.toml', '--offline', '--lib', '--profile', 'test', '-j', '1', '--', '-C', 'debuginfo=0', '-C', 'codegen-units=256'];
const log = fs.openSync('.playwright-mcp/provider-tools-I401-compile7.log', 'w');
const startedAt = new Date().toISOString();
const child = spawn('cargo', args, {env:{...process.env,CARGO_INCREMENTAL:'0'},stdio:['ignore',log,log],windowsHide:true});
console.log(JSON.stringify({pid:child.pid,startedAt,args,incremental:false}));
child.on('close',(code,signal)=>{
 fs.closeSync(log);
 const outcome = {pid:child.pid,startedAt,endedAt:new Date().toISOString(),code,signal,args,incremental:false};
 fs.writeFileSync('.playwright-mcp/provider-tools-I401-compile7.json',JSON.stringify(outcome,null,2));
 console.log(JSON.stringify(outcome));process.exitCode=code===0?0:1;
});
