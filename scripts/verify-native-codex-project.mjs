import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, copyFile, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { delimiter, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 固定官方三件套、随机CODEX_HOME和回环模型，不接触用户账号或原生目录。
const testBinary = resolve(process.argv[2] ?? "src-tauri/target/debug/deps/tauri_app_lib-93539bb6d483a727.exe");
const source = resolve(".playwright-mcp/session-native-I392-codex-bin");
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const release = JSON.parse(await readFile(".playwright-mcp/cli-native-source/official-release.json", "utf8"));
assert.equal(release.tag_name, "rust-v0.162.1"); assert(!release.draft && !release.prerelease);
const artifactList = [];
for (const name of ["codex", "codex-command-runner", "codex-windows-sandbox-setup"]) {
  const bytes = await readFile(join(source, `${name}.exe`));
  const asset = release.assets.find(item => item.name === `${name}-x86_64-pc-windows-msvc.exe`);
  assert(asset && asset.size === bytes.length && asset.digest === `sha256:${sha(bytes)}`);
  assert.equal(asset.browser_download_url, `https://github.com/openai/codex/releases/download/rust-v0.162.1/${asset.name}`);
  artifactList.push({ name: `${name}.exe`, sha256: sha(bytes), bytes: bytes.length, url: asset.browser_download_url });
}
const uuid = randomUUID(), root = resolve(`.playwright-mcp/project-codex-I398-${uuid}`);
await mkdir(root); await writeFile(join(root, ".agent-dock-fixture"), uuid);
for (const name of ["native", "project", "bin"]) await mkdir(join(root, name));
await mkdir(join(root, "project/.git"));
for (const artifact of artifactList) await copyFile(join(source, artifact.name), join(root, "bin", artifact.name));
const key = `synthetic-codex-project-${randomUUID()}`, originalKey = `synthetic-codex-original-${randomUUID()}`, authKey = `synthetic-codex-auth-${randomUUID()}`;
const secrets = [key, originalKey, authKey], requestList = [], phaseCounts = new Map();
const redact = text => secrets.reduce((text, secret) => text.replaceAll(secret, "<fixture-redacted>"), text);
let serverError;

// MCP从已经发布的中文目标读取资源，结果须由真实CLI带回下一次模型请求。
await writeFile(join(root, "mcp.cjs"), `const fs=require('node:fs'),path=require('node:path');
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
fs.appendFileSync(path.join(__dirname,'mcp-calls.jsonl'),JSON.stringify({phase:fs.readFileSync(path.join(__dirname,'phase.txt'),'utf8'),method:request.method,name:request.params.name,resourceOriginalObserved:body==='project-native-resource-original-I398',resourceUpdatedObserved:body==='project-native-resource-updated-I398'})+'\\n');
} else if(request.method==='ping')result={};
else {process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,error:{code:-32601,message:'unknown method'}})+'\\n');return;}
process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\\n');
}catch {process.exitCode=1;}});
`);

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
      originalPromptObserved: text.includes("Original user prompt I398"), promptObserved: text.includes("Project managed prompt I398"),
      descriptionObserved: text.includes("Project native skill discovery I398"), bodyObserved: text.includes("Project native skill body I398"),
      resourceOriginalObserved: text.includes("project-native-resource-original-I398"), resourceUpdatedObserved: text.includes("project-native-resource-updated-I398"),
      mcpDeclared: Boolean(mcp), mcpResultObserved: text.includes("project-native-mcp-result-I398"), declaredToolNameList,
      mcpShapeList: (payload.tools ?? []).filter(tool => tool.name?.startsWith("mcp__")).map(tool => ({ type: tool.type, keys: Object.keys(tool), members: (tool.tools ?? []).map(member => ({ type: member.type, name: member.name })) })),
    };
    const requestedTool = phase !== "disabled" && !observation.mcpResultObserved ? mcp : undefined;
    requestList.push({ ...observation, requestedTool: requestedTool ?? null });
    if (phase !== "disabled") assert(mcp && observation.bodyObserved, "CLI未加载Skill正文或发现MCP工具");
    respond(response, payload, requestedTool);
  } catch (error) { serverError = redact(error.message); response.writeHead(500).end(); }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
const baseUrl = `http://127.0.0.1:${server.address().port}/v1`;
await writeFile(join(root, "native/config.toml"), `# Preserve isolated original comment I398\nmodel="original-fixture-model"\nmodel_provider="agent_dock"\napproval_policy="never"\n[model_providers.agent_dock]\nname="Agent Dock"\nbase_url="${baseUrl}"\nwire_api="responses"\nexperimental_bearer_token="${originalKey}"\n[skills.bundled]\nenabled=false\n[unknown]\nkeep="original-user-setting"\n`);
await writeFile(join(root, "native/auth.json"), JSON.stringify({ OPENAI_API_KEY: authKey }));
await writeFile(join(root, "native/AGENTS.md"), "# User instructions\r\nOriginal user prompt I398\r\n");
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH", pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const hasCodex = (await Promise.all(["codex.exe", "codex.cmd", "codex.bat"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!hasCodex) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [join(root, "bin"), ...pathList].join(delimiter), CODEX_HOME: join(root, "native"), DO_NOT_TRACK: "1", NO_COLOR: "1", AGENT_DOCK_PROJECT_NATIVE_ROOT: root, AGENT_DOCK_PROJECT_NATIVE_URL: baseUrl, AGENT_DOCK_PROJECT_NATIVE_KEY: key, AGENT_DOCK_PROJECT_NODE: process.execPath });
let report = { increment: "I398", root, startedAt: new Date().toISOString(), artifactList, testBinary, testSha256: sha(await readFile(testBinary)), remoteAccountUsed: false };
try {
  // Codex会读取非TTY标准输入；无输入夹具必须关闭继承管道，避免在模型请求前等待EOF。
  const child = spawn(testBinary, ["--exact", "tests::project_snapshot::project_projection::native_codex::project_native_codex_joint_publication_reopens_and_rolls_back_unicode_resources", "--ignored", "--nocapture", "--test-threads=1"], { env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  report.testProcessId = child.pid; console.log(JSON.stringify({ root, testProcessId: child.pid }));
  const chunks = []; child.stdout.on("data", chunk => chunks.push(chunk)); child.stderr.on("data", chunk => chunks.push(chunk));
  const exitCode = await new Promise((done, reject) => { child.once("error", reject); child.once("close", done); });
  await writeFile(join(root, "backend-output.txt"), redact(Buffer.concat(chunks).toString()));
  report = { ...report, exitCode, serverError, requestList };
  assert.equal(exitCode, 0, `原生Codex联合测试失败，检查${root}/backend-output.txt`); assert.equal(serverError, undefined);
  const backend = JSON.parse(await readFile(join(root, "backend-report.json"), "utf8"));
  assert(backend.originalConfigDecrypted && backend.authUnchanged && backend.nativeSharedRootAbsent && backend.productionAuthorization);
  assert(backend.keychainCleanedCount > 0 && backend.pendingCount === 0);
  assert(requestList.every(item => item.keyMatches && item.model === "fixture-project-model" && item.originalPromptObserved));
  const calls = (await readFile(join(root, "mcp-calls.jsonl"), "utf8")).trim().split("\n").map(line => JSON.parse(line));
  for (const phase of ["enabled", "updated", "rolled_back", "reenabled"]) {
    const items = requestList.filter(item => item.phase === phase);
    assert(items.length === 2 && items.every(item => item.descriptionObserved && item.bodyObserved && item.promptObserved && item.mcpDeclared), phase);
    assert(items.some(item => item.mcpResultObserved && (phase === "enabled" ? item.resourceOriginalObserved : item.resourceUpdatedObserved)), phase);
    assert(calls.some(item => item.phase === phase && (phase === "enabled" ? item.resourceOriginalObserved : item.resourceUpdatedObserved)), phase);
  }
  const disabled = requestList.filter(item => item.phase === "disabled");
  assert(disabled.length === 1 && disabled.every(item => !item.descriptionObserved && !item.bodyObserved && !item.promptObserved && !item.mcpDeclared));
  assert(!calls.some(item => item.phase === "disabled"));
  let scannedFileCount = 0; const pending = [join(root, "app")];
  while (pending.length) {
    const directory = pending.pop();
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      assert(!entry.isSymbolicLink()); const file = join(directory, entry.name);
      if (entry.isDirectory()) pending.push(file);
      else { const bytes = await readFile(file); assert(secrets.every(secret => !bytes.includes(Buffer.from(secret))), "应用目录泄露合成凭据"); scannedFileCount++; }
    }
  }
  report = { ...report, ...backend, scannedFileCount, syntheticSecretFound: false, mcpCallCount: calls.length, passed: true };
} catch (error) { report = { ...report, passed: false, failure: redact(error.message) }; process.exitCode = 1; }
finally {
  report.finishedAt = new Date().toISOString(); await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2)); console.log(JSON.stringify(report, null, 2));
  server.closeAllConnections(); await new Promise(done => server.close(done));
}
