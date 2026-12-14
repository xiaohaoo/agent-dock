import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, copyFile, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { delimiter, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 固定官方二进制，使用随机 CODEX_HOME、合成认证与回环模型；不写原用户目录。
const executable = process.argv[2];
assert(executable && isAbsolute(executable), "需要官方 Codex 0.162.1 二进制绝对路径");
const executableSha256 = createHash("sha256").update(await readFile(executable)).digest("hex");
assert.equal(executableSha256, "dd13bdb162a184fa04039488b234a8258ef9b76f84e926c505d5742b19249a6a");
const preflight = process.argv.includes("--preflight"), id = randomUUID();
const root = resolve(`.playwright-mcp/codex-skills-${id}`), home = join(root, "home"), project = join(root, "project"), bin = join(root, "bin");
await mkdir(root); await writeFile(join(root, ".agent-dock-fixture"), id);
for (const directory of [home, project, bin]) await mkdir(directory);
await mkdir(join(project, ".git")); const binary = join(bin, "codex.exe"); await copyFile(executable, binary);
const key = `synthetic-skills-${randomUUID()}`, fixtureModel = "fixture-skill-model", expectedText = "agent-dock-skills-fixture-ok";
const requestList = []; let phase = "catalog";
const server = http.createServer(async (request, response) => {
  try {
    let body = "";
    for await (const chunk of request) { body += chunk; if (body.length > 8 * 1024 * 1024) { response.writeHead(413).end(); return; } }
    const payload = JSON.parse(body || "{}"), pathname = new URL(request.url, "http://127.0.0.1").pathname;
    if (pathname !== "/v1/responses") { response.writeHead(404).end(); return; }
    if (!preflight) phase = (await readFile(join(root, "phase.txt"), "utf8")).trim();
    const text = JSON.stringify({ instructions: payload.instructions, input: payload.input });
    requestList.push({ phase, model: payload.model, keyMatches: request.headers.authorization === `Bearer ${key}`, descriptionObserved: text.includes("Native skill fixture"), bodyObserved: text.includes("Native body marker") || text.includes("Updated native body marker"), updatedBodyObserved: text.includes("Updated native body marker"), workspaceObserved: text.includes("Workspace skill marker") });
    const index = requestList.length;
    const item = { id: `msg_skill_${index}`, type: "message", role: "assistant", status: "completed", content: [{ type: "output_text", text: expectedText, annotations: [] }] };
    const completed = { id: `resp_skill_${index}`, object: "response", status: "completed", model: fixtureModel, output: [item], usage: { input_tokens: 3, output_tokens: 1, total_tokens: 4 } };
    if (!payload.stream) { response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(completed)); return; }
    response.writeHead(200, { "content-type": "text/event-stream" });
    for (const event of [{ type: "response.created", response: { ...completed, status: "in_progress", output: [] } }, { type: "response.output_item.added", output_index: 0, item: { ...item, status: "in_progress", content: [] } }, { type: "response.content_part.added", item_id: item.id, output_index: 0, content_index: 0, part: { type: "output_text", text: "", annotations: [] } }, { type: "response.output_text.delta", item_id: item.id, output_index: 0, content_index: 0, delta: expectedText }, { type: "response.output_text.done", item_id: item.id, output_index: 0, content_index: 0, text: expectedText }, { type: "response.content_part.done", item_id: item.id, output_index: 0, content_index: 0, part: item.content[0] }, { type: "response.output_item.done", output_index: 0, item }, { type: "response.completed", response: completed }]) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
    response.end();
  } catch { response.writeHead(500).end(); }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
const initial = `# Preserve isolated user configuration\nmodel="${fixtureModel}"\nmodel_provider="agent_dock"\n[model_providers.agent_dock]\nname="Agent Dock"\nbase_url="http://127.0.0.1:${server.address().port}/v1"\nwire_api="responses"\nexperimental_bearer_token="${key}"\n[skills.bundled]\nenabled=false\n`;
await writeFile(join(home, "config.toml"), initial); await writeFile(join(home, "auth.json"), '{"OPENAI_API_KEY":"isolated-unused-key"}');
const originalAuth = await readFile(join(home, "auth.json"));
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH", pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const found = (await Promise.all(["codex.exe", "codex.cmd"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!found) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC", "CARGO_HOME", "RUSTUP_HOME"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [bin, ...pathList].join(delimiter), CODEX_HOME: home, DO_NOT_TRACK: "1", NO_COLOR: "1", AGENT_DOCK_CODEX_SKILL_ROOT: root, AGENT_DOCK_CODEX_SKILL_BINARY: binary });
async function run(command, argumentList, cwd, timeout = 90000) {
  const child = spawn(command, argumentList, { cwd, env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  const stdoutList = [], stderrList = []; child.stdout.on("data", chunk => stdoutList.push(chunk)); child.stderr.on("data", chunk => stderrList.push(chunk));
  const timer = setTimeout(() => child.kill(), timeout);
  const exitCode = await new Promise((done, reject) => { child.once("error", reject); child.once("close", done); }); clearTimeout(timer);
  return { exitCode, stdout: Buffer.concat(stdoutList).toString().replaceAll(key, "<fixture-redacted>"), stderr: Buffer.concat(stderrList).toString().replaceAll(key, "<fixture-redacted>") };
}
try {
  // 该位置来自 Win32 Known Folder，不把环境变量覆盖当作隔离证明。
  const profile = await run("powershell", ["-NoProfile", "-NonInteractive", "-Command", "[Environment]::GetFolderPath('UserProfile')"], root, 15000);
  assert.equal(profile.exitCode, 0); const alias = join(profile.stdout.trim(), ".agents/skills");
  await assert.rejects(access(alias), { code: "ENOENT" }, "验证要求原用户共享 Skills 根不存在，避免读取用户资源");
  const version = await run(binary, ["--version"], root, 15000); assert.equal(version.exitCode, 0); assert.equal(version.stdout.trim(), "codex-cli 0.162.1");
  if (preflight) {
    const target = join(home, "skills/fixture"); await mkdir(target, { recursive: true });
    for (const nextPhase of ["catalog", "enabled", "updated", "native-name-disabled", "native-path-disabled", "disabled"]) {
      phase = nextPhase;
      if (phase === "disabled") await rm(join(target, "SKILL.md"));
      else await writeFile(join(target, "SKILL.md"), `---\nname: native-skill-fixture\ndescription: Native skill fixture\n---\n${phase === "updated" ? "Updated native body marker" : "Native body marker"}\n`);
      let policy = "";
      if (phase === "native-name-disabled") policy = '\n[[skills.config]]\nname="native-skill-fixture"\nenabled=false\n';
      if (phase === "native-path-disabled") policy = `\n[[skills.config]]\npath=${JSON.stringify(join(target, "SKILL.md"))}\nenabled=false\n`;
      await writeFile(join(home, "config.toml"), initial + policy);
      const observed = await run(binary, ["exec", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only", "--color", "never", phase === "catalog" ? "configuration fixture" : "$native-skill-fixture configuration fixture"], project);
      await writeFile(join(root, `phase-${phase}.json`), JSON.stringify(observed, null, 2)); assert.equal(observed.exitCode, 0); assert(observed.stdout.includes(expectedText));
    }
  } else {
    const observed = await run("cargo", ["test", "--manifest-path", resolve("src-tauri/Cargo.toml"), "--lib", "codex_skill_production_and_system_keychain", "--", "--ignored", "--nocapture", "--test-threads=1"], resolve("."), 240000);
    await writeFile(join(root, "cargo-output.txt"), observed.stdout + observed.stderr); assert.equal(observed.exitCode, 0, `联合测试失败，检查 ${root}/cargo-output.txt`);
    assert.equal(await readFile(join(home, "config.toml"), "utf8"), initial);
  }
  for (const sample of ["enabled", "updated"]) assert(requestList.some(item => item.phase === sample && item.descriptionObserved && item.bodyObserved));
  assert(requestList.some(item => item.phase === "updated" && item.updatedBodyObserved));
  for (const sample of preflight ? ["native-name-disabled", "native-path-disabled", "disabled"] : ["disabled"]) { const list = requestList.filter(item => item.phase === sample); assert(list.length > 0 && list.every(item => !item.descriptionObserved && !item.bodyObserved)); }
  if (preflight) assert(requestList.some(item => item.phase === "catalog" && item.descriptionObserved && !item.bodyObserved));
  assert(requestList.every(item => item.keyMatches)); assert.deepEqual(await readFile(join(home, "auth.json")), originalAuth);
  const backend = preflight ? {} : JSON.parse(await readFile(join(root, "backend-report.json"), "utf8"));
  if (!preflight) { assert.equal(backend.keychainCleanedCount, 6); assert.equal(backend.pendingCount, 0); }
  const report = { root, preflight, version: "0.162.1", executableSha256, remoteAccountUsed: false, nativeSharedRootAbsent: true, ...backend, requestList };
  await writeFile(join(root, "report.json"), JSON.stringify(report, null, 2)); console.log(JSON.stringify(report));
} finally { await writeFile(join(root, "request-report.json"), JSON.stringify(requestList, null, 2)); server.closeAllConnections(); await new Promise(done => server.close(done)); }
