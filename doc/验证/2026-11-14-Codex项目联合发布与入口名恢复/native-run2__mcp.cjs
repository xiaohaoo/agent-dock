const fs=require('node:fs'),path=require('node:path');
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
try {const request=JSON.parse(line);if(request.id===undefined)return;let result;
if(request.method==='initialize')result={protocolVersion:request.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'project-native-fixture',version:'1.0.0'}};
else if(request.method==='tools/list')result={tools:[{name:'project_probe',description:'Project native MCP discovery I398',inputSchema:{type:'object',properties:{},additionalProperties:false},annotations:{readOnlyHint:true,destructiveHint:false,openWorldHint:false}}]};
else if(request.method==='tools/call'){
if(request.params.name!=='project_probe')throw Error('invalid tool');
const identity=JSON.parse(fs.readFileSync(path.join(__dirname,'identity.json'),'utf8'));
if(!/^[a-f0-9-]{36}$/.test(identity.skillId))throw Error('invalid skill');
const body=fs.readFileSync(path.join(__dirname,'native/skills','agent-dock-'+identity.skillId,'参考资料/说明.md'),'utf8');
result={content:[{type:'text',text:'project-native-mcp-result-I398 '+body}]};
fs.appendFileSync(path.join(__dirname,'mcp-calls.jsonl'),JSON.stringify({phase:fs.readFileSync(path.join(__dirname,'phase.txt'),'utf8'),method:request.method,name:request.params.name,resourceOriginalObserved:body==='project-native-resource-original-I398',resourceUpdatedObserved:body==='project-native-resource-updated-I398'})+'\n');
} else if(request.method==='ping')result={};
else {process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,error:{code:-32601,message:'unknown method'}})+'\n');return;}
process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\n');
}catch {process.exitCode=1;}});
