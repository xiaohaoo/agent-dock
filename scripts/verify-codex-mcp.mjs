import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, copyFile, mkdir, readFile, unlink, writeFile } from "node:fs/promises";
import { delimiter, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 仅使用摘要固定的真实 CLI、随机隔离配置、合成凭据及回环服务。
const executable = process.argv[2];
assert(executable && isAbsolute(executable), "需要 Codex 0.162.1 官方二进制绝对路径");
const executableSha256 = createHash("sha256").update(await readFile(executable)).digest("hex");
assert.equal(executableSha256, "dd13bdb162a184fa04039488b234a8258ef9b76f84e926c505d5742b19249a6a");
const preflight = process.argv.includes("--preflight"), id = randomUUID();
const root = resolve(`.playwright-mcp/codex-mcp-${id}`);
await mkdir(root); await writeFile(join(root, ".agent-dock-fixture"), id);
const home = join(root, "home"), project = join(root, "project"), bin = join(root, "bin");
for (const directory of [home, project, bin]) await mkdir(directory);
const binary = join(bin, "codex.exe"); await copyFile(executable, binary);
const secretList = [0, 1, 2].map(() => `synthetic-codex-${randomUUID()}`), requestList = [];
let phase = "preflight";
const expectedText = "agent-dock-mcp-fixture-ok", fixtureModel = "fixture-mcp-model";
const server = http.createServer(async (request, response) => {
  if (!preflight) phase = (await readFile(join(root, "phase.txt"), "utf8")).trim();
  const pathname = new URL(request.url, "http://127.0.0.1").pathname;
  let body = "";
  for await (const chunk of request) { body += chunk; if (body.length > 4 * 1024 * 1024) { response.writeHead(413).end(); return; } }
  let payload; try { payload = body ? JSON.parse(body) : {}; } catch { response.writeHead(400).end(); return; }
  if (pathname === "/v1/responses") {
    const declaredToolNameList = (payload.tools ?? []).map(tool => tool.name ?? tool.function?.name).filter(Boolean);
    requestList.push({ phase, pathname, model: payload.model, keyMatches: request.headers.authorization === `Bearer ${secretList[0]}`, declaredToolNameList });
    const index = requestList.length;
    const item = { id: `msg_fixture_${index}`, type: "message", role: "assistant", status: "completed", content: [{ type: "output_text", text: expectedText, annotations: [] }] };
    const completed = { id: `resp_fixture_${index}`, object: "response", status: "completed", model: fixtureModel, output: [item], usage: { input_tokens: 3, output_tokens: 1, total_tokens: 4 } };
    if (!payload.stream) { response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(completed)); return; }
    response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
    for (const event of [
      { type: "response.created", response: { ...completed, status: "in_progress", output: [] } },
      { type: "response.output_item.added", output_index: 0, item: { ...item, status: "in_progress", content: [] } },
      { type: "response.content_part.added", item_id: item.id, output_index: 0, content_index: 0, part: { type: "output_text", text: "", annotations: [] } },
      { type: "response.output_text.delta", item_id: item.id, output_index: 0, content_index: 0, delta: expectedText },
      { type: "response.output_text.done", item_id: item.id, output_index: 0, content_index: 0, text: expectedText },
      { type: "response.content_part.done", item_id: item.id, output_index: 0, content_index: 0, part: item.content[0] },
      { type: "response.output_item.done", output_index: 0, item },
      { type: "response.completed", response: completed },
    ]) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
    response.end(); return;
  }
  if (pathname !== "/mcp" || request.method !== "POST") { response.writeHead(405).end(); return; }
  const keyMatches = request.headers["x-fixture-key"] === secretList[2];
  requestList.push({ phase, pathname, method: payload.method, keyMatches });
  if (!keyMatches) { response.writeHead(401).end(); return; }
  if (payload.id === undefined) { response.writeHead(202).end(); return; }
  const result = payload.method === "initialize" ? { protocolVersion: payload.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "agent-dock-isolated-http", version: "1.0.0" } } : payload.method === "tools/list" ? { tools: [{ name: "http_probe", description: "Isolated fixture", inputSchema: { type: "object", properties: {} } }] } : {};
  response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ jsonrpc: "2.0", id: payload.id, result }));
});
await new Promise(resolveListen => server.listen(0, "127.0.0.1", resolveListen));
const endpoint = `http://127.0.0.1:${server.address().port}`, stdioEntry = join(root, "stdio.mjs");
await writeFile(stdioEntry, `import {createInterface} from 'node:readline';import {readFileSync,writeFileSync} from 'node:fs';
const phase=${preflight ? "'preflight'" : `readFileSync(${JSON.stringify(join(root, "phase.txt"))},'utf8').trim()`};
const keyMatches=process.env.AGENT_DOCK_MCP_TOKEN===${JSON.stringify(secretList[1])};const tokenIndex=process.argv.indexOf('--token');const argMatches=tokenIndex>=0&&process.argv[tokenIndex+1]===process.env.AGENT_DOCK_MCP_TOKEN;
let initialized=false,toolsListed=false;createInterface({input:process.stdin}).on('line',line=>{const request=JSON.parse(line);if(request.method==='initialize')initialized=true;if(request.method==='tools/list')toolsListed=true;if(initialized)writeFileSync(${JSON.stringify(root)}+'/stdio-'+phase+'.json',JSON.stringify({keyMatches,argMatches,initialized,toolsListed}));if(request.id===undefined)return;
const result=request.method==='initialize'?{protocolVersion:request.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'agent-dock-isolated-stdio',version:'1.0.0'}}:request.method==='tools/list'?{tools:[{name:'stdio_probe',description:'Isolated fixture',inputSchema:{type:'object',properties:{}}}]}:{};process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\\n');});
`);
const payload = `[mcp_servers.stdio-fixture]
command=${JSON.stringify(process.execPath)}
args=${JSON.stringify([stdioEntry, "--token", secretList[1]])}
[mcp_servers.stdio-fixture.env]
AGENT_DOCK_MCP_TOKEN=${JSON.stringify(secretList[1])}
[mcp_servers.http-fixture]
url=${JSON.stringify(`${endpoint}/mcp`)}
[mcp_servers.http-fixture.http_headers]
X-Fixture-Key=${JSON.stringify(secretList[2])}
`;
const initial = `# Preserve isolated user comment
model="${preflight ? fixtureModel : "original-fixture-model"}"
model_provider="agent_dock"
[model_providers.agent_dock]
name="Agent Dock"
base_url="${endpoint}/v1"
wire_api="responses"
experimental_bearer_token="${secretList[0]}"
[unknown]
preserve="isolated-user-value"
`;
await writeFile(join(home, "config.toml"), initial + (preflight ? payload : ""));
await writeFile(join(home, "auth.json"), JSON.stringify({ OPENAI_API_KEY: "isolated-unused-key" }));
const auth = await readFile(join(home, "auth.json"));
await writeFile(join(root, "payload.toml"), payload); await writeFile(join(root, "phase.txt"), phase);
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH", pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const found = (await Promise.all(["codex.exe", "codex.cmd"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!found) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [bin, ...pathList].join(delimiter), CODEX_HOME: home, DO_NOT_TRACK: "1", NO_COLOR: "1", AGENT_DOCK_CODEX_MCP_ROOT: root });
async function run(command, argumentList, cwd, timeout = 90000) {
  const child = spawn(command, argumentList, { env: environment, cwd, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  const stdoutList = [], stderrList = []; child.stdout.on("data", chunk => stdoutList.push(chunk)); child.stderr.on("data", chunk => stderrList.push(chunk));
  const timer = setTimeout(() => child.kill(), timeout);
  const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); }); clearTimeout(timer);
  const redact = byteList => secretList.reduce((text, secret) => text.replaceAll(secret, "<fixture-redacted>"), Buffer.concat(byteList).toString("utf8"));
  return { exitCode, stdout: redact(stdoutList), stderr: redact(stderrList) };
}
try {
  const version = await run(binary, ["--version"], root, 15000); assert.equal(version.exitCode, 0); assert.equal(version.stdout.trim(), "codex-cli 0.162.1");
  if (preflight) {
    const observed = await run(binary, ["exec", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only", "--ignore-rules", "--color", "never", "configuration fixture"], project);
    await writeFile(join(root, "native-preflight.json"), JSON.stringify(observed, null, 2)); assert.equal(observed.exitCode, 0); assert(observed.stdout.includes(expectedText));
  } else {
    const observed = await run("cargo", ["test", "--lib", "codex_mcp_real_production_and_keychain", "--", "--ignored", "--nocapture"], resolve("src-tauri"), 240000);
    await writeFile(join(root, "native-test.json"), JSON.stringify(observed, null, 2)); assert.equal(observed.exitCode, 0, "正式服务/原生/密钥链联合验证必须通过，失败现场保留");
  }
  const stageList = preflight ? ["preflight"] : ["enabled", "http-disabled", "all-disabled"];
  for (const stage of stageList) {
    const messageList = requestList.filter(item => item.phase === stage && item.pathname === "/v1/responses"); assert(messageList.length > 0);
    assert(messageList.every(item => item.keyMatches && item.model === fixtureModel));
    const expectedMcpCount = stage === "all-disabled" ? 0 : stage === "http-disabled" ? 1 : 2;
    assert(messageList.every(item => item.declaredToolNameList.filter(name => name.startsWith("mcp__")).length === expectedMcpCount));
    if (stage !== "all-disabled") { const stdio = JSON.parse(await readFile(join(root, `stdio-${stage}.json`), "utf8")); assert(stdio.initialized && stdio.toolsListed && stdio.keyMatches && stdio.argMatches); }
    else await assert.rejects(access(join(root, `stdio-${stage}.json`)));
    if (["preflight", "enabled"].includes(stage)) for (const method of ["initialize", "tools/list"]) assert(requestList.some(item => item.phase === stage && item.pathname === "/mcp" && item.method === method && item.keyMatches));
    else assert(!requestList.some(item => item.phase === stage && item.pathname === "/mcp"));
  }
  assert.deepEqual(await readFile(join(home, "auth.json")), auth);
  assert((await readFile(join(home, "config.toml"), "utf8")).includes("# Preserve isolated user comment"));
  const report = { root, version: "0.162.1", executableSha256, preflight, nativeDiscoveryVerified: true, modelMcpDeclarationVerified: true, modelToolInvocationVerified: false, remoteAccountUsed: false, authUnchanged: true, requestList, ...(preflight ? {} : JSON.parse(await readFile(join(root, "production-report.json"), "utf8"))) };
  await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2)); await unlink(binary); console.log(JSON.stringify(report));
} finally { await writeFile(join(root, "request-observation.json"), JSON.stringify(requestList, null, 2)); server.closeAllConnections(); await new Promise(resolveClose => server.close(resolveClose)); }
