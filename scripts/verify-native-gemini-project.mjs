import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { delimiter, dirname, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 精确固定官方入口和 Node 22；原生文件仅创建于本轮随机隔离目录。
const testBinary = resolve(process.argv[2]);
const entry = resolve(process.argv[3]);
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
assert.equal(process.version, "v22.21.1");
assert.equal(sha(await readFile(process.execPath)), "471961cb355311c9a9dd8ba417eca8269ead32a2231653084112554cda52e8b3");
assert.equal(sha(await readFile(entry)), "ab113d84c8f1692fd6c95081366718897876d8664328c7bf0ccf9437d688145f");
assert.equal(JSON.parse(await readFile(join(dirname(entry), "../package.json"), "utf8")).version, "0.64.0");
const uuid = randomUUID(), root = resolve(`.playwright-mcp/project-gemini-I400-${uuid}`);
const home = join(root, "home"), native = join(home, ".gemini");
await mkdir(native, { recursive: true }); await mkdir(join(root, "project/.git"), { recursive: true });
await writeFile(join(root, ".agent-dock-fixture"), uuid);
const key = `synthetic-gemini-project-${randomUUID()}`, originalKey = `synthetic-gemini-original-${randomUUID()}`;
const secrets = [key, originalKey];
const redact = text => secrets.reduce((value, secret) => value.replaceAll(secret, "<fixture-redacted>"), text);
const requestList = [], phaseCounts = new Map();
let serverError;

// 只读 MCP 从实际发布的 Skill 资源读取，不能用固定返回值代替文件协作。
await writeFile(join(root, "mcp.cjs"), `const fs=require('node:fs'),path=require('node:path');
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
try{const request=JSON.parse(line);fs.appendFileSync(path.join(__dirname,'mcp-events.jsonl'),JSON.stringify({method:request.method})+'\\n');if(request.id===undefined)return;let result;
if(request.method==='initialize')result={protocolVersion:request.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'project-native-fixture',version:'1.0.0'}};
else if(request.method==='tools/list')result={tools:[{name:'probe',description:'Project native MCP discovery I400',inputSchema:{type:'object',properties:{},additionalProperties:false},annotations:{readOnlyHint:true,destructiveHint:false,openWorldHint:false}}]};
else if(request.method==='tools/call'){
if(request.params.name!=='probe')throw Error('invalid tool');
const identity=JSON.parse(fs.readFileSync(path.join(__dirname,'identity.json'),'utf8'));
if(!/^[a-f0-9-]{36}$/.test(identity.skillId))throw Error('invalid skill');
const body=fs.readFileSync(path.join(__dirname,'home/.gemini/skills','agent-dock-'+identity.skillId,'参考资料/说明.md'),'utf8');
result={content:[{type:'text',text:'project-native-mcp-result-I400 '+body}]};
fs.appendFileSync(path.join(__dirname,'mcp-calls.jsonl'),JSON.stringify({phase:fs.readFileSync(path.join(__dirname,'phase.txt'),'utf8'),resourceOriginalObserved:body==='project-native-resource-original-I400',resourceUpdatedObserved:body==='project-native-resource-updated-I400'})+'\\n');
}else if(request.method==='ping')result={};else{process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,error:{code:-32601,message:'unknown method'}})+'\\n');return;}
process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\\n');
}catch{process.exitCode=1;}});
`);
const server = http.createServer(async (request, response) => {
  try {
    const chunks = []; let size = 0;
    for await (const chunk of request) { size += chunk.length; if (size > 8 * 1024 * 1024) { response.writeHead(413).end(); return; } chunks.push(chunk); }
    const pathname = new URL(request.url, "http://127.0.0.1").pathname;
    if (pathname.endsWith(":countTokens")) { response.writeHead(200, { "content-type": "application/json" }).end('{"totalTokens":3}'); return; }
    if (!pathname.endsWith(":generateContent") && !pathname.endsWith(":streamGenerateContent")) { response.writeHead(404).end(); return; }
    const payload = JSON.parse(Buffer.concat(chunks).toString()), phase = (await readFile(join(root, "phase.txt"), "utf8")).trim();
    const count = (phaseCounts.get(phase) ?? 0) + 1; phaseCounts.set(phase, count); assert(count <= 6, "原生工具链未完成");
    const text = JSON.stringify({ systemInstruction: payload.systemInstruction, contents: payload.contents });
    const toolNameList = (payload.tools ?? []).flatMap(tool => tool.functionDeclarations ?? []).map(tool => tool.name);
    const mcp = toolNameList.find(name => name === "probe" || name.endsWith("_probe"));
    const observation = {
      phase, path: pathname, keyMatches: request.headers["x-goog-api-key"] === key,
      modelMatches: pathname.includes("/models/gemini-2.5-flash:"),
      originalPromptObserved: text.includes("Original user prompt I400"), promptObserved: text.includes("Project managed prompt I400"),
      descriptionObserved: text.includes("Project native skill discovery I400"), bodyObserved: text.includes("Project native skill body I400"),
      mcpDeclared: Boolean(mcp), activationOffered: toolNameList.includes("activate_skill"),
      resourceOriginalObserved: text.includes("project-native-resource-original-I400"), resourceUpdatedObserved: text.includes("project-native-resource-updated-I400"),
      mcpResultObserved: text.includes("project-native-mcp-result-I400"), toolNameList,
    };
    requestList.push(observation);
    await writeFile(join(root, "request-report.json"), JSON.stringify(requestList, null, 2));
    let invocation;
    if (phase !== "disabled") {
      assert(mcp && observation.descriptionObserved, "原生CLI未发现项目Skill/MCP");
      if (!observation.bodyObserved) {
        assert(observation.activationOffered); invocation = { name: "activate_skill", args: { name: "project-native-fixture" } };
      } else if (!observation.mcpResultObserved) invocation = { name: mcp, args: {} };
    }
    observation.requestedTool = invocation?.name ?? null;
    const parts = invocation ? [{ functionCall: invocation }] : [{ text: "agent-dock-project-fixture-ok" }];
    const message = { candidates: [{ content: { role: "model", parts }, finishReason: "STOP", index: 0 }], usageMetadata: { promptTokenCount: 3, candidatesTokenCount: 1, totalTokenCount: 4 }, modelVersion: "gemini-2.5-flash" };
    const streaming = pathname.endsWith(":streamGenerateContent");
    response.writeHead(200, { "content-type": streaming ? "text/event-stream" : "application/json" }).end(streaming ? `data: ${JSON.stringify(message)}\n\n` : JSON.stringify(message));
  } catch (error) { serverError = redact(error.message); response.writeHead(500).end(); }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
const baseUrl = `http://127.0.0.1:${server.address().port}`;
// 只读工具自动批准是测试预置；产品投影不得修改原生权限。
const settings = { security: { auth: { selectedType: "oauth-personal" }, folderTrust: { enabled: false } }, telemetry: { enabled: false }, privacy: { usageStatisticsEnabled: false }, tools: { core: ["activate_skill"], allowed: ["activate_skill", "mcp_*"] }, hooksConfig: { enabled: false }, mcpServers: {}, general: { enableAutoUpdate: false }, unknown: { keep: "original-user-setting" } };
await writeFile(join(native, "settings.json"), JSON.stringify(settings));
await writeFile(join(native, ".env"), `# Preserve isolated original comment I400\nGEMINI_API_KEY='${originalKey}'\nGOOGLE_GEMINI_BASE_URL='${baseUrl}'\nGEMINI_MODEL='original-fixture-model'\nFIXTURE_USER_SETTING='original-user-setting'\n`);
await writeFile(join(native, "GEMINI.md"), "# User instructions\r\nOriginal user prompt I400\r\n");
await writeFile(join(root, "system.json"), "{}");
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH", pathList = [];
const launcher = resolve(dirname(entry), "../../../.bin"); await access(join(launcher, "gemini.cmd"));
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const found = (await Promise.all(["gemini.exe", "gemini.cmd", "gemini.bat"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!found) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [launcher, dirname(process.execPath), ...pathList].join(delimiter), GEMINI_CLI_HOME: home, GEMINI_CLI_NO_RELAUNCH: "1", GEMINI_CLI_SYSTEM_SETTINGS_PATH: join(root, "system.json"), GEMINI_CLI_SYSTEM_DEFAULTS_PATH: join(root, "system.json"), DO_NOT_TRACK: "1", NO_COLOR: "1", AGENT_DOCK_PROJECT_NATIVE_ROOT: root, AGENT_DOCK_PROJECT_NATIVE_URL: baseUrl, AGENT_DOCK_PROJECT_NATIVE_KEY: key, AGENT_DOCK_PROJECT_NODE: process.execPath, AGENT_DOCK_PROJECT_GEMINI_ENTRY: entry });
let report = { increment: "I400", root, startedAt: new Date().toISOString(), testBinary, testSha256: sha(await readFile(testBinary)), entrySha256: sha(await readFile(entry)), nodeSha256: sha(await readFile(process.execPath)), nodeVersion: process.version, geminiVersion: "0.64.0", remoteAccountUsed: false, loopbackPort: server.address().port };
try {
  const child = spawn(testBinary, ["--exact", "tests::project_snapshot::project_projection::native_gemini::project_native_gemini_cli_joint_publication_reopens_and_rolls_back_unicode_resources", "--ignored", "--nocapture", "--test-threads=1"], { env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  report.testProcessId = child.pid; console.log(JSON.stringify({ root, testProcessId: child.pid }));
  const chunks = []; child.stdout.on("data", chunk => chunks.push(chunk)); child.stderr.on("data", chunk => chunks.push(chunk));
  const exitCode = await new Promise((done, reject) => { child.once("error", reject); child.once("close", done); });
  await writeFile(join(root, "backend-output.txt"), redact(Buffer.concat(chunks).toString()));
  report = { ...report, exitCode, serverError, requestList };
  assert.equal(exitCode, 0, `原生Gemini联合测试失败，检查${root}/backend-output.txt`); assert.equal(serverError, undefined);
  const backend = JSON.parse(await readFile(join(root, "backend-report.json"), "utf8"));
  assert(backend.originalConfigDecrypted && backend.unmanagedSettingsPreserved && backend.nativeAliasRootAbsent && backend.productionAuthorization);
  assert.deepEqual(backend.decryptedSourceList, ["gemini_cli.config", "gemini_cli.auth_settings"]);
  assert(backend.keychainCleanedCount > 0 && backend.pendingCount === 0);
  assert(requestList.every(item => item.keyMatches && item.modelMatches && item.originalPromptObserved));
  const calls = (await readFile(join(root, "mcp-calls.jsonl"), "utf8")).trim().split("\n").map(line => JSON.parse(line));
  for (const phase of ["enabled", "updated", "rolled_back", "reenabled"]) {
    const items = requestList.filter(item => item.phase === phase);
    assert(items.length === 3 && items.every(item => item.descriptionObserved && item.promptObserved && item.mcpDeclared), phase);
    assert(items.some(item => item.requestedTool === "activate_skill"), phase);
    assert(items.some(item => item.bodyObserved && item.mcpResultObserved && (phase === "enabled" ? item.resourceOriginalObserved : item.resourceUpdatedObserved)), phase);
    assert(calls.some(item => item.phase === phase && (phase === "enabled" ? item.resourceOriginalObserved : item.resourceUpdatedObserved)), phase);
  }
  const disabled = requestList.filter(item => item.phase === "disabled");
  assert(disabled.length === 1 && disabled.every(item => !item.descriptionObserved && !item.bodyObserved && !item.promptObserved && !item.mcpDeclared));
  assert(!calls.some(item => item.phase === "disabled"));
  let scannedFileCount = 0; const pending = [join(root, "app")];
  while (pending.length) {
    for (const entry of await readdir(pending.pop(), { withFileTypes: true })) {
      assert(!entry.isSymbolicLink()); const file = join(entry.parentPath ?? entry.path, entry.name);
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
