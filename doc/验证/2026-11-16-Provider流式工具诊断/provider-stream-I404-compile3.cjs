const fs=require('node:fs');const {spawn}=require('node:child_process');
const log=fs.openSync('.playwright-mcp/provider-stream-I404-compile3.log','w');
const startedAt=new Date().toISOString();
const args=['rustc','--manifest-path','src-tauri/Cargo.toml','--offline','--lib','--profile','test','-j','1','--','-C','debuginfo=0','-C','codegen-units=256','-Z','threads=1','-Z','no-parallel-backend=yes'];
const child=spawn('cargo',args,{env:{...process.env,CARGO_INCREMENTAL:'0',RUSTC_BOOTSTRAP:'1'},windowsHide:true,stdio:['ignore',log,log]});console.log(JSON.stringify({pid:child.pid,startedAt}));
child.on('close',(code,signal)=>{fs.closeSync(log);const record={startedAt,endedAt:new Date().toISOString(),pid:child.pid,code,signal,args};fs.writeFileSync('.playwright-mcp/provider-stream-I404-compile3.json',JSON.stringify(record,null,2));console.log(JSON.stringify(record));process.exitCode=code===0?0:1;});
