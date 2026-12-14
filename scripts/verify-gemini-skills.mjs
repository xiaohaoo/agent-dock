import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 精确官方入口、随机目录及合成认证；不访问真实账号或原用户工具目录。
const entry = process.argv[2];
assert(entry && isAbsolute(entry), "需要 Gemini CLI 0.64.0 官方 JS 入口绝对路径");
const preflight = process.argv.includes("--preflight");
const id = randomUUID(), root = resolve(`.playwright-mcp/gemini-skills-${id}`);
const home = join(root, "home"), config = join(home, ".gemini"), project = join(root, "project");
await mkdir(config, { recursive: true }); await mkdir(project); await mkdir(join(project, ".git"));
await writeFile(join(root, ".agent-dock-fixture"), id);
const key = `synthetic-skills-${randomUUID()}`, model = "gemini-2.5-flash";
const requestList = [], expectedText = "agent-dock-skills-fixture-ok";
let phase = "enabled";
const server = http.createServer(async (request, response) => {
  try {
    let body = "";
    for await (const chunk of request) { body += chunk; if (body.length > 8 * 1024 * 1024) { response.writeHead(413).end(); return; } }
    const payload = JSON.parse(body || "{}"), pathname = new URL(request.url, "http://127.0.0.1").pathname;
    if (pathname.endsWith(":countTokens")) { response.writeHead(200, { "content-type": "application/json" }).end('{"totalTokens":3}'); return; }
    if (!pathname.endsWith(":generateContent") && !pathname.endsWith(":streamGenerateContent")) { response.writeHead(404).end(); return; }
    if (!preflight) phase = (await readFile(join(root, "phase.txt"), "utf8")).trim();
    const text = JSON.stringify({ systemInstruction: payload.systemInstruction, contents: payload.contents });
    const descriptionObserved = text.includes("Native skill fixture"), bodyObserved = text.includes("Native body marker") || text.includes("Updated native body marker");
    const activationOffered = JSON.stringify(payload.tools ?? []).includes("activate_skill");
    const shouldInvoke = !["disabled", "native-disabled"].includes(phase) && descriptionObserved && activationOffered && !bodyObserved && !requestList.some(item => item.phase === phase && item.requestedInvocation);
    requestList.push({ phase, keyMatches: request.headers["x-goog-api-key"] === key, descriptionObserved, bodyObserved, updatedBodyObserved: text.includes("Updated native body marker"), activationOffered, requestedInvocation: shouldInvoke, functionResponseObserved: text.includes('"functionResponse"'), aliasObserved: text.includes("Alias skill marker"), workspaceObserved: text.includes("Workspace skill marker") });
    const parts = shouldInvoke ? [{ functionCall: { name: "activate_skill", args: { name: "native-skill-fixture" } } }] : [{ text: expectedText }];
    const message = { candidates: [{ content: { role: "model", parts }, finishReason: "STOP", index: 0 }], usageMetadata: { promptTokenCount: 3, candidatesTokenCount: 1, totalTokenCount: 4 }, modelVersion: model };
    const isStream = pathname.endsWith(":streamGenerateContent");
    response.writeHead(200, { "content-type": isStream ? "text/event-stream" : "application/json" });
    response.end(isStream ? `data: ${JSON.stringify(message)}\n\n` : JSON.stringify(message));
  } catch { response.writeHead(500).end(); }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
const settings = { security: { auth: { selectedType: "gemini-api-key" }, folderTrust: { enabled: false } }, telemetry: { enabled: false }, privacy: { usageStatisticsEnabled: false }, tools: { core: ["activate_skill"], allowed: ["activate_skill"] }, hooksConfig: { enabled: false }, mcpServers: {}, general: { enableAutoUpdate: false } };
await writeFile(join(config, "settings.json"), JSON.stringify(settings));
await writeFile(join(config, ".env"), `GEMINI_API_KEY='${key}'\nGOOGLE_GEMINI_BASE_URL='http://127.0.0.1:${server.address().port}'\nGEMINI_MODEL='${model}'\n`);
await writeFile(join(root, "system.json"), "{}");
const originalSettings = await readFile(join(config, "settings.json")), originalEnv = await readFile(join(config, ".env"));
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH";
const launcher = resolve(dirname(entry), "../../../.bin"), pathList = [];
assert((await readFile(join(launcher, "gemini.cmd"))).length > 0);
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const found = (await Promise.all(["gemini.exe", "gemini.cmd"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!found) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC", "CARGO_HOME", "RUSTUP_HOME"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [launcher, dirname(process.execPath), ...pathList].join(delimiter), GEMINI_CLI_HOME: home, GEMINI_CLI_NO_RELAUNCH: "1", GEMINI_CLI_SYSTEM_SETTINGS_PATH: join(root, "system.json"), GEMINI_CLI_SYSTEM_DEFAULTS_PATH: join(root, "system.json"), DO_NOT_TRACK: "1", NO_COLOR: "1", AGENT_DOCK_GEMINI_SKILL_ROOT: root, AGENT_DOCK_GEMINI_SKILL_ENTRY: entry, AGENT_DOCK_NODE_PATH: process.execPath });
async function run(command, argumentList, timeout) {
  const child = spawn(command, argumentList, { cwd: project, env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  const chunkList = [], stdoutList = []; child.stdout.on("data", chunk => { chunkList.push(chunk); stdoutList.push(chunk); }); child.stderr.on("data", chunk => chunkList.push(chunk));
  const timer = setTimeout(() => child.kill(), timeout);
  const exitCode = await new Promise((done, reject) => { child.once("error", reject); child.once("close", done); }); clearTimeout(timer);
  return { exitCode, stdout: Buffer.concat(stdoutList).toString().replaceAll(key, "<fixture-redacted>"), output: Buffer.concat(chunkList).toString().replaceAll(key, "<fixture-redacted>") };
}
try {
  const version = await run(process.execPath, [entry, "--version"], 30000);
  assert.equal(version.exitCode, 0); assert.equal(version.stdout.trim(), "0.64.0");
  if (preflight) {
    const target = join(config, "skills", "fixture"); await mkdir(target, { recursive: true });
    const alias = join(home, ".agents/skills/alias"), workspace = join(project, ".gemini/skills/workspace");
    for (const nextPhase of ["enabled", "updated", "alias", "workspace", "native-disabled", "disabled"]) {
      phase = nextPhase;
      if (phase === "disabled") await rm(join(target, "SKILL.md"));
      else await writeFile(join(target, "SKILL.md"), `---\nname: native-skill-fixture\ndescription: Native skill fixture\n---\n${phase === "updated" ? "Updated native body marker" : "Native body marker"}\n`);
      if (phase === "alias") { await mkdir(alias, { recursive: true }); await writeFile(join(alias, "SKILL.md"), "---\nname: native-skill-fixture\ndescription: Native skill fixture\n---\nAlias skill marker\n"); }
      if (phase === "workspace") { await rm(join(alias, "SKILL.md")); await mkdir(workspace, { recursive: true }); await writeFile(join(workspace, "SKILL.md"), "---\nname: native-skill-fixture\ndescription: Native skill fixture\n---\nWorkspace skill marker\n"); }
      if (phase === "native-disabled") { await rm(join(workspace, "SKILL.md")); await writeFile(join(config, "settings.json"), JSON.stringify({ ...settings, skills: { disabled: ["native-skill-fixture"] } })); }
      if (phase === "disabled") await writeFile(join(config, "settings.json"), JSON.stringify(settings));
      const observed = await run(process.execPath, [entry, "--prompt", "configuration fixture", "--output-format", "text", "--extensions", "none"], 60000);
      await writeFile(join(root, `phase-${phase}.txt`), observed.output);
      assert.equal(observed.exitCode, 0); assert(observed.stdout.includes(expectedText));
    }
  } else {
    const observed = await run("cargo", ["test", "--manifest-path", resolve("src-tauri/Cargo.toml"), "--lib", "gemini_skill_production_and_system_keychain", "--", "--ignored", "--nocapture", "--test-threads=1"], 240000);
    await writeFile(join(root, "cargo-output.txt"), observed.output);
    assert.equal(observed.exitCode, 0, `正式联合验证失败，检查 ${root}/cargo-output.txt`);
    assert.deepEqual(await readFile(join(config, "settings.json")), originalSettings); assert.deepEqual(await readFile(join(config, ".env")), originalEnv);
  }
  for (const nextPhase of ["enabled", "updated"]) { assert(requestList.some(item => item.phase === nextPhase && item.descriptionObserved && item.requestedInvocation)); assert(requestList.some(item => item.phase === nextPhase && item.bodyObserved && item.functionResponseObserved)); }
  assert(requestList.some(item => item.phase === "updated" && item.updatedBodyObserved));
  if (preflight) {
    assert(requestList.some(item => item.phase === "alias" && item.aliasObserved && item.functionResponseObserved && !item.bodyObserved));
    assert(requestList.some(item => item.phase === "workspace" && item.workspaceObserved && item.functionResponseObserved && !item.bodyObserved));
    const nativeDisabled = requestList.filter(item => item.phase === "native-disabled"); assert(nativeDisabled.length > 0 && nativeDisabled.every(item => !item.descriptionObserved && !item.bodyObserved));
  }
  const disabled = requestList.filter(item => item.phase === "disabled"); assert(disabled.length > 0 && disabled.every(item => !item.descriptionObserved && !item.bodyObserved));
  assert(requestList.every(item => item.keyMatches));
  const backend = preflight ? {} : JSON.parse(await readFile(join(root, "backend-report.json"), "utf8"));
  if (!preflight) { assert.equal(backend.keychainCleanedCount, 6); assert.equal(backend.pendingCount, 0); }
  const report = { root, preflight, version: "0.64.0", nodeVersion: process.version, nodeSha256: createHash("sha256").update(await readFile(process.execPath)).digest("hex"), entrySha256: createHash("sha256").update(await readFile(entry)).digest("hex"), remoteAccountUsed: false, ...backend, requestList };
  await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2)); console.log(JSON.stringify(report));
} finally { await writeFile(join(root, "request-report.json"), JSON.stringify(requestList, null, 2)); server.closeAllConnections(); await new Promise(done => server.close(done)); }
