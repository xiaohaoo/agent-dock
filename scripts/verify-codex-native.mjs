import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { copyFile, mkdir, mkdtemp, readFile, readdir, stat, writeFile } from "node:fs/promises";
import { createReadStream } from "node:fs";
import http from "node:http";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

// 仅验证原生配置读取；固定响应来自本地观察夹具，不调用远程模型或执行工具。
const executablePath = process.argv[2];
assert(executablePath && isAbsolute(executablePath), "请提供待验证 CLI 的绝对路径");
const persistSessions = process.argv.includes("--sessions");
const resumeSession = process.argv.includes("--session-resume");
assert(!resumeSession || persistSessions, "恢复探测需要 --sessions");
const sessionTestIndex = process.argv.indexOf("--session-test");
const sessionTestBinary = sessionTestIndex >= 0 ? process.argv[sessionTestIndex + 1] : undefined;
if (sessionTestIndex >= 0) assert(sessionTestBinary && isAbsolute(sessionTestBinary), "会话集成测试需要绝对路径");
assert(!sessionTestBinary || persistSessions, "会话集成测试需要 --sessions");
const dockTestBinary = process.argv[3]?.startsWith("--") ? undefined : process.argv[3];
if (dockTestBinary) assert(isAbsolute(dockTestBinary), "集成测试可执行文件必须使用绝对路径");
const managedSourceIndex = process.argv.indexOf("--managed-source");
const managedSource = managedSourceIndex >= 0 ? process.argv[managedSourceIndex + 1] : undefined;
if (managedSourceIndex >= 0) assert(managedSource && isAbsolute(managedSource) && dockTestBinary, "受管验证需要绝对发行目录与测试exe");
const workspacePath = resolve(fileURLToPath(new URL("..", import.meta.url)));
const fixtureRoot = await mkdtemp(join(workspacePath, ".playwright-mcp", "codex-native-"));
console.log(JSON.stringify({ fixtureRoot, managed: Boolean(managedSource) }));
let launchExecutablePath = executablePath;
async function verifyManagedSource() {
  const release = JSON.parse(await readFile(join(fixtureRoot, "official-release.json"), "utf8"));
  assert.equal(release.tag_name, "rust-v0.162.1"); assert.equal(release.draft, false); assert.equal(release.prerelease, false);
  const recordList = [];
  for (const [name, relativePath] of [["codex-x86_64-pc-windows-msvc.exe", "bin/codex.exe"], ["codex-command-runner-x86_64-pc-windows-msvc.exe", "codex-resources/codex-command-runner.exe"], ["codex-windows-sandbox-setup-x86_64-pc-windows-msvc.exe", "codex-resources/codex-windows-sandbox-setup.exe"]]) {
    const assetList = release.assets.filter(asset => asset.name === name); assert.equal(assetList.length, 1); const asset = assetList[0];
    assert.equal(asset.browser_download_url, `https://github.com/openai/codex/releases/download/rust-v0.162.1/${name}`);
    const path = join(managedSource, relativePath); assert.equal((await stat(path)).size, asset.size);
    const hash = createHash("sha256"); for await (const chunk of createReadStream(path)) hash.update(chunk);
    const sha256 = hash.digest("hex"); assert.equal(asset.digest, `sha256:${sha256}`); recordList.push({ name, size: asset.size, sha256 });
  }
  return recordList;
}
let managedSourceBefore;
if (managedSource) {
  await copyFile(join(workspacePath, ".playwright-mcp/cli-native-source/official-release.json"), join(fixtureRoot, "official-release.json"));
  managedSourceBefore = await verifyManagedSource();
  await writeFile(join(fixtureRoot, "source-integrity-before.json"), JSON.stringify(managedSourceBefore, null, 2));
}
const fixtureKey = `agent-dock-fixture-${randomUUID()}`;
const fixtureModel = "agent-dock-native-fixture-model";
const expectedText = "agent-dock-native-fixture-ok";
const requestList = [];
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
  requestList.push({ pathname, model: payload.model ?? null, bearerMatches: request.headers.authorization === `Bearer ${fixtureKey}`, apiKeyPresent: Boolean(request.headers["x-api-key"]) });
  if (pathname !== "/v1/responses") { response.writeHead(404).end(); return; }
  const responseIndex = requestList.length;
  const item = { id: `msg_fixture_${responseIndex}`, type: "message", role: "assistant", status: "completed", content: [{ type: "output_text", text: expectedText, annotations: [] }] };
  const reasoning = { id: `rs_fixture_${responseIndex}`, type: "reasoning", summary: [{ type: "summary_text", text: "Synthetic session reasoning." }] };
  const outputIndex = persistSessions ? 1 : 0;
  const completed = { id: `resp_fixture_${responseIndex}`, object: "response", status: "completed", model: fixtureModel, output: persistSessions ? [reasoning, item] : [item], usage: persistSessions ? { input_tokens: 10, input_tokens_details: { cached_tokens: 4 }, output_tokens: 3, output_tokens_details: { reasoning_tokens: 2 }, total_tokens: 13 } : { input_tokens: 3, output_tokens: 1, total_tokens: 4 } };
  if (!payload.stream) {
    response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(completed));
    return;
  }
  response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
  for (const event of [
    { type: "response.created", response: { ...completed, status: "in_progress", output: [] } },
    ...(persistSessions ? [
      { type: "response.output_item.added", output_index: 0, item: { ...reasoning, summary: [] } },
      { type: "response.reasoning_summary_part.added", item_id: reasoning.id, output_index: 0, summary_index: 0, part: { type: "summary_text", text: "" } },
      { type: "response.reasoning_summary_text.delta", item_id: reasoning.id, output_index: 0, summary_index: 0, delta: reasoning.summary[0].text },
      { type: "response.reasoning_summary_text.done", item_id: reasoning.id, output_index: 0, summary_index: 0, text: reasoning.summary[0].text },
      { type: "response.reasoning_summary_part.done", item_id: reasoning.id, output_index: 0, summary_index: 0, part: reasoning.summary[0] },
      { type: "response.output_item.done", output_index: 0, item: reasoning },
    ] : []),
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
const endpoint = `http://127.0.0.1:${server.address().port}/v1`;
await writeFile(join(fixtureRoot, "config.toml"), dockTestBinary ? await readFile(join(workspacePath, "src-tauri/tests/fixtures/codex/0.162.1/config-before.toml")) : `# 原生配置读取的公开合成夹具\nmodel = "${fixtureModel}"\nmodel_provider = "agent_dock"\n\n[model_providers.agent_dock]\nname = "Agent Dock"\nbase_url = "${endpoint}"\nwire_api = "responses"\nexperimental_bearer_token = "${fixtureKey}"\n`);
const originalAuth = JSON.stringify({ OPENAI_API_KEY: "agent-dock-fixture-existing-native-key" });
await writeFile(join(fixtureRoot, "auth.json"), originalAuth);
const environment = Object.fromEntries(["PATH", "PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { CODEX_HOME: fixtureRoot, CLAUDE_CONFIG_DIR: join(fixtureRoot, "unused-claude"), DO_NOT_TRACK: "1", OPENAI_API_KEY: "agent-dock-fixture-inherited-key" });
try {
  if (dockTestBinary) {
    const testEnvironment = { ...environment, PATH: `${dirname(executablePath)};${join(process.env.SystemRoot, "System32")}`, AGENT_DOCK_CODEX_FIXTURE_ROOT: fixtureRoot, AGENT_DOCK_CODEX_FIXTURE_ENDPOINT: endpoint, AGENT_DOCK_CODEX_FIXTURE_KEY: fixtureKey };
    const duplicatePath = join(fixtureRoot, "duplicate");
    await mkdir(duplicatePath);
    // 第二候选只用于发现，发现重复安装后不能执行任一候选。
    await writeFile(join(duplicatePath, "codex.exe"), "agent-dock duplicate candidate fixture");
    if (managedSource) {
      const second = join(fixtureRoot, "external-two"); await mkdir(second);
      for (const directory of [duplicatePath, second]) await writeFile(join(directory, "codex.cmd"), '@echo off\r\necho observed>"%AGENT_DOCK_CODEX_FIXTURE_ROOT%\\external-executed.txt"\r\necho codex-cli 9.9.9\r\n');
      testEnvironment.PATH = `${duplicatePath};${second};${join(process.env.SystemRoot,"System32")}`;
      testEnvironment.AGENT_DOCK_CODEX_MANAGED_SOURCE = managedSource;
    }
    for (const isDuplicateCheck of managedSource ? [false] : [true, false]) {
      const test = spawn(dockTestBinary, ["--ignored", "--exact", "tests::codex_direct::windows_codex_production_switch_uses_native_keychain_and_isolated_config_directory", "--nocapture"], { cwd: workspacePath, env: isDuplicateCheck ? { ...testEnvironment, PATH: `${duplicatePath};${testEnvironment.PATH}`, AGENT_DOCK_CODEX_DUPLICATE_CHECK: "1" } : testEnvironment, windowsHide: true });
      let output = "";
      test.stdout.on("data", chunk => { output += chunk; });
      test.stderr.on("data", chunk => { output += chunk; });
      const timer = setTimeout(() => test.kill(), managedSource ? 600000 : 60000);
      const exitCode = await new Promise((resolveExit, reject) => { test.once("error", reject); test.once("close", resolveExit); });
      clearTimeout(timer);
      await writeFile(join(fixtureRoot, isDuplicateCheck ? "duplicate-test-output.txt" : "projection-test-output.txt"), output.replaceAll(fixtureKey, "<fixture-redacted>"));
      if (exitCode !== 0) console.error(output.replaceAll(fixtureKey, "<fixture-redacted>"));
      assert.equal(exitCode, 0, "真实 Agent Dock 发布、重复安装拒写和密钥链集成必须通过");
    }
    const projectionReport = JSON.parse(await readFile(join(fixtureRoot, "projection-report.json"), "utf8"));
    if (managedSource) { assert(projectionReport.managedExecutable && isAbsolute(projectionReport.managedExecutable)); launchExecutablePath = projectionReport.managedExecutable; }
    console.log(JSON.stringify({ duplicateReport: managedSource ? null : JSON.parse(await readFile(join(fixtureRoot, "duplicate-report.json"), "utf8")), projectionReport }));
  }
  const child = spawn(launchExecutablePath, ["exec", ...(persistSessions ? [] : ["--ephemeral"]), "--skip-git-repo-check", "--sandbox", "read-only", "--ignore-rules", "--color", "never", "configuration fixture"], { cwd: fixtureRoot, env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  let stdout = "";
  let stderrLength = 0;
  child.stdout.on("data", chunk => { if (stdout.length < 1024 * 1024) stdout += chunk; });
  child.stderr.on("data", chunk => { stderrLength += chunk.length; });
  const timer = setTimeout(() => child.kill(), 45000);
  const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); });
  clearTimeout(timer);
  const nativeAuthUnchanged = await readFile(join(fixtureRoot, "auth.json"), "utf8") === originalAuth;
  const report = { executableSha256: createHash("sha256").update(await readFile(executablePath)).digest("hex"), exitCode, outputMatches: stdout.trim() === expectedText, nativeAuthUnchanged, stderrLength, requestList };
  await writeFile(join(fixtureRoot, "report.json"), JSON.stringify(report, null, 2));
  console.log(JSON.stringify({ fixtureRoot, ...report }));
  assert.equal(exitCode, 0, "原生 CLI 必须正常结束");
  assert(report.outputMatches, "CLI 必须读取本地服务返回的夹具文本");
  assert(nativeAuthUnchanged, "专用 Provider 切换不得改写原生登录文件");
  const responseList = requestList.filter(request => request.pathname === "/v1/responses");
  assert(responseList.length > 0 && responseList.every(request => request.model === fixtureModel && request.bearerMatches && !request.apiKeyPresent), "模型、协议路径和认证必须来自目标 config.toml");
  if (persistSessions) {
    const logPathList = (await readdir(join(fixtureRoot, "sessions"), { recursive: true })).filter(path => path.endsWith(".jsonl"));
    assert.equal(logPathList.length, 1, "原生 CLI 必须只生成一个主会话日志");
    let log = await readFile(join(fixtureRoot, "sessions", logPathList[0]), "utf8");
    if (resumeSession) {
      const sessionID = JSON.parse(log.split("\n")[0]).payload.session_id;
      assert.match(sessionID, /^[a-f0-9-]{36}$/);
      const resumed = spawn(executablePath, ["exec", "--sandbox", "read-only", "--ignore-rules", "--color", "never", "resume", "--skip-git-repo-check", sessionID, "configuration fixture resumed"], { cwd: fixtureRoot, env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
      let output = "";
      resumed.stdout.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
      resumed.stderr.on("data", () => {});
      const timer = setTimeout(() => resumed.kill(), 45000);
      const exitCode = await new Promise((resolveExit, reject) => { resumed.once("error", reject); resumed.once("close", resolveExit); });
      clearTimeout(timer);
      assert.equal(exitCode, 0, "隔离会话非交互恢复必须成功");
      assert.equal(output.trim(), expectedText);
      log = await readFile(join(fixtureRoot, "sessions", logPathList[0]), "utf8");
    }
    assert(!log.includes(fixtureKey), "原生日志不得含本次认证值");
    const sessionRequestList = requestList.filter(request => request.pathname === "/v1/responses");
    assert.equal(sessionRequestList.length, resumeSession ? 2 : 1);
    assert(sessionRequestList.every(request => request.model === fixtureModel && request.bearerMatches && !request.apiKeyPresent));
    assert.equal(await readFile(join(fixtureRoot, "auth.json"), "utf8"), originalAuth);
    await writeFile(join(fixtureRoot, "session-source-report.json"), JSON.stringify({ logPath: logPathList[0], credentialAbsent: true, eventCount: log.trim().split("\n").length, requestCount: sessionRequestList.length, nativeAuthUnchanged: true, resumedNonInteractive: resumeSession }, null, 2));
    console.log(JSON.stringify({ sessionSource: JSON.parse(await readFile(join(fixtureRoot, "session-source-report.json"), "utf8")) }));
    if (sessionTestBinary) {
      const testEnvironment = { ...environment, PATH: `${dirname(executablePath)};${join(process.env.SystemRoot, "System32")}`, AGENT_DOCK_CODEX_SESSION_ROOT: fixtureRoot, AGENT_DOCK_CODEX_SESSION_REQUEST_COUNT: String(resumeSession ? 2 : 1) };
      const duplicatePath = join(fixtureRoot, "session-duplicate");
      await mkdir(duplicatePath);
      await writeFile(join(duplicatePath, "codex.exe"), "agent-dock duplicate candidate fixture");
      for (const duplicateCheck of [false, true]) {
        const test = spawn(sessionTestBinary, ["--ignored", "--exact", "tests::codex_session::windows_codex_native_sessions_use_production_discovery_index_and_restore", "--nocapture"], { cwd: workspacePath, env: duplicateCheck ? { ...testEnvironment, PATH: `${duplicatePath};${testEnvironment.PATH}`, AGENT_DOCK_CODEX_SESSION_DUPLICATE_CHECK: "1" } : testEnvironment, windowsHide: true });
        let output = "";
        test.stdout.on("data", chunk => { output += chunk; });
        test.stderr.on("data", chunk => { output += chunk; });
        const timer = setTimeout(() => test.kill(), 60000);
        const exitCode = await new Promise((resolveExit, reject) => { test.once("error", reject); test.once("close", resolveExit); });
        clearTimeout(timer);
        if (exitCode !== 0) console.error(output.replaceAll(fixtureKey, "<fixture-redacted>"));
        assert.equal(exitCode, 0, "Codex 原生会话正式服务与重复来源拒绝必须通过");
      }
      let checkedFileCount = 0;
      for (const name of ["config.db", "config.db-wal"]) {
        try {
          const bytes = await readFile(join(fixtureRoot, "session-agent-dock", "config", name));
          assert(!bytes.includes(Buffer.from(fixtureKey)), "索引数据库不得含本次原生认证值");
          checkedFileCount += 1;
        } catch (error) { if (error.code !== "ENOENT") throw error; }
      }
      assert(checkedFileCount > 0);
      await writeFile(join(fixtureRoot, "session-security-report.json"), JSON.stringify({ sourceCredentialAbsent: true, databaseCredentialAbsent: true, checkedFileCount }));
      console.log(JSON.stringify({ sessionReport: JSON.parse(await readFile(join(fixtureRoot, "session-index-report.json"), "utf8")), duplicateReport: JSON.parse(await readFile(join(fixtureRoot, "session-duplicate-report.json"), "utf8")), databaseCredentialAbsent: true, checkedFileCount }));
    }
  }
} finally {
  server.closeAllConnections();
  await new Promise(resolveClose => server.close(resolveClose));
  if (managedSourceBefore) {
    const after = await verifyManagedSource();
    assert.deepEqual(after, managedSourceBefore);
    await writeFile(join(fixtureRoot, "source-integrity-report.json"), JSON.stringify({ before: managedSourceBefore, after, unchanged: true }, null, 2));
  }
}
