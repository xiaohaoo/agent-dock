import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { mkdir, mkdtemp, readFile, readdir, writeFile } from "node:fs/promises";
import http from "node:http";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

// 在隔离目录观察原生配置和会话；不访问已有认证文件，也不调用远程模型。
const executablePath = process.argv[2];
assert(executablePath && isAbsolute(executablePath), "请提供待验证 CLI 的绝对路径");
const usesUserSettings = process.argv[3] === "--user-settings";
const observesSessions = process.argv.includes("--sessions");
const observesSessionTools = observesSessions && process.argv.includes("--session-tools");
const sessionTestBinary = process.argv.includes("--session-test") ? process.argv[process.argv.indexOf("--session-test") + 1] : undefined;
if (sessionTestBinary) assert(isAbsolute(sessionTestBinary), "会话测试程序必须使用绝对路径");
const dockTestBinary = process.argv[4];
if (dockTestBinary) assert(isAbsolute(dockTestBinary), "集成测试可执行文件必须使用绝对路径");
const workspacePath = resolve(fileURLToPath(new URL("..", import.meta.url)));
const fixtureRoot = await mkdtemp(join(workspacePath, ".playwright-mcp", "claude-native-"));
const fixtureKey = `agent-dock-fixture-${randomUUID()}`;
const fixtureModel = "agent-dock-native-fixture-model";
const requestList = [];
const expectedText = "agent-dock-native-fixture-ok";
const server = http.createServer(async (request, response) => {
  let body = "";
  for await (const chunk of request) {
    body += chunk;
    if (body.length > 4 * 1024 * 1024) { response.writeHead(413).end(); return; }
  }
  const payload = body ? JSON.parse(body) : {};
  const pathname = new URL(request.url, "http://127.0.0.1").pathname;
  requestList.push({ pathname, model: payload.model ?? null, keyMatches: request.headers["x-api-key"] === fixtureKey, bearerPresent: Boolean(request.headers.authorization) });
  if (pathname.endsWith("/count_tokens")) {
    response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ input_tokens: 3 }));
    return;
  }
  if (pathname !== "/v1/messages") { response.writeHead(404).end(); return; }
  // 工具列表为空，只请求不存在的工具以观察 CLI 自身产生的拒绝结果，不执行操作。
  const isToolResponse = observesSessionTools && requestList.filter(request => request.pathname === "/v1/messages").length === 1;
  const message = { id: isToolResponse ? "msg_fixture_tool" : "msg_fixture", type: "message", role: "assistant", model: fixtureModel, content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 3, output_tokens: 0 } };
  if (!payload.stream) {
    response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ ...message, content: [{ type: "text", text: expectedText }], stop_reason: "end_turn", usage: { input_tokens: 3, output_tokens: 1 } }));
    return;
  }
  response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
  for (const event of [
    { type: "message_start", message },
    ...(observesSessions ? [
      { type: "content_block_start", index: 0, content_block: { type: "thinking", thinking: "", signature: "" } },
      { type: "content_block_delta", index: 0, delta: { type: "thinking_delta", thinking: "Synthetic session reasoning." } },
      { type: "content_block_delta", index: 0, delta: { type: "signature_delta", signature: "fixture-signature" } },
      { type: "content_block_stop", index: 0 },
    ] : []),
    { type: "content_block_start", index: observesSessions ? 1 : 0, content_block: isToolResponse ? { type: "tool_use", id: "toolu_fixture", name: "agent_dock_unavailable_fixture", input: {} } : { type: "text", text: "" } },
    { type: "content_block_delta", index: observesSessions ? 1 : 0, delta: isToolResponse ? { type: "input_json_delta", partial_json: "{}" } : { type: "text_delta", text: expectedText } },
    { type: "content_block_stop", index: observesSessions ? 1 : 0 },
    { type: "message_delta", delta: { stop_reason: isToolResponse ? "tool_use" : "end_turn", stop_sequence: null }, usage: { output_tokens: 1 } },
    { type: "message_stop" },
  ]) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
  response.end();
});
await new Promise(resolveListen => server.listen(0, "127.0.0.1", resolveListen));
const endpoint = `http://127.0.0.1:${server.address().port}`;
const settings = { model: "old-top-level-model", env: { ANTHROPIC_BASE_URL: endpoint, ANTHROPIC_MODEL: fixtureModel, ANTHROPIC_API_KEY: fixtureKey, ANTHROPIC_AUTH_TOKEN: "" }, permissions: { allow: [] }, spinnerTipsEnabled: false };
const settingsPath = join(fixtureRoot, "settings.json");
await writeFile(settingsPath, dockTestBinary ? await readFile(join(workspacePath, "src-tauri/tests/fixtures/claude_code/2.1.220/settings-before.json")) : JSON.stringify(settings));
const environment = Object.fromEntries(["PATH", "PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { CLAUDE_CONFIG_DIR: fixtureRoot, CODEX_HOME: join(fixtureRoot, "unused-codex"), CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1", DISABLE_TELEMETRY: "1", DISABLE_ERROR_REPORTING: "1" });
environment.ANTHROPIC_AUTH_TOKEN = "agent-dock-fixture-inherited-bearer-must-not-send";

try {
  if (dockTestBinary) {
    const testEnvironment = { ...environment, PATH: `${dirname(executablePath)};${join(process.env.SystemRoot, "System32")}`, AGENT_DOCK_CLAUDE_FIXTURE_ROOT: fixtureRoot, AGENT_DOCK_CLAUDE_FIXTURE_ENDPOINT: endpoint, AGENT_DOCK_CLAUDE_FIXTURE_KEY: fixtureKey };
    const duplicatePath = join(fixtureRoot, "duplicate");
    await mkdir(duplicatePath);
    // 第二候选只用于发现，不执行；重复安装必须在启动任何候选前拒绝选择。
    await writeFile(join(duplicatePath, "claude.exe"), "agent-dock duplicate candidate fixture");
    for (const isDuplicateCheck of [true, false]) {
      const test = spawn(dockTestBinary, ["--ignored", "--exact", "tests::claude_direct::windows_claude_production_switch_uses_native_keychain_and_isolated_config_directory", "--nocapture"], { cwd: workspacePath, env: isDuplicateCheck ? { ...testEnvironment, PATH: `${duplicatePath};${testEnvironment.PATH}`, AGENT_DOCK_CLAUDE_DUPLICATE_CHECK: "1" } : testEnvironment, windowsHide: true });
      let output = "";
      test.stdout.on("data", chunk => { output += chunk; });
      test.stderr.on("data", chunk => { output += chunk; });
      const timer = setTimeout(() => test.kill(), 60000);
      const exitCode = await new Promise((resolveExit, reject) => { test.once("error", reject); test.once("close", resolveExit); });
      clearTimeout(timer);
      if (exitCode !== 0) console.error(output.replaceAll(fixtureKey, "<fixture-redacted>"));
      assert.equal(exitCode, 0, "真实 Agent Dock 发布、重复安装拒写和密钥链集成必须通过");
    }
    const duplicateReport = JSON.parse(await readFile(join(fixtureRoot, "duplicate-report.json"), "utf8"));
    const projectionReport = JSON.parse(await readFile(join(fixtureRoot, "projection-report.json"), "utf8"));
    console.log(JSON.stringify({ duplicateReport, projectionReport }));
  }
  const argumentList = usesUserSettings ? ["--safe-mode"] : ["--bare", "--settings", settingsPath];
  argumentList.push("--print", "--setting-sources", "user", ...(observesSessions ? ["--session-id", randomUUID()] : ["--no-session-persistence"]), "--tools", "", "--disable-slash-commands", "--system-prompt", "Reply only with the fixture response.", "configuration fixture");
  const child = spawn(executablePath, argumentList, { cwd: fixtureRoot, env: environment, windowsHide: true });
  let stdout = "";
  let stderrLength = 0;
  child.stdout.on("data", chunk => { if (stdout.length < 1024 * 1024) stdout += chunk; });
  child.stderr.on("data", chunk => { stderrLength += chunk.length; });
  const timer = setTimeout(() => child.kill(), 45000);
  const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); });
  clearTimeout(timer);
  const report = { usesUserSettings, executableSha256: createHash("sha256").update(await readFile(executablePath)).digest("hex"), exitCode, outputMatches: stdout.trim() === expectedText, stderrLength, requestList };
  await writeFile(join(fixtureRoot, "report.json"), JSON.stringify(report, null, 2));
  console.log(JSON.stringify({ fixtureRoot, ...report }));
  assert.equal(exitCode, 0, "原生 CLI 必须正常结束");
  assert(report.outputMatches, "CLI 必须读取本地服务返回的夹具文本");
  const messageList = requestList.filter(request => request.pathname === "/v1/messages");
  assert(messageList.length > 0 && messageList.every(request => request.model === fixtureModel && request.keyMatches && !request.bearerPresent), "模型及认证必须只来自目标 settings");
  if (observesSessions) {
    const sessionPathList = (await readdir(fixtureRoot, { recursive: true })).filter(path => path.endsWith(".jsonl"));
    assert(sessionPathList.length > 0, "真实 CLI 必须写入持久会话日志");
    for (const path of sessionPathList) {
      assert(!(await readFile(join(fixtureRoot, path))).includes(Buffer.from(fixtureKey)), "原生会话日志不能包含合成 API Key");
    }
    await writeFile(join(fixtureRoot, "session-report.json"), JSON.stringify({ sessionPathList }, null, 2));
    console.log(JSON.stringify({ sessionPathList }));
    if (sessionTestBinary) {
      const duplicatePath = join(fixtureRoot, "session-duplicate");
      await mkdir(duplicatePath);
      await writeFile(join(duplicatePath, "claude.exe"), "agent-dock duplicate candidate fixture");
      for (const duplicateCheck of [false, true]) {
        const child = spawn(sessionTestBinary, ["--ignored", "--exact", "tests::claude_session::windows_claude_native_sessions_use_production_discovery_index_and_restore_command", "--nocapture"], {
          cwd: workspacePath,
          env: { ...environment, PATH: `${duplicateCheck ? `${duplicatePath};` : ""}${dirname(executablePath)};${join(process.env.SystemRoot, "System32")}`, AGENT_DOCK_CLAUDE_SESSION_ROOT: fixtureRoot, ...(duplicateCheck ? { AGENT_DOCK_CLAUDE_SESSION_DUPLICATE_CHECK: "1" } : {}) },
          windowsHide: true,
        });
        let output = "";
        child.stdout.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
        child.stderr.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
        const timeout = setTimeout(() => child.kill(), 60000);
        const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); });
        clearTimeout(timeout);
        if (exitCode !== 0) console.error(output.replaceAll(fixtureKey, "<fixture-redacted>"));
        assert.equal(exitCode, 0, "正式发现、索引、查询、恢复命令及重复安装拒绝必须通过");
      }
      console.log(JSON.stringify({
        sessionIndexReport: JSON.parse(await readFile(join(fixtureRoot, "session-index-report.json"), "utf8")),
        sessionDuplicateReport: JSON.parse(await readFile(join(fixtureRoot, "session-duplicate-report.json"), "utf8")),
      }));
      let checkedFileCount = 0;
      for (const suffix of ["", "-wal"]) {
        try {
          const content = await readFile(join(fixtureRoot, "session-agent-dock/config/config.db") + suffix);
          assert(!content.includes(Buffer.from(fixtureKey)), "会话索引数据库或 WAL 不能包含合成 API Key");
          checkedFileCount++;
        } catch (error) { if (error.code !== "ENOENT") throw error; }
      }
      assert(checkedFileCount > 0, "必须实际核对索引数据库");
      const securityReport = { sourceCredentialAbsent: true, databaseCredentialAbsent: true, checkedFileCount };
      await writeFile(join(fixtureRoot, "session-security-report.json"), JSON.stringify(securityReport));
      console.log(JSON.stringify({ securityReport }));
    }
  }
} finally {
  server.closeAllConnections();
  await new Promise(resolveClose => server.close(resolveClose));
}
