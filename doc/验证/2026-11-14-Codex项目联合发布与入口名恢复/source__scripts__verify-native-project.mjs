import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, copyFile, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { delimiter, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 运行前必须提供已编译测试程序；真实CLI固定摘要，不接触用户账号或默认工具目录。
const testBinary = resolve(process.argv[2] ?? "src-tauri/target/debug/deps/tauri_app_lib-93539bb6d483a727.exe");
const executable = resolve(".playwright-mcp/native-skills-1d2ef401-1801-4697-9402-1c29628da1cf/bin/claude.exe");
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const executableSha256 = sha(await readFile(executable));
assert.equal(executableSha256, "af5bf1f1b2aadffc768eccd787084c6fdf9ba81624cbe96c1c6d9ac1a1550231");
const testSha256 = sha(await readFile(testBinary));
const uuid = randomUUID(), root = resolve(`.playwright-mcp/project-native-I397-${uuid}`);
await mkdir(root);
await writeFile(join(root, ".agent-dock-fixture"), uuid);
for (const name of ["native", "project", "bin"]) await mkdir(join(root, name));
await copyFile(executable, join(root, "bin/claude.exe"));
const secret = `synthetic-project-${randomUUID()}`;
const originalSecret = `synthetic-original-${randomUUID()}`;
const requestList = [], phaseCounts = new Map();
let serverError;

// 原生MCP进程通过标准JSON-RPC握手提供固定工具，调用结果由CLI带回后续模型请求。
await writeFile(join(root, "mcp.cjs"), `const readline=require('node:readline');
const fs=require('node:fs');const path=require('node:path');
readline.createInterface({input:process.stdin}).on('line',line=>{
try { const request=JSON.parse(line); if(request.id===undefined)return;
let result;
if(request.method==='initialize')result={protocolVersion:request.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'project-native-fixture',version:'1.0.0'}};
else if(request.method==='tools/list')result={tools:[{name:'project_probe',description:'Project native MCP discovery I397',inputSchema:{type:'object',properties:{},additionalProperties:false}}]};
else if(request.method==='tools/call'){result={content:[{type:'text',text:'project-native-mcp-result-I397'}]};fs.appendFileSync(path.join(__dirname,'mcp-calls.jsonl'),JSON.stringify({phase:fs.readFileSync(path.join(__dirname,'phase.txt'),'utf8'),method:request.method,name:request.params.name})+'\\n');}
else if(request.method==='ping')result={};
else {process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,error:{code:-32601,message:'unknown method'}})+'\\n');return;}
process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\\n');
}catch{process.exitCode=1;}});
`);

function respond(response, payload, content) {
  const tool = content.type === "tool_use";
  const message = { id: `msg_${randomUUID().replaceAll("-", "")}`, type: "message", role: "assistant", model: "fixture-project-model", content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 3, output_tokens: 0 } };
  if (!payload.stream) {
    response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ ...message, content: [content], stop_reason: tool ? "tool_use" : "end_turn" }));
    return;
  }
  response.writeHead(200, { "content-type": "text/event-stream" });
  const events = [
    { type: "message_start", message },
    { type: "content_block_start", index: 0, content_block: tool ? { ...content, input: {} } : { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: tool ? { type: "input_json_delta", partial_json: JSON.stringify(content.input) } : { type: "text_delta", text: content.text } },
    { type: "content_block_stop", index: 0 },
    { type: "message_delta", delta: { stop_reason: tool ? "tool_use" : "end_turn", stop_sequence: null }, usage: { output_tokens: 1 } },
    { type: "message_stop" },
  ];
  for (const event of events) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
  response.end();
}

const server = http.createServer(async (request, response) => {
  try {
    let bytes = 0; const chunks = [];
    for await (const chunk of request) {
      bytes += chunk.length;
      if (bytes > 8 * 1024 * 1024) { response.writeHead(413).end(); return; }
      chunks.push(chunk);
    }
    const pathname = new URL(request.url, "http://127.0.0.1").pathname;
    if (pathname.endsWith("/count_tokens")) { response.writeHead(200, { "content-type": "application/json" }).end('{"input_tokens":3}'); return; }
    if (pathname !== "/v1/messages") { response.writeHead(404).end(); return; }
    const payload = JSON.parse(Buffer.concat(chunks).toString());
    const phase = (await readFile(join(root, "phase.txt"), "utf8")).trim();
    const identity = JSON.parse(await readFile(join(root, "identity.json"), "utf8"));
    const count = (phaseCounts.get(phase) ?? 0) + 1; phaseCounts.set(phase, count);
    assert(count <= 8, "模型请求未按预期完成工具链");
    const text = JSON.stringify({ system: payload.system, messages: payload.messages, tools: payload.tools });
    const mcpName = `mcp__agent-dock-${identity.mcpId}__project_probe`;
    const observation = {
      phase, keyMatches: request.headers["x-api-key"] === secret, model: payload.model,
      originalPromptObserved: text.includes("Original user prompt I397"),
      promptObserved: text.includes("Project managed prompt I397"),
      descriptionObserved: text.includes("Project native skill discovery I397"),
      bodyObserved: text.includes("Project native skill body I397"),
      resourceOriginalObserved: text.includes("project-native-resource-original-I397"),
      resourceUpdatedObserved: text.includes("project-native-resource-updated-I397"),
      mcpDeclared: payload.tools?.some(tool => tool.name === mcpName) ?? false,
      mcpResultObserved: text.includes("project-native-mcp-result-I397"),
      toolErrors: (payload.messages ?? []).flatMap(message => Array.isArray(message.content) ? message.content : []).filter(block => block.type === "tool_result" && block.is_error).map(block => JSON.stringify(block.content).replaceAll(secret, "<fixture-redacted>").replaceAll(originalSecret, "<fixture-redacted>").slice(0, 1000)),
    };
    let content = { type: "text", text: "agent-dock-project-fixture-ok" };
    if (phase !== "disabled") {
      if (!observation.bodyObserved) content = { type: "tool_use", id: `toolu_${randomUUID()}`, name: "Skill", input: { skill: "project-native-fixture" } };
      else if (!(observation.resourceOriginalObserved || observation.resourceUpdatedObserved)) content = { type: "tool_use", id: `toolu_${randomUUID()}`, name: "Read", input: { file_path: join(root, "native/skills", `agent-dock-${identity.skillId}`, "参考资料/说明.md") } };
      else if (!observation.mcpResultObserved) {
        assert(observation.mcpDeclared, "CLI未发现受管MCP工具");
        content = { type: "tool_use", id: `toolu_${randomUUID()}`, name: mcpName, input: {} };
      }
    }
    if (observation.toolErrors.length) content = { type: "text", text: "agent-dock-project-fixture-failed" };
    requestList.push({ ...observation, requestedTool: content.name ?? null });
    respond(response, payload, content);
  } catch (error) {
    serverError = error.message.replaceAll(secret, "<fixture-redacted>").replaceAll(originalSecret, "<fixture-redacted>");
    response.writeHead(500).end();
  }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
const baseUrl = `http://127.0.0.1:${server.address().port}`;
await writeFile(join(root, "native/settings.json"), JSON.stringify({ env: { ANTHROPIC_BASE_URL: baseUrl, ANTHROPIC_MODEL: "original-fixture-model", ANTHROPIC_API_KEY: originalSecret, ANTHROPIC_AUTH_TOKEN: "", KEEP: "original-user-setting" }, permissions: { allow: ["Skill", "Read", "mcp__*"] }, spinnerTipsEnabled: false }));
await writeFile(join(root, "native/.claude.json"), JSON.stringify({ hasCompletedOnboarding: true, unknownI397: [true, null], mcpServers: {} }));
await writeFile(join(root, "native/CLAUDE.md"), "# User instructions\r\nOriginal user prompt I397\r\n");
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH", pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const containsClaude = (await Promise.all(["claude.exe", "claude.cmd", "claude.bat"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!containsClaude) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [join(root, "bin"), ...pathList].join(delimiter), CLAUDE_CONFIG_DIR: join(root, "native"), AGENT_DOCK_PROJECT_NATIVE_ROOT: root, AGENT_DOCK_PROJECT_NATIVE_URL: baseUrl, AGENT_DOCK_PROJECT_NATIVE_KEY: secret, AGENT_DOCK_PROJECT_NODE: process.execPath, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1", DISABLE_TELEMETRY: "1", DISABLE_ERROR_REPORTING: "1" });
let report = { increment: "I397", root, startedAt: new Date().toISOString(), executableSha256, testSha256, testBinary, remoteAccountUsed: false };
try {
  const child = spawn(testBinary, ["--exact", "tests::project_snapshot::project_projection::native_claude::project_native_claude_joint_publication_reopens_and_rolls_back_unicode_resources", "--ignored", "--nocapture", "--test-threads=1"], { env: environment, windowsHide: true });
  report.testProcessId = child.pid;
  console.log(JSON.stringify({ root, testProcessId: child.pid }));
  const chunks = [];
  child.stdout.on("data", chunk => chunks.push(chunk)); child.stderr.on("data", chunk => chunks.push(chunk));
  const exitCode = await new Promise((done, reject) => { child.once("error", reject); child.once("close", done); });
  const output = Buffer.concat(chunks).toString().replaceAll(secret, "<fixture-redacted>").replaceAll(originalSecret, "<fixture-redacted>");
  await writeFile(join(root, "backend-output.txt"), output);
  report = { ...report, exitCode, serverError, requestList };
  assert.equal(exitCode, 0, `原生联合测试失败，检查${root}/backend-output.txt`);
  assert.equal(serverError, undefined);
  const backend = JSON.parse(await readFile(join(root, "backend-report.json"), "utf8"));
  assert(backend.originalConfigDecrypted && backend.productionAuthorization);
  assert(backend.keychainCleanedCount > 0); assert.equal(backend.pendingCount, 0);
  assert(requestList.every(item => item.keyMatches && item.model === "fixture-project-model" && item.originalPromptObserved));
  for (const phase of ["enabled", "updated", "rolled_back", "reenabled"]) {
    const items = requestList.filter(item => item.phase === phase);
    assert(items.some(item => item.descriptionObserved && item.promptObserved && item.mcpDeclared), phase);
    assert(items.some(item => item.bodyObserved && item.mcpResultObserved), phase);
    assert(items.some(item => phase === "enabled" ? item.resourceOriginalObserved : item.resourceUpdatedObserved), phase);
  }
  const disabled = requestList.filter(item => item.phase === "disabled");
  assert(disabled.length && disabled.every(item => !item.descriptionObserved && !item.promptObserved && !item.bodyObserved && !item.mcpDeclared));
  let scannedFileCount = 0;
  const pending = [join(root, "app")];
  while (pending.length) {
    const directory = pending.pop();
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      const file = join(directory, entry.name); assert(!entry.isSymbolicLink());
      if (entry.isDirectory()) pending.push(file);
      else { const bytes = await readFile(file); assert(!bytes.includes(Buffer.from(secret)) && !bytes.includes(Buffer.from(originalSecret)), "应用目录泄露合成凭据"); scannedFileCount++; }
    }
  }
  report = { ...report, ...backend, scannedFileCount, syntheticSecretFound: false, passed: true };
} catch (error) {
  report = { ...report, passed: false, failure: error.message.replaceAll(secret, "<fixture-redacted>").replaceAll(originalSecret, "<fixture-redacted>") };
  process.exitCode = 1;
} finally {
  report.finishedAt = new Date().toISOString();
  await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2));
  console.log(JSON.stringify(report, null, 2));
  server.closeAllConnections(); await new Promise(done => server.close(done));
}
