import assert from "node:assert/strict";
import { randomUUID, createHash } from "node:crypto";
import { access, copyFile, mkdir, readFile, unlink, writeFile } from "node:fs/promises";
import { delimiter, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 所有配置、请求和日志均限随机隔离根目录与回环服务，不读取原用户认证文件。
const executable = process.argv[2];
assert(executable && isAbsolute(executable), "需要 Codex 0.162.1 的绝对路径");
const fixtureModel = "fixture-prompt-model";
const id = randomUUID(), root = resolve(`.playwright-mcp/codex-prompt-${id}`);
await mkdir(root, { recursive: false }); await writeFile(join(root, ".agent-dock-fixture"), id);
const config = join(root, "codex"), project = join(root, "project"), bin = join(root, "bin");
for (const path of [config, project, bin]) await mkdir(path);
const binary = join(bin, "codex.exe"); await copyFile(executable, binary);
const pathKey = Object.keys(process.env).find(key => key.toUpperCase() === "PATH") ?? "PATH";
const pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const found = (await Promise.all(["codex.exe", "codex.cmd"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!found) pathList.push(directory);
}
const original = "# User instructions\r\nPreserve this isolated user instruction b15a9c.\r\n";
const expectedText = "agent-dock-prompt-fixture-ok", key = `fixture-${randomUUID()}`, requestList = [];
const server = http.createServer(async (request, response) => {
  let body = "";
  for await (const chunk of request) {
    body += chunk;
    if (body.length > 4 * 1024 * 1024) { response.writeHead(413).end(); return; }
  }
  let payload;
  try { payload = body ? JSON.parse(body) : {}; }
  catch { response.writeHead(400).end(); return; }
  const pathname = new URL(request.url, "http://127.0.0.1").pathname;
  const text = JSON.stringify({instructions:payload.instructions,input:payload.input});
  requestList.push({pathname,model:payload.model,originalOccurrenceCount:text.split("b15a9c").length-1,editedObserved:text.includes("Edited adopted instruction 81ac72."),reimportedObserved:text.includes("Prompt refreshed externally a03f9c."),beginMarkerObserved:text.includes("agent-dock:prompt:"),keyMatches:request.headers.authorization===`Bearer ${key}`});
  if (pathname !== "/v1/responses") { response.writeHead(404).end(); return; }
  const responseIndex = requestList.length;
  const item = { id: `msg_fixture_${responseIndex}`, type: "message", role: "assistant", status: "completed", content: [{ type: "output_text", text: expectedText, annotations: [] }] };
  const outputIndex = 0;
  const completed = { id: `resp_fixture_${responseIndex}`, object: "response", status: "completed", model: fixtureModel, output: [item], usage: { input_tokens: 3, output_tokens: 1, total_tokens: 4 } };
  if (!payload.stream) {
    response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(completed));
    return;
  }
  response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
  for (const event of [
    { type: "response.created", response: { ...completed, status: "in_progress", output: [] } },
    { type: "response.output_item.added", output_index: outputIndex, item: { ...item, status: "in_progress", content: [] } },
    { type: "response.content_part.added", item_id: item.id, output_index: outputIndex, content_index: 0, part: { type: "output_text", text: "", annotations: [] } },
    { type: "response.output_text.delta", item_id: item.id, output_index: outputIndex, content_index: 0, delta: expectedText },
    { type: "response.output_text.done", item_id: item.id, output_index: outputIndex, content_index: 0, text: expectedText },
    { type: "response.content_part.done", item_id: item.id, output_index: outputIndex, content_index: 0, part: item.content[0] },
    { type: "response.output_item.done", output_index: outputIndex, item },
    { type: "response.completed", response: completed },
  ]) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
  response.end();
});
await new Promise(resolveListen => server.listen(0, "127.0.0.1", resolveListen));
const endpoint = `http://127.0.0.1:${server.address().port}`;
await writeFile(join(config,"config.toml"),`model = "${fixtureModel}"
model_provider = "agent_dock"
[model_providers.agent_dock]
name = "Agent Dock"
base_url = "${endpoint}/v1"
wire_api = "responses"
experimental_bearer_token = "${key}"
`);
await writeFile(join(config,"auth.json"),JSON.stringify({OPENAI_API_KEY:"isolated-existing-fixture-key"}));
await writeFile(join(config,"AGENTS.md"),original);
await mkdir(join(project,".git"));
const originalConfig=await readFile(join(config,"config.toml")), originalAuth=await readFile(join(config,"auth.json"));
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [bin, ...pathList].join(delimiter), CODEX_HOME: config, DO_NOT_TRACK: "1", AGENT_DOCK_PROMPT_ROOT: root, AGENT_DOCK_PROMPT_EXECUTABLE: binary });
async function run(command, argumentList, cwd, timeout) {
  const child = spawn(command, argumentList, { cwd, env: environment, windowsHide: true });
  const chunkList = []; child.stdout.on("data", chunk => chunkList.push(chunk)); child.stderr.on("data", chunk => chunkList.push(chunk));
  const timer = setTimeout(() => child.kill(), timeout);
  const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); }); clearTimeout(timer);
  return { exitCode, output: Buffer.concat(chunkList).toString("utf8").replaceAll(key, "<fixture-redacted>") };
}
try {
  const versionResult = await run(binary, ["--version"], root, 15000);
  assert.equal(versionResult.exitCode,0); assert.equal(versionResult.output.trim(),"codex-cli 0.162.1");
  const observed = await run("cargo", ["test", "--lib", "codex_prompt_real_production_and_keychain", "--", "--ignored", "--nocapture"], resolve("src-tauri"), 180000);
  await writeFile(join(root, "native-test.txt"), observed.output);
  await writeFile(join(root, "native-observation.json"), JSON.stringify({exitCode:observed.exitCode,requestList},null,2));
  assert.equal(observed.exitCode, 0, "原生验证进程必须成功，现场保留");
  const messageList = requestList.filter(item => item.pathname === "/v1/responses");
    assert(messageList.some(item => item.originalOccurrenceCount === 1 && !item.editedObserved), "初始原文必须恰好加载一次");
    assert(messageList.some(item => item.editedObserved && !(item.originalOccurrenceCount > 0)), "编辑后必须加载新正文且移除原文");
    assert(messageList.some(item => !item.editedObserved && !(item.originalOccurrenceCount > 0) && !item.beginMarkerObserved), "禁用后必须移除接管正文");
  assert(messageList.every(item => item.keyMatches), "请求必须使用隔离合成认证");
  assert(messageList.some(item=>item.reimportedObserved),"正式来源重新导入后的正文必须实际加载");
  assert(messageList.every(item=>item.model===fixtureModel),"必须命中隔离模型");
  assert.deepEqual(await readFile(join(config,"config.toml")),originalConfig);
  assert.deepEqual(await readFile(join(config,"auth.json")),originalAuth);
  const report = {configAndAuthUnchanged:true, initialImport: true, version: "0.162.1", executableSha256: createHash("sha256").update(await readFile(binary)).digest("hex"), nativePromptLoaded: true,  remoteAccountUsed: false, requestList, ...JSON.parse(await readFile(join(root, "production-report.json"), "utf8")) };
  await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2));
  await unlink(binary); console.log(JSON.stringify({ root, ...report }));
} finally { server.closeAllConnections(); await new Promise(resolveClose => server.close(resolveClose)); }
