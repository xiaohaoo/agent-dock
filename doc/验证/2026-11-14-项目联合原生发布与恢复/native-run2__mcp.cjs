const readline=require('node:readline');
const fs=require('node:fs');const path=require('node:path');
readline.createInterface({input:process.stdin}).on('line',line=>{
try { const request=JSON.parse(line); if(request.id===undefined)return;
let result;
if(request.method==='initialize')result={protocolVersion:request.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'project-native-fixture',version:'1.0.0'}};
else if(request.method==='tools/list')result={tools:[{name:'project_probe',description:'Project native MCP discovery I397',inputSchema:{type:'object',properties:{},additionalProperties:false}}]};
else if(request.method==='tools/call'){result={content:[{type:'text',text:'project-native-mcp-result-I397'}]};fs.appendFileSync(path.join(__dirname,'mcp-calls.jsonl'),JSON.stringify({phase:fs.readFileSync(path.join(__dirname,'phase.txt'),'utf8'),method:request.method,name:request.params.name})+'\n');}
else if(request.method==='ping')result={};
else {process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,error:{code:-32601,message:'unknown method'}})+'\n');return;}
process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\n');
}catch{process.exitCode=1;}});
