import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, copyFile, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { delimiter, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 原生客户端只访问随机隔离目录及本机回环；不继承用户凭据和Provider环境变量。
assert(process.argv[2], "必须显式传入本轮测试程序");
const testBinary = resolve(process.argv[2]);
const source = resolve(".playwright-mcp/session-native-I392-codex-bin");
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const release = JSON.parse(await readFile(".playwright-mcp/cli-native-source/official-release.json", "utf8"));
assert.equal(release.tag_name, "rust-v0.162.1");assert(!release.draft && !release.prerelease);
const artifactList = [];
for (const name of ["codex", "codex-command-runner", "codex-windows-sandbox-setup"]) {
  const bytes = await readFile(join(source, `${name}.exe`));
  const asset = release.assets.find(item => item.name === `${name}-x86_64-pc-windows-msvc.exe`);
  assert(asset && asset.size === bytes.length && asset.digest === `sha256:${sha(bytes)}`);
  assert.equal(asset.browser_download_url, `https://github.com/openai/codex/releases/download/rust-v0.162.1/${asset.name}`);
  artifactList.push({ name: `${name}.exe`, sha256: sha(bytes), bytes: bytes.length, url: asset.browser_download_url });
}
const increment = process.argv[3] ?? "I403";
assert(/^I[0-9]+$/.test(increment));
const fixtureID = randomUUID(), root = resolve(`.playwright-mcp/routing-codex-${increment}-${fixtureID}`);
await mkdir(root);await writeFile(join(root,".agent-dock-fixture"),fixtureID);
for (const name of ["native", "project", "bin"]) await mkdir(join(root,name));
await mkdir(join(root,"project/.git"));
for (const artifact of artifactList) await copyFile(join(source,artifact.name),join(root,"bin",artifact.name));
const providerKey=`synthetic-route-provider-${randomUUID()}`,authKey=`synthetic-route-auth-${randomUUID()}`;
const secretList=[providerKey,authKey],resultMarker=`route-mcp-result-${randomUUID()}`;
const redact=text=>secretList.reduce((text,secret)=>text.replaceAll(secret,"<fixture-redacted>"),text);
await writeFile(join(root,"mcp.cjs"),`const fs=require('node:fs');require('node:readline').createInterface({input:process.stdin}).on('line',line=>{try{const message=JSON.parse(line);if(message.id===undefined)return;let result;
if(message.method==='initialize')result={protocolVersion:message.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'routing-native-fixture',version:'1.0.0'}};
else if(message.method==='tools/list')result={tools:[{name:'routing_probe',description:'Read-only routing diagnostic',inputSchema:{type:'object',properties:{},additionalProperties:false},annotations:{readOnlyHint:true,destructiveHint:false,openWorldHint:false}}]};
else if(message.method==='tools/call'){if(message.params.name!=='routing_probe')throw Error('unexpected tool');result={content:[{type:'text',text:${JSON.stringify(resultMarker)}}]};fs.appendFileSync(__dirname+'/mcp-calls.jsonl',JSON.stringify({phase:fs.readFileSync(__dirname+'/phase.txt','utf8'),name:message.params.name})+'\\n');}
else if(message.method==='ping')result={};else {process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:message.id,error:{code:-32601,message:'unknown method'}})+'\\n');return;}
process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:message.id,result})+'\\n');}catch{process.exitCode=1;}});`);
const requestList=[],phaseCounts=new Map();let serverError;
function respond(response,payload,tool){
 const suffix=randomUUID().replaceAll("-","");
 const item=tool?{id:`fc_${suffix}`,type:"function_call",call_id:`call_${suffix}`,name:tool.name,...(tool.namespace?{namespace:tool.namespace}:{}),arguments:"{}",status:"completed"}:{id:`msg_${suffix}`,type:"message",role:"assistant",status:"completed",content:[{type:"output_text",text:"agent-dock-routing-fixture-ok",annotations:[]}]};
 const completed={id:`resp_${suffix}`,object:"response",status:"completed",model:payload.model,output:[item],usage:{input_tokens:3,input_tokens_details:{cached_tokens:0},output_tokens:1,total_tokens:4}};
 if(!payload.stream){response.writeHead(200,{"content-type":"application/json"}).end(JSON.stringify(completed));return;}
 response.writeHead(200,{"content-type":"text/event-stream"});
 const eventList=[{type:"response.created",response:{...completed,status:"in_progress",output:[]}},{type:"response.output_item.added",output_index:0,item:tool?{...item,arguments:"",status:"in_progress"}:{...item,content:[],status:"in_progress"}},
 ...(tool?[{type:"response.function_call_arguments.delta",item_id:item.id,output_index:0,delta:"{}"},{type:"response.function_call_arguments.done",item_id:item.id,output_index:0,arguments:"{}"}]:[{type:"response.content_part.added",item_id:item.id,output_index:0,content_index:0,part:{type:"output_text",text:"",annotations:[]}},{type:"response.output_text.delta",item_id:item.id,output_index:0,content_index:0,delta:item.content[0].text},{type:"response.output_text.done",item_id:item.id,output_index:0,content_index:0,text:item.content[0].text},{type:"response.content_part.done",item_id:item.id,output_index:0,content_index:0,part:item.content[0]}]),
 {type:"response.output_item.done",output_index:0,item},{type:"response.completed",response:completed}];
 for(const event of eventList)response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);response.end();
}
const server=http.createServer(async(request,response)=>{
 try{
  const chunks=[];let size=0;for await(const chunk of request){size+=chunk.length;assert(size<=8*1024*1024);chunks.push(chunk);}
  assert.equal(new URL(request.url,"http://127.0.0.1").pathname,"/v1/responses");
  const phase=(await readFile(join(root,"phase.txt"),"utf8")).trim();
  const count=(phaseCounts.get(phase)??0)+1;phaseCounts.set(phase,count);assert(count<=3,"原生工具链未完成，不允许无限重试");
  const payload=JSON.parse(Buffer.concat(chunks).toString());
  const functionList=(payload.tools??[]).flatMap(tool=>tool.type==="namespace"?(tool.tools??[]).map(member=>({name:member.name,namespace:tool.name})):[{name:tool.name??tool.function?.name}]);
  const mcp=functionList.find(tool=>(tool.namespace?.startsWith("mcp__")&&tool.name==="routing_probe")||(tool.name?.startsWith("mcp__")&&tool.name.endsWith("__routing_probe")));
  const serialized=JSON.stringify({instructions:payload.instructions,input:payload.input});
  const observation={phase,path:"/v1/responses",providerKeyMatches:request.headers.authorization===`Bearer ${providerKey}`,noRouteHeader:request.headers["x-agent-dock-token"]===undefined,model:payload.model,stream:payload.stream===true,mcpDeclared:Boolean(mcp),mcpResultObserved:serialized.includes(resultMarker),userPromptObserved:serialized.includes("Original routing user prompt I402")};
  requestList.push(observation);assert(observation.providerKeyMatches&&observation.noRouteHeader&&mcp,"上游认证或工具声明不符合预期");
  respond(response,payload,observation.mcpResultObserved?undefined:mcp);
 }catch(error){serverError=redact(error.message);if(!response.headersSent)response.writeHead(500);response.end();}
});
await new Promise(done=>server.listen(0,"127.0.0.1",done));
const baseUrl=`http://127.0.0.1:${server.address().port}/v1`;
await writeFile(join(root,"native/config.toml"),`# Isolated native routing contract I402\nmodel="original-model"\nmodel_provider="agent_dock"\napproval_policy="never"\n[model_providers.agent_dock]\nname="Agent Dock"\nbase_url="${baseUrl}"\nwire_api="responses"\nexperimental_bearer_token="${providerKey}"\n[skills.bundled]\nenabled=false\n[unknown]\nkeep="original-user-setting"\n[mcp_servers.routing_fixture]\ncommand=${JSON.stringify(process.execPath)}\nargs=[${JSON.stringify(join(root,"mcp.cjs"))}]\nenabled=true\n`);
await writeFile(join(root,"native/auth.json"),JSON.stringify({OPENAI_API_KEY:authKey}));
await writeFile(join(root,"native/AGENTS.md"),"# User instructions\nOriginal routing user prompt I402\n");
const pathKey=Object.keys(process.env).find(name=>name.toUpperCase()==="PATH")??"PATH",pathList=[];
for(const directory of(process.env[pathKey]??"").split(delimiter).filter(Boolean)){
 const hasCodex=(await Promise.all(["codex.exe","codex.cmd","codex.bat"].map(async name=>{try{await access(join(directory,name));return true;}catch{return false;}}))).some(Boolean);
 if(!hasCodex)pathList.push(directory);
}
const environment=Object.fromEntries(["PATHEXT","SystemRoot","WINDIR","TEMP","TMP","USERPROFILE","APPDATA","LOCALAPPDATA","COMSPEC"].filter(name=>process.env[name]).map(name=>[name,process.env[name]]));
Object.assign(environment,{[pathKey]:[join(root,"bin"),...pathList].join(delimiter),CODEX_HOME:join(root,"native"),DO_NOT_TRACK:"1",NO_COLOR:"1",AGENT_DOCK_ROUTING_NATIVE_ROOT:root,AGENT_DOCK_ROUTING_NATIVE_URL:baseUrl,AGENT_DOCK_ROUTING_NATIVE_KEY:providerKey});
let report={increment,root,startedAt:new Date().toISOString(),artifactList,testBinary,testSha256:sha(await readFile(testBinary)),loopbackPort:server.address().port,remoteAccountUsed:false};
try{
 const child=spawn(testBinary,["--exact","tests::routing_takeover::native_codex::routing_native_codex_takeover_auth_stream_tools_restore_and_reopen","--ignored","--nocapture","--test-threads=1"],{env:environment,windowsHide:true,stdio:["ignore","pipe","pipe"]});
 report.testProcessId=child.pid;console.log(JSON.stringify({root,testProcessId:child.pid}));
 const chunks=[];child.stdout.on("data",chunk=>chunks.push(chunk));child.stderr.on("data",chunk=>chunks.push(chunk));
 const exitCode=await new Promise((done,reject)=>{child.once("error",reject);child.once("close",done);});
 await writeFile(join(root,"backend-output.txt"),redact(Buffer.concat(chunks).toString()));
 report={...report,exitCode,serverError,requestList};assert.equal(exitCode,0,`原生路由联合测试失败：${root}/backend-output.txt`);assert.equal(serverError,undefined);
 const backend=JSON.parse(await readFile(join(root,"backend-report.json"),"utf8"));
 assert(backend.originalConfigDecrypted&&backend.takeoverConfigDecrypted&&backend.routeTokenAbsentFromApp&&backend.restoreBeforeStop&&backend.reopenResume&&backend.authUnchanged&&backend.unmanagedConfigPreserved&&backend.tokenProjected&&backend.wrongTokenRejected&&backend.wrongPathRejected);
 assert.equal(backend.pendingCount,0);assert(backend.cleanedReferenceCount>0);
 const calls=(await readFile(join(root,"mcp-calls.jsonl"),"utf8")).trim().split("\n").map(line=>JSON.parse(line));
 for(const phase of backend.phaseList){const requests=requestList.filter(item=>item.phase===phase);assert.equal(requests.length,2,phase);assert(requests.every(item=>item.providerKeyMatches&&item.noRouteHeader&&item.stream&&item.mcpDeclared&&item.userPromptObserved&&item.model===(phase.startsWith("restored")?"original-model":"route-model")));assert(requests[1].mcpResultObserved);assert.equal(calls.filter(item=>item.phase===phase).length,1);}
 let scannedFileCount=0;const pending=[join(root,"app")];while(pending.length){const directory=pending.pop();for(const entry of await readdir(directory,{withFileTypes:true})){assert(!entry.isSymbolicLink());const file=join(directory,entry.name);if(entry.isDirectory())pending.push(file);else{const bytes=await readFile(file);assert(secretList.every(secret=>!bytes.includes(Buffer.from(secret))),"应用树发现合成凭据");scannedFileCount++;}}}
 report={...report,...backend,scannedFileCount,syntheticProviderSecretFound:false,mcpCallCount:calls.length,passed:true};
}catch(error){report={...report,passed:false,failure:redact(error.message)};process.exitCode=1;}
finally{report.finishedAt=new Date().toISOString();await writeFile(join(root,"report.json"),JSON.stringify(report,null,2));console.log(JSON.stringify(report,null,2));server.closeAllConnections();await new Promise(done=>server.close(done));}
