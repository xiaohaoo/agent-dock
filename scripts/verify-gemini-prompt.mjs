import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, mkdir, readFile, writeFile } from "node:fs/promises";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 只使用隔离用户目录、官方精确版本入口和回环响应；不读取原用户工具认证文件。
const entry = process.argv[2];
assert(entry && isAbsolute(entry), "需要 Gemini CLI 0.64.0 的官方 JS 入口绝对路径");
const preflight = process.argv.includes("--preflight");
const id = randomUUID(), root = resolve(`.playwright-mcp/gemini-prompt-${id}`);
await mkdir(root); await writeFile(join(root, ".agent-dock-fixture"), id);
const home = join(root, "home"), config = join(home, ".gemini"), project = join(root, "project");
await mkdir(config, { recursive: true }); await mkdir(project); await mkdir(join(project, ".git"));
const key = `fixture-${randomUUID()}`, model = "gemini-2.5-flash", expectedText = "agent-dock-prompt-fixture-ok";
const original = "# User instructions\r\nPreserve this isolated user instruction b15a9c.\r\n";
let phase = "production";
const requestList = [];
const server = http.createServer(async (request, response) => {
  let body = "";
  for await (const chunk of request) { body += chunk; if (body.length > 4 * 1024 * 1024) { response.writeHead(413).end(); return; } }
  let payload; try { payload = JSON.parse(body || "{}"); } catch { response.writeHead(400).end(); return; }
  const pathname = new URL(request.url, "http://127.0.0.1").pathname;
  const text = JSON.stringify({ systemInstruction: payload.systemInstruction, contents: payload.contents });
  requestList.push({ phase, pathname, originalOccurrenceCount: text.split("b15a9c").length - 1, editedObserved: text.includes("Edited adopted instruction 81ac72."), reimportedObserved: text.includes("Prompt refreshed externally a03f9c."), markerObserved: text.includes("agent-dock:prompt:"), customObserved: text.includes("custom-context-f3d6e1"), projectObserved: text.includes("project-context-87c12d"), tailObserved: text.includes("budget-tail-9f851a"), keyMatches: request.headers["x-goog-api-key"] === key, bearerPresent: Boolean(request.headers.authorization) });
  if (pathname.endsWith(":countTokens")) { response.writeHead(200, { "content-type": "application/json" }).end('{"totalTokens":3}'); return; }
  const isStream = pathname.endsWith(":streamGenerateContent");
  if (!isStream && !pathname.endsWith(":generateContent")) { response.writeHead(404).end(); return; }
  const message = { candidates: [{ content: { role: "model", parts: [{ text: expectedText }] }, finishReason: "STOP", index: 0 }], usageMetadata: { promptTokenCount: 3, candidatesTokenCount: 1, totalTokenCount: 4 }, modelVersion: model };
  response.writeHead(200, { "content-type": isStream ? "text/event-stream" : "application/json" });
  response.end(isStream ? `data: ${JSON.stringify(message)}\n\n` : JSON.stringify(message));
});
await new Promise(resolveListen => server.listen(0, "127.0.0.1", resolveListen));
const endpoint = `http://127.0.0.1:${server.address().port}`;
const settings = { security: { auth: { selectedType: "gemini-api-key" }, folderTrust: { enabled: false } }, telemetry: { enabled: false }, privacy: { usageStatisticsEnabled: false }, tools: { core: [] }, hooksConfig: { enabled: false }, mcpServers: {}, general: { enableAutoUpdate: false } };
await writeFile(join(config, "settings.json"), JSON.stringify(settings));
await writeFile(join(config, ".env"), `GEMINI_API_KEY='${key}'\nGOOGLE_GEMINI_BASE_URL='${endpoint}'\nGEMINI_MODEL='${model}'\n`);
await writeFile(join(config, "GEMINI.md"), original);
await writeFile(join(root, "system.json"), "{}");
const originalSettings = await readFile(join(config, "settings.json")), originalEnv = await readFile(join(config, ".env"));
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH";
const launcher = resolve(dirname(entry), "../../../.bin");
assert((await readFile(join(launcher, "gemini.cmd"))).length > 0, "需要真实 npm wrapper");
const pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const found = (await Promise.all(["gemini.exe", "gemini.cmd"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!found) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [launcher, dirname(process.execPath), ...pathList].join(delimiter), GEMINI_CLI_HOME: home, GEMINI_CLI_NO_RELAUNCH: "1", GEMINI_CLI_SYSTEM_SETTINGS_PATH: join(root, "system.json"), GEMINI_CLI_SYSTEM_DEFAULTS_PATH: join(root, "system.json"), DO_NOT_TRACK: "1", NO_COLOR: "1", AGENT_DOCK_GEMINI_PROMPT_ROOT: root, AGENT_DOCK_GEMINI_PROMPT_ENTRY: entry, AGENT_DOCK_NODE_PATH: process.execPath });
async function run(command, argumentList, cwd, timeout) {
  const child = spawn(command, argumentList, { cwd, env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  const chunkList = [], stdoutList = []; child.stdout.on("data", chunk => { chunkList.push(chunk); stdoutList.push(chunk); }); child.stderr.on("data", chunk => chunkList.push(chunk));
  const timer = setTimeout(() => child.kill(), timeout);
  const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); }); clearTimeout(timer);
  return { exitCode, stdout: Buffer.concat(stdoutList).toString("utf8").replaceAll(key, "<fixture-redacted>"), output: Buffer.concat(chunkList).toString("utf8").replaceAll(key, "<fixture-redacted>") };
}
try {
  const version = await run(process.execPath, [entry, "--version"], project, 30000);
  assert.equal(version.exitCode, 0); assert.equal(version.stdout.trim(), "0.64.0");
  if (preflight) {
    for (const nextPhase of ["base", "custom", "project", "budget"]) {
      phase = nextPhase;
      if (phase === "custom") { await writeFile(join(config, "settings.json"), JSON.stringify({ ...settings, context: { fileName: "CUSTOM.md" } })); await writeFile(join(config, "CUSTOM.md"), "custom-context-f3d6e1\n"); }
      if (phase === "project") { await mkdir(join(project, ".gemini")); await writeFile(join(project, ".gemini/settings.json"), JSON.stringify({ context: { fileName: "PROJECT.md" } })); await writeFile(join(project, "PROJECT.md"), "project-context-87c12d\n"); }
      if (phase === "budget") await writeFile(join(config, "GEMINI.md"), original + "a".repeat(1024 * 1024 - 200) + "\nbudget-tail-9f851a\n");
      const offset = requestList.length;
      const observed = await run(process.execPath, [entry, "--prompt", "configuration fixture", "--output-format", "text", "--extensions", "none"], project, 45000);
      const sampleList = requestList.slice(offset).filter(item => item.pathname.endsWith(":streamGenerateContent") || item.pathname.endsWith(":generateContent"));
      await writeFile(join(root, `phase-${phase}.json`), JSON.stringify({ exitCode: observed.exitCode, sampleList }, null, 2));
      assert.equal(observed.exitCode, 0); assert(sampleList.length > 0 && sampleList.every(item => item.originalOccurrenceCount === 1));
      if (phase === "custom") assert(sampleList.some(item => item.customObserved));
      if (phase === "project") assert(sampleList.some(item => item.projectObserved));
      if (phase === "budget") assert(sampleList.some(item => item.tailObserved));
    }
  } else {
    const observed = await run("cargo", ["test", "--lib", "gemini_prompt_real_production_and_keychain", "--", "--ignored", "--nocapture"], resolve("src-tauri"), 180000);
    await writeFile(join(root, "native-test.txt"), observed.output);
    await writeFile(join(root, "native-observation.json"), JSON.stringify({ exitCode: observed.exitCode, requestList }, null, 2));
    assert.equal(observed.exitCode, 0, "正式服务与原生验证必须通过，失败现场保留");
    assert.deepEqual(await readFile(join(config, "settings.json")), originalSettings);
    assert.deepEqual(await readFile(join(config, ".env")), originalEnv);
    assert(requestList.some(item => item.originalOccurrenceCount === 1 && !item.editedObserved));
    assert(requestList.some(item => item.editedObserved && item.originalOccurrenceCount === 0));
    assert(requestList.some(item => item.reimportedObserved && item.originalOccurrenceCount === 0));
    assert(requestList.some(item => !item.editedObserved && !item.reimportedObserved && item.originalOccurrenceCount === 0 && !item.markerObserved));
  }
  assert(requestList.every(item => item.keyMatches && !item.bearerPresent));
  const report = { root, preflight, version: "0.64.0", entrySha256: createHash("sha256").update(await readFile(entry)).digest("hex"), remoteAccountUsed: false, requestList, ...(preflight ? {} : JSON.parse(await readFile(join(root, "production-report.json"), "utf8"))) };
  await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2)); console.log(JSON.stringify(report));
} finally { server.closeAllConnections(); await new Promise(resolveClose => server.close(resolveClose)); }
