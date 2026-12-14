import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { access, copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { delimiter, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import http from "node:http";

// 摘要固定的真实 CLI；仅在随机隔离目录使用合成凭据和回环模型。
const executable = "C:/Users/Yuwan/.local/bin/claude.exe";
const executableSha256 = createHash("sha256").update(await readFile(executable)).digest("hex");
assert.equal(executableSha256, "af5bf1f1b2aadffc768eccd787084c6fdf9ba81624cbe96c1c6d9ac1a1550231");
const uuid = randomUUID(), root = resolve(`.playwright-mcp/native-skills-${uuid}`);
await mkdir(root); await writeFile(join(root, ".agent-dock-fixture"), uuid);
const home = join(root, "native"), project = join(root, "project"), bin = join(root, "bin");
for (const directory of [home, project, bin]) await mkdir(directory);
await copyFile(executable, join(bin, "claude.exe"));
const secret = `synthetic-native-skills-${randomUUID()}`, requestList = [];
const server = http.createServer(async (request, response) => {
  try {
    let body = "";
    for await (const chunk of request) { body += chunk; if (body.length > 8 * 1024 * 1024) { response.writeHead(413).end(); return; } }
    const payload = JSON.parse(body || "{}"), pathname = new URL(request.url, "http://127.0.0.1").pathname;
    if (pathname.endsWith("/count_tokens")) { response.writeHead(200, { "content-type": "application/json" }).end('{"input_tokens":3}'); return; }
    if (pathname !== "/v1/messages") { response.writeHead(404).end(); return; }
    const phase = (await readFile(join(root, "phase.txt"), "utf8")).trim();
    const text = JSON.stringify({ system: payload.system, messages: payload.messages, tools: payload.tools });
    const descriptionObserved = text.includes("Native skill fixture"), bodyObserved = text.includes("Native body marker") || text.includes("Updated native body marker");
    const updatedBodyObserved = text.includes("Updated native body marker");
    const shouldInvoke = phase !== "disabled" && descriptionObserved && !bodyObserved && !requestList.some(entry => entry.phase === phase && entry.requestedInvocation);
    requestList.push({ phase, keyMatches: request.headers["x-api-key"] === secret, descriptionObserved, bodyObserved, updatedBodyObserved, requestedInvocation: shouldInvoke });
    const content = shouldInvoke ? { type: "tool_use", id: "toolu_skill_fixture", name: "Skill", input: { skill: "native-skill-fixture" } } : { type: "text", text: "agent-dock-skills-fixture-ok" };
    const message = { id: "msg_skill_fixture", type: "message", role: "assistant", model: "fixture-skill-model", content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 3, output_tokens: 0 } };
    if (!payload.stream) { response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ ...message, content: [content], stop_reason: shouldInvoke ? "tool_use" : "end_turn" })); return; }
    response.writeHead(200, { "content-type": "text/event-stream" });
    const block = shouldInvoke ? { ...content, input: {} } : { type: "text", text: "" };
    const delta = shouldInvoke ? { type: "input_json_delta", partial_json: JSON.stringify(content.input) } : { type: "text_delta", text: content.text };
    for (const event of [{ type: "message_start", message }, { type: "content_block_start", index: 0, content_block: block }, { type: "content_block_delta", index: 0, delta }, { type: "content_block_stop", index: 0 }, { type: "message_delta", delta: { stop_reason: shouldInvoke ? "tool_use" : "end_turn", stop_sequence: null }, usage: { output_tokens: 1 } }, { type: "message_stop" }]) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
    response.end();
  } catch { response.writeHead(500).end(); }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
await writeFile(join(home, "settings.json"), JSON.stringify({ env: { ANTHROPIC_BASE_URL: `http://127.0.0.1:${server.address().port}`, ANTHROPIC_MODEL: "fixture-skill-model", ANTHROPIC_API_KEY: secret, ANTHROPIC_AUTH_TOKEN: "" }, permissions: { allow: ["Skill"] }, spinnerTipsEnabled: false }));
const pathKey = Object.keys(process.env).find(name => name.toUpperCase() === "PATH") ?? "PATH", pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const containsClaude = (await Promise.all(["claude.exe", "claude.cmd", "claude.bat"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!containsClaude) pathList.push(directory);
}
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC", "CARGO_HOME", "RUSTUP_HOME"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { [pathKey]: [bin, ...pathList].join(delimiter), CLAUDE_CONFIG_DIR: home, AGENT_DOCK_NATIVE_SKILL_ROOT: root, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1", DISABLE_TELEMETRY: "1", DISABLE_ERROR_REPORTING: "1" });
try {
  const child = spawn("cargo", ["test", "--manifest-path", "src-tauri/Cargo.toml", "--lib", "native_skill_production_and_system_keychain", "--", "--ignored", "--nocapture", "--test-threads=1"], { cwd: process.cwd(), env: environment, windowsHide: true });
  const chunkList = [];
  child.stdout.on("data", chunk => chunkList.push(chunk)); child.stderr.on("data", chunk => chunkList.push(chunk));
  const exitCode = await new Promise((done, reject) => { child.once("error", reject); child.once("close", done); });
  await writeFile(join(root, "cargo-output.txt"), Buffer.concat(chunkList).toString().replaceAll(secret, "<fixture-redacted>"));
  await writeFile(join(root, "request-report.json"), JSON.stringify({ root, exitCode, executableSha256, requestList }, null, 2));
  assert.equal(exitCode, 0, `原生联合测试失败，检查 ${root}/cargo-output.txt`);
  const backend = JSON.parse(await readFile(join(root, "backend-report.json"), "utf8"));
  assert.equal(backend.keychainCleanedCount, 6); assert.equal(backend.pendingCount, 0); assert(backend.settingsUnchanged);
  assert(requestList.every(entry => entry.keyMatches));
  for (const phase of ["enabled", "updated"]) { assert(requestList.some(entry => entry.phase === phase && entry.descriptionObserved)); assert(requestList.some(entry => entry.phase === phase && entry.requestedInvocation)); assert(requestList.some(entry => entry.phase === phase && entry.bodyObserved)); }
  assert(requestList.some(entry => entry.phase === "updated" && entry.updatedBodyObserved));
  const disabled = requestList.filter(entry => entry.phase === "disabled"); assert(disabled.length > 0 && disabled.every(entry => !entry.descriptionObserved && !entry.bodyObserved));
  console.log(JSON.stringify({ root, ...backend, requestList }));
} finally { server.closeAllConnections(); await new Promise(done => server.close(done)); }
