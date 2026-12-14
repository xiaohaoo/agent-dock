import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import http from "node:http";

// 复用I398已验明的Responses/MCP原生夹具协议；只记录布尔观测，不保存原始请求。
export async function writeDesktopMcp(root) {
await writeFile(join(root, "mcp.cjs"), `const fs=require('node:fs'),path=require('node:path');
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
try {const request=JSON.parse(line);if(request.id===undefined)return;let result;
if(request.method==='initialize')result={protocolVersion:request.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'project-native-fixture',version:'1.0.0'}};
else if(request.method==='tools/list')result={tools:[{name:'project_probe',description:'Project native MCP discovery I399',inputSchema:{type:'object',properties:{},additionalProperties:false},annotations:{readOnlyHint:true,destructiveHint:false,openWorldHint:false}}]};
else if(request.method==='tools/call'){
if(request.params.name!=='project_probe')throw Error('invalid tool');
const identity=JSON.parse(fs.readFileSync(path.join(__dirname,'identity.json'),'utf8'));
if(!/^[a-f0-9-]{36}$/.test(identity.skillId))throw Error('invalid skill');
const body=fs.readFileSync(path.join(__dirname,'native/skills','agent-dock-'+identity.skillId,'参考资料/说明.md'),'utf8');
result={content:[{type:'text',text:'project-native-mcp-result-I399 '+body}]};
fs.appendFileSync(path.join(__dirname,'mcp-calls.jsonl'),JSON.stringify({phase:fs.readFileSync(path.join(__dirname,'phase.txt'),'utf8'),method:request.method,name:request.params.name,resourceOriginalObserved:body==='project-native-resource-original-I399',resourceUpdatedObserved:body==='project-native-resource-updated-I399'})+'\\n');
} else if(request.method==='ping')result={};
else {process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,error:{code:-32601,message:'unknown method'}})+'\\n');return;}
process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\\n');
}catch {process.exitCode=1;}});
`);

}

export async function startDesktopModel(root, key, redact) {
const requestList = [], phaseCounts = new Map();
let serverError;
function respond(response, payload, tool) {
  const suffix = randomUUID().replaceAll("-", "");
  const item = tool ? { id: `fc_${suffix}`, type: "function_call", call_id: `call_${suffix}`, name: tool.name, ...(tool.namespace ? { namespace: tool.namespace } : {}), arguments: "{}", status: "completed" }
    : { id: `msg_${suffix}`, type: "message", role: "assistant", status: "completed", content: [{ type: "output_text", text: "agent-dock-project-fixture-ok", annotations: [] }] };
  const completed = { id: `resp_${suffix}`, object: "response", status: "completed", model: "fixture-project-model", output: [item], usage: { input_tokens: 3, input_tokens_details: { cached_tokens: 0 }, output_tokens: 1, total_tokens: 4 } };
  if (!payload.stream) { response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(completed)); return; }
  response.writeHead(200, { "content-type": "text/event-stream" });
  const events = [
    { type: "response.created", response: { ...completed, status: "in_progress", output: [] } },
    { type: "response.output_item.added", output_index: 0, item: tool ? { ...item, arguments: "", status: "in_progress" } : { ...item, content: [], status: "in_progress" } },
    ...(tool ? [
      { type: "response.function_call_arguments.delta", item_id: item.id, output_index: 0, delta: "{}" },
      { type: "response.function_call_arguments.done", item_id: item.id, output_index: 0, arguments: "{}" },
    ] : [
      { type: "response.content_part.added", item_id: item.id, output_index: 0, content_index: 0, part: { type: "output_text", text: "", annotations: [] } },
      { type: "response.output_text.delta", item_id: item.id, output_index: 0, content_index: 0, delta: item.content[0].text },
      { type: "response.output_text.done", item_id: item.id, output_index: 0, content_index: 0, text: item.content[0].text },
      { type: "response.content_part.done", item_id: item.id, output_index: 0, content_index: 0, part: item.content[0] },
    ]),
    { type: "response.output_item.done", output_index: 0, item },
    { type: "response.completed", response: completed },
  ];
  for (const event of events) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
  response.end();
}

const server = http.createServer(async (request, response) => {
  try {
    const chunks = []; let size = 0;
    for await (const chunk of request) { size += chunk.length; if (size > 8 * 1024 * 1024) { response.writeHead(413).end(); return; } chunks.push(chunk); }
    if (new URL(request.url, "http://127.0.0.1").pathname !== "/v1/responses") { response.writeHead(404).end(); return; }
    const payload = JSON.parse(Buffer.concat(chunks).toString()), phase = (await readFile(join(root, "phase.txt"), "utf8")).trim();
    const count = (phaseCounts.get(phase) ?? 0) + 1; phaseCounts.set(phase, count); assert(count <= 5, "MCP工具链未完成");
    const text = JSON.stringify({ instructions: payload.instructions, input: payload.input });
    const declaredToolNameList = (payload.tools ?? []).map(tool => tool.name ?? tool.function?.name).filter(Boolean);
    const functionList = (payload.tools ?? []).flatMap(tool => tool.type === "namespace" ? (tool.tools ?? []).map(member => ({ name: member.name, namespace: tool.name })) : [{ name: tool.name ?? tool.function?.name }]);
    const mcp = functionList.find(tool => (tool.namespace?.startsWith("mcp__") && tool.name === "project_probe") || (tool.name?.startsWith("mcp__") && tool.name.endsWith("__project_probe")));
    const observation = {
      phase, keyMatches: request.headers.authorization === `Bearer ${key}`, model: payload.model,
      originalPromptObserved: text.includes("Original user prompt I399"), promptObserved: text.includes("Project managed prompt I399"),
      descriptionObserved: text.includes("Project native skill discovery I399"), bodyObserved: text.includes("Project native skill body I399"),
      resourceOriginalObserved: text.includes("project-native-resource-original-I399"), resourceUpdatedObserved: text.includes("project-native-resource-updated-I399"),
      mcpDeclared: Boolean(mcp), mcpResultObserved: text.includes("project-native-mcp-result-I399"), declaredToolNameList,
      mcpShapeList: (payload.tools ?? []).filter(tool => tool.name?.startsWith("mcp__")).map(tool => ({ type: tool.type, keys: Object.keys(tool), members: (tool.tools ?? []).map(member => ({ type: member.type, name: member.name })) })),
    };
    const requestedTool = phase !== "disabled" && !observation.mcpResultObserved ? mcp : undefined;
    requestList.push({ ...observation, requestedTool: requestedTool ?? null });
    if (phase !== "disabled") assert(mcp && observation.bodyObserved, "CLI未加载Skill正文或发现MCP工具");
    respond(response, payload, requestedTool);
  } catch (error) { serverError = redact(error.message); response.writeHead(500).end(); }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
return {
  baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
  requestList,
  get serverError() { return serverError; },
  async close() { server.closeAllConnections(); await new Promise(done => server.close(done)); },
};
}
