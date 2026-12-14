import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, mkdir, readFile, writeFile } from "node:fs/promises";
import { spawn } from "node:child_process";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import http from "node:http";

// 原生探测只运行本次创建的 stdio 脚本及回环服务器，不使用用户 MCP/认证文件。
const entry = process.argv[2];
assert(entry && isAbsolute(entry), "需要 Gemini CLI 0.64.0 官方 JS 入口绝对路径");
const preflight = process.argv.includes("--preflight");
const id = randomUUID(), root = resolve(`.playwright-mcp/gemini-mcp-${id}`);
await mkdir(root); await writeFile(join(root, ".agent-dock-fixture"), id);
const home = join(root, "home"), config = join(home, ".gemini"), project = join(root, "project");
await mkdir(config, { recursive: true }); await mkdir(project); await mkdir(join(project, ".git"));
const secretList = [0, 1, 2].map(() => `synthetic-mcp-${randomUUID()}`);
const requestList = [], sseResponseMap = new Map();
let phase = "preflight";
const server = http.createServer(async (request, response) => {
  if (!preflight) phase = (await readFile(join(root, "phase.txt"), "utf8")).trim();
  const url = new URL(request.url, "http://127.0.0.1");
  if (url.pathname.startsWith("/v1beta/models/")) {
    let body = ""; for await (const chunk of request) body += chunk;
    const payload = JSON.parse(body);
    const declarationList = (payload.tools ?? []).flatMap(tool => tool.functionDeclarations ?? []);
    requestList.push({ phase, path: url.pathname, keyMatches: request.headers["x-goog-api-key"] === secretList[0], declaredToolNameList: declarationList.map(tool => tool.name) });
    const message = { candidates: [{ content: { role: "model", parts: [{ text: "agent-dock-mcp-fixture-ok" }] }, finishReason: "STOP", index: 0 }], usageMetadata: { promptTokenCount: 3, candidatesTokenCount: 1, totalTokenCount: 4 }, modelVersion: "gemini-2.5-flash" };
    response.writeHead(200, { "content-type": "text/event-stream" }).end(`data: ${JSON.stringify(message)}\n\n`); return;
  }
  const isSse = url.pathname === "/sse" || url.pathname === "/messages";
  const keyMatches = request.headers["x-fixture-key"] === secretList[isSse ? 2 : 1];
  if (!keyMatches) { requestList.push({ phase, path: url.pathname, keyMatches }); response.writeHead(401).end(); return; }
  if (request.method === "GET" && url.pathname === "/sse") {
    const sessionID = randomUUID();
    response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache", connection: "keep-alive" });
    response.write(`event: endpoint\ndata: /messages?sessionId=${sessionID}\n\n`);
    sseResponseMap.set(sessionID, response);
    request.once("close", () => sseResponseMap.delete(sessionID));
    return;
  }
  if (request.method !== "POST") { response.writeHead(404).end(); return; }
  let body = "";
  for await (const chunk of request) { body += chunk; if (body.length > 1024 * 1024) { response.writeHead(413).end(); return; } }
  let payload; try { payload = JSON.parse(body); } catch { response.writeHead(400).end(); return; }
  requestList.push({ phase, path: url.pathname, method: payload.method, keyMatches });
  if (payload.id === undefined) { response.writeHead(202).end(); return; }
  const result = payload.method === "initialize" ? { protocolVersion: payload.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "agent-dock-isolated-mcp", version: "1.0.0" } } : payload.method === "tools/list" ? { tools: [{ name: isSse ? "sse_probe" : "http_probe", description: "Isolated fixture", annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false }, inputSchema: { type: "object", properties: {} } }] } : {};
  const message = { jsonrpc: "2.0", id: payload.id, result };
  if (url.pathname === "/messages") {
    const stream = sseResponseMap.get(url.searchParams.get("sessionId"));
    if (!stream) { response.writeHead(404).end(); return; }
    stream.write(`event: message\ndata: ${JSON.stringify(message)}\n\n`); response.writeHead(202).end();
  } else {
    response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(message));
  }
});
await new Promise(resolveListen => server.listen(0, "127.0.0.1", resolveListen));
const endpoint = `http://127.0.0.1:${server.address().port}`;
const stdioEntry = join(root, "stdio.mjs");
await writeFile(stdioEntry, `import {createInterface} from 'node:readline';import {writeFileSync,readFileSync} from 'node:fs';
const phase=${preflight ? "'preflight'" : `readFileSync(${JSON.stringify(join(root, "phase.txt"))},'utf8').trim()`};
const keyMatches=process.env.AGENT_DOCK_MCP_TOKEN===${JSON.stringify(secretList[0])};
const index=process.argv.indexOf('--token');const argMatches=index>=0&&process.argv[index+1]===process.env.AGENT_DOCK_MCP_TOKEN;
let toolsListed=false;createInterface({input:process.stdin}).on('line',line=>{const request=JSON.parse(line);if(request.method==='tools/list')toolsListed=true;if(request.method==='initialize'||request.method==='tools/list')writeFileSync(${JSON.stringify(root)}+'/stdio-'+phase+'.json',JSON.stringify({keyMatches,argMatches,toolsListed}));if(request.id===undefined)return;
const result=request.method==='initialize'?{protocolVersion:request.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'agent-dock-isolated-stdio',version:'1.0.0'}}:request.method==='tools/list'?{tools:[{name:'stdio_probe',description:'Isolated fixture',annotations:{readOnlyHint:true,destructiveHint:false,openWorldHint:false},inputSchema:{type:'object',properties:{}}}]}:{};process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\\n');});
`);
const mcpServers = {
  "stdio-fixture": { type: "stdio", command: process.execPath, args: [stdioEntry, "--token", secretList[0]], env: { AGENT_DOCK_MCP_TOKEN: secretList[0] } },
  "http-fixture": { type: "http", url: `${endpoint}/http`, headers: { "X-Fixture-Key": secretList[1] } },
  "sse-fixture": { type: "sse", url: `${endpoint}/sse`, headers: { "X-Fixture-Key": secretList[2] } },
};
const settings = { security: { auth: { selectedType: preflight ? "gemini-api-key" : "oauth-personal" }, folderTrust: { enabled: false } }, general: { enableAutoUpdate: false }, telemetry: { enabled: false }, privacy: { usageStatisticsEnabled: false }, mcpServers: preflight ? mcpServers : {}, context: { fileName: "GEMINI.md" } };
await writeFile(join(config, "settings.json"), JSON.stringify(settings));
await writeFile(join(config, ".env"), `GEMINI_API_KEY='${secretList[0]}'\nGOOGLE_GEMINI_BASE_URL='${endpoint}'\nGEMINI_MODEL='gemini-2.5-flash'\n`);
await writeFile(join(root, "payload.json"), JSON.stringify({ mcpServers }));
await writeFile(join(root, "system.json"), "{}");
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH";
const launcher = resolve(dirname(entry), "../../../.bin");
assert((await readFile(join(launcher, "gemini.cmd"))).length > 0, "需要真实 npm wrapper");
const pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const found = (await Promise.all(["gemini.exe", "gemini.cmd"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!found) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [launcher, dirname(process.execPath), ...pathList].join(delimiter), GEMINI_CLI_HOME: home, GEMINI_CLI_NO_RELAUNCH: "1", GEMINI_CLI_SYSTEM_SETTINGS_PATH: join(root, "system.json"), GEMINI_CLI_SYSTEM_DEFAULTS_PATH: join(root, "system.json"), DO_NOT_TRACK: "1", NO_COLOR: "1", AGENT_DOCK_GEMINI_MCP_ROOT: root, AGENT_DOCK_GEMINI_MCP_ENTRY: entry, AGENT_DOCK_NODE_PATH: process.execPath });
async function run(command, argumentList, cwd, timeout = 60000) {
  const child = spawn(command, argumentList, { cwd, env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  const stdoutList = [], stderrList = [];
  child.stdout.on("data", chunk => stdoutList.push(chunk)); child.stderr.on("data", chunk => stderrList.push(chunk));
  const timer = setTimeout(() => child.kill(), timeout);
  const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); }); clearTimeout(timer);
  const redact = byteList => secretList.reduce((text, secret) => text.replaceAll(secret, "<fixture-redacted>"), Buffer.concat(byteList).toString("utf8"));
  return { exitCode, stdout: redact(stdoutList), stderr: redact(stderrList) };
}
try {
  const version = await run(process.execPath, [entry, "--version"], project, 30000);
  assert.equal(version.exitCode, 0); assert.equal(version.stdout.trim(), "0.64.0");
  if (preflight) {
    const observed = await run(process.execPath, [entry, "--prompt", "configuration fixture", "--output-format", "text", "--extensions", "none"], project);
    await writeFile(join(root, "native-session.json"), JSON.stringify(observed, null, 2));
    assert.equal(observed.exitCode, 0); assert(observed.stdout.includes("agent-dock-mcp-fixture-ok"));
    const stdio = JSON.parse(await readFile(join(root, "stdio-preflight.json"), "utf8"));
    assert(stdio.keyMatches && stdio.argMatches && stdio.toolsListed);
    for (const path of ["/http", "/messages"]) for (const method of ["initialize", "tools/list"]) assert(requestList.some(item => item.path === path && item.method === method && item.keyMatches));
  } else {
    phase = "production";
    const observed = await run("cargo", ["test", "--lib", "gemini_mcp_real_production_and_keychain", "--", "--ignored", "--nocapture"], resolve("src-tauri"), 180000);
    await writeFile(join(root, "native-test.json"), JSON.stringify(observed, null, 2));
    assert.equal(observed.exitCode, 0, "正式服务/原生/密钥链联合验证必须通过，失败现场保留");
    for (const stage of ["enabled", "http-disabled"]) {
      const stdio = JSON.parse(await readFile(join(root, `stdio-${stage}.json`), "utf8"));
      assert(stdio.keyMatches && stdio.argMatches && stdio.toolsListed);
      for (const method of ["initialize", "tools/list"]) assert(requestList.some(item => item.phase === stage && item.path === "/messages" && item.method === method && item.keyMatches));
    }
    for (const method of ["initialize", "tools/list"]) assert(requestList.some(item => item.phase === "enabled" && item.path === "/http" && item.method === method && item.keyMatches));
    assert(!requestList.some(item => item.phase === "http-disabled" && item.path === "/http"));
    assert(!requestList.some(item => item.phase === "all-disabled" && ["/http", "/sse", "/messages"].includes(item.path)));
    for (const stage of ["enabled", "http-disabled", "all-disabled"]) assert(requestList.some(item => item.phase === stage && item.path.startsWith("/v1beta/models/") && item.keyMatches));
    await assert.rejects(access(join(root, "stdio-all-disabled.json")));
  }
  assert(requestList.every(item => item.keyMatches));
  const report = { root, preflight, version: "0.64.0", entrySha256: createHash("sha256").update(await readFile(entry)).digest("hex"), remoteAccountUsed: false, requestList, modelToolExposureVerified: false, ...(preflight ? { nativeDiscoveryVerified: true } : JSON.parse(await readFile(join(root, "production-report.json"), "utf8"))) };
  await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2)); console.log(JSON.stringify(report));
} finally {
  await writeFile(join(root, "observation.json"), JSON.stringify({ phase, requestList }, null, 2));
  server.closeAllConnections(); await new Promise(resolveClose => server.close(resolveClose));
}
