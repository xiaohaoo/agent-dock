import assert from "node:assert/strict";
import { randomUUID, createHash } from "node:crypto";
import { access, copyFile, mkdir, readFile, unlink, writeFile } from "node:fs/promises";
import { delimiter, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 所有配置、请求和日志均限随机隔离根目录与回环服务，不读取原用户认证文件。
const executable = process.argv[2];
assert(executable && isAbsolute(executable), "需要 Claude Code 2.1.220 的绝对路径");
const formatOnly = process.argv.includes("--format-only");
const initialImport = process.argv.includes("--initial-import");
assert(!(formatOnly && initialImport), "原生初次导入与格式检查不能同时选择");
const id = randomUUID(), root = resolve(`.playwright-mcp/claude-prompt-${id}`);
await mkdir(root, { recursive: false }); await writeFile(join(root, ".agent-dock-fixture"), id);
const config = join(root, "claude"), project = join(root, "project"), bin = join(root, "bin");
for (const path of [config, project, bin]) await mkdir(path);
const binary = join(bin, "claude.exe"); await copyFile(executable, binary);
const pathKey = Object.keys(process.env).find(key => key.toUpperCase() === "PATH") ?? "PATH";
const pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const found = (await Promise.all(["claude.exe", "claude.cmd"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!found) pathList.push(directory);
}
const markerID = "11111111-1111-4111-8111-111111111111";
const managed = "Agent Dock isolated managed instruction 7d34e2.";
const original = "# User instructions\r\nPreserve this isolated user instruction b15a9c.\r\n";
const expectedText = "agent-dock-prompt-fixture-ok", key = `fixture-${randomUUID()}`, requestList = [];
const server = http.createServer(async (request, response) => {
  let body = "";
  for await (const chunk of request) { body += chunk; if (body.length > 4 * 1024 * 1024) { response.writeHead(413).end(); return; } }
  let payload; try { payload = JSON.parse(body || "{}"); } catch { response.writeHead(400).end(); return; }
  const pathname = new URL(request.url, "http://127.0.0.1").pathname;
  const text = JSON.stringify({ system: payload.system, messages: payload.messages });
  requestList.push({ pathname, originalOccurrenceCount: text.split("b15a9c").length - 1, editedObserved: text.includes("Edited adopted instruction 81ac72."), managedObserved: text.includes(managed), originalObserved: text.includes("b15a9c"), beginMarkerObserved: text.includes("agent-dock:prompt:"), reimportedObserved: text.includes("Prompt refreshed externally a03f9c."), keyMatches: request.headers["x-api-key"] === key });
  if (pathname.endsWith("/count_tokens")) { response.writeHead(200, { "content-type": "application/json" }).end('{"input_tokens":3}'); return; }
  if (pathname !== "/v1/messages") { response.writeHead(404).end(); return; }
  const message = { id: "msg_prompt_fixture", type: "message", role: "assistant", model: "fixture-prompt-model", content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 3, output_tokens: 0 } };
  if (!payload.stream) { response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ ...message, content: [{ type: "text", text: expectedText }], stop_reason: "end_turn", usage: { input_tokens: 3, output_tokens: 1 } })); return; }
  response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
  for (const event of [
    { type: "message_start", message },
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: expectedText } },
    { type: "content_block_stop", index: 0 },
    { type: "message_delta", delta: { stop_reason: "end_turn", stop_sequence: null }, usage: { output_tokens: 1 } },
    { type: "message_stop" },
  ]) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
  response.end();
});
await new Promise(resolveListen => server.listen(0, "127.0.0.1", resolveListen));
const endpoint = `http://127.0.0.1:${server.address().port}`;
await writeFile(join(config, "settings.json"), JSON.stringify({ env: { ANTHROPIC_BASE_URL: endpoint, ANTHROPIC_MODEL: "fixture-prompt-model", ANTHROPIC_API_KEY: key, ANTHROPIC_AUTH_TOKEN: "" }, permissions: { allow: [] }, spinnerTipsEnabled: false }));
await writeFile(join(config, "CLAUDE.md"), formatOnly ? original + `\n<!-- agent-dock:prompts:begin -->\n<!-- agent-dock:prompt:${markerID}:begin -->\n${managed}\n<!-- agent-dock:prompt:${markerID}:end -->\n<!-- agent-dock:prompts:end -->\n` : original);
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [bin, ...pathList].join(delimiter), CLAUDE_CONFIG_DIR: config, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1", DISABLE_TELEMETRY: "1", DISABLE_ERROR_REPORTING: "1", AGENT_DOCK_PROMPT_ROOT: root, AGENT_DOCK_PROMPT_EXECUTABLE: binary });
async function run(command, argumentList, cwd, timeout) {
  const child = spawn(command, argumentList, { cwd, env: environment, windowsHide: true });
  const chunkList = []; child.stdout.on("data", chunk => chunkList.push(chunk)); child.stderr.on("data", chunk => chunkList.push(chunk));
  const timer = setTimeout(() => child.kill(), timeout);
  const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); }); clearTimeout(timer);
  return { exitCode, output: Buffer.concat(chunkList).toString("utf8").replaceAll(key, "<fixture-redacted>") };
}
try {
  const versionResult = await run(binary, ["--version"], root, 15000);
  assert.equal(versionResult.exitCode,0); assert.equal(versionResult.output.trim(),"2.1.220 (Claude Code)");
  let observed;
  if (formatOnly) observed = await run(binary, ["--print", "--setting-sources", "user", "--no-session-persistence", "--tools", "", "--disable-slash-commands", "configuration fixture"], project, 45000);
  else observed = await run("cargo", ["test", "--lib", initialImport ? "prompt_native_import_real_claude_production_and_keychain" : "prompt_tool_sync_real_claude_production_and_keychain", "--", "--ignored", "--nocapture"], resolve("src-tauri"), 180000);
  await writeFile(join(root, "native-test.txt"), observed.output);
  await writeFile(join(root, "native-observation.json"), JSON.stringify({exitCode:observed.exitCode,requestList},null,2));
  assert.equal(observed.exitCode, 0, "原生验证进程必须成功，现场保留");
  const messageList = requestList.filter(item => item.pathname === "/v1/messages");
  if (initialImport) {
    assert(messageList.some(item => item.originalOccurrenceCount === 1 && !item.editedObserved), "初始原文必须恰好加载一次");
    assert(messageList.some(item => item.editedObserved && !item.originalObserved), "编辑后必须加载新正文且移除原文");
    assert(messageList.some(item => !item.editedObserved && !item.originalObserved && !item.beginMarkerObserved), "禁用后必须移除接管正文");
  } else assert(messageList.some(item => item.managedObserved && item.originalObserved), "原生请求必须同时包含受管 Prompt 与原有用户正文");
  if (!formatOnly && !initialImport) { assert(messageList.some(item => !item.managedObserved && item.originalObserved), "禁用后必须保留用户正文并移除受管内容"); assert(messageList.some(item => item.reimportedObserved && item.originalObserved), "重新导入后真实 CLI 必须加载已审查的外部正文"); }
  assert(messageList.every(item => item.keyMatches), "请求必须使用隔离合成认证");
  const report = { formatOnly, initialImport, version: "2.1.220", executableSha256: createHash("sha256").update(await readFile(binary)).digest("hex"), nativePromptLoaded: true, originalContentPreserved: !initialImport, remoteAccountUsed: false, requestList, ...(formatOnly ? {} : JSON.parse(await readFile(join(root, "production-report.json"), "utf8"))) };
  await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2));
  await unlink(binary); console.log(JSON.stringify({ root, ...report }));
} finally { server.closeAllConnections(); await new Promise(resolveClose => server.close(resolveClose)); }
