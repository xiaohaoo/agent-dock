import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { mkdir, mkdtemp, readFile, readdir, writeFile } from "node:fs/promises";
import http from "node:http";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

// 隔离验证配置发布与原生优先级；固定文本来自回环服务，不调用远程模型或执行工具。
const entryPath = process.argv[2];
assert(entryPath && isAbsolute(entryPath), "请提供官方 Gemini CLI JS 入口绝对路径");
const argumentList = process.argv.slice(3);
const dockTestBinary = argumentList[0] && !argumentList[0].startsWith("--") ? argumentList.shift() : undefined;
const verifySessions = argumentList.includes("--sessions");
const resumeSession = argumentList.includes("--session-resume");
const sessionTestBinary = argumentList.includes("--session-test") ? argumentList[argumentList.indexOf("--session-test") + 1] : undefined;
if (argumentList.includes("--session-test")) assert(sessionTestBinary && isAbsolute(sessionTestBinary) && verifySessions, "会话集成测试需要--sessions与绝对二进制路径");
assert(!resumeSession || verifySessions, "--session-resume需要--sessions");
assert(!dockTestBinary || !verifySessions, "直连回归和会话联合验证分别执行");
if (dockTestBinary) assert(isAbsolute(dockTestBinary), "集成测试必须使用绝对路径");
const workspacePath = resolve(fileURLToPath(new URL("..", import.meta.url)));
const fixtureRoot = await mkdtemp(join(workspacePath, ".playwright-mcp", "gemini-native-"));
const homePath = join(fixtureRoot, "home");
const projectPath = join(fixtureRoot, "project");
await mkdir(join(homePath, ".gemini"), { recursive: true });
await mkdir(join(projectPath, ".gemini"), { recursive: true });
const expectedText = "agent-dock-native-fixture-ok";
const fixtureSessionID = randomUUID();
const model = "gemini-2.5-flash";
let expectedKey = "agent-dock-fixture-user-key";
let phase = "user-env";
const requestList = [];
const server = http.createServer(async (request, response) => {
  let body = "";
  for await (const chunk of request) {
    body += chunk;
    if (body.length > 4 * 1024 * 1024) { response.writeHead(413).end(); return; }
  }
  const pathname = new URL(request.url, "http://127.0.0.1").pathname;
  const isStream = pathname.endsWith(":streamGenerateContent");
  const payload = body ? JSON.parse(body) : {};
  requestList.push({ phase, pathname, keyMatches: request.headers["x-goog-api-key"] === expectedKey, bearerPresent: Boolean(request.headers.authorization), toolCallsRequested: Boolean(payload.toolConfig?.functionCallingConfig?.mode === "ANY") });
  const message = { candidates: [{ content: { role: "model", parts: [...(verifySessions ? [{ text: "Synthetic session reasoning.", thought: true }] : []), { text: expectedText }] }, finishReason: "STOP", index: 0 }], usageMetadata: verifySessions ? { promptTokenCount: 10, cachedContentTokenCount: 4, candidatesTokenCount: 3, thoughtsTokenCount: 2, totalTokenCount: 15 } : { promptTokenCount: 3, candidatesTokenCount: 1, totalTokenCount: 4 }, modelVersion: model };
  if (pathname.endsWith(":countTokens")) { response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ totalTokens: 3 })); return; }
  if (!pathname.endsWith(":generateContent") && !isStream) { response.writeHead(404).end(); return; }
  response.writeHead(200, { "content-type": isStream ? "text/event-stream" : "application/json" });
  response.end(isStream ? `data: ${JSON.stringify(message)}\n\n` : JSON.stringify(message));
});
await new Promise(resolveListen => server.listen(0, "127.0.0.1", resolveListen));
const endpoint = `http://127.0.0.1:${server.address().port}`;
const settingsPath = join(homePath, ".gemini", "settings.json");
const settings = { security: { auth: { selectedType: "gemini-api-key" }, folderTrust: { enabled: false } }, telemetry: { enabled: false }, privacy: { usageStatisticsEnabled: false }, tools: { core: [] }, hooksConfig: { enabled: false }, mcpServers: {}, general: { enableAutoUpdate: false } };
await writeFile(settingsPath, JSON.stringify(settings));
await writeFile(join(homePath, ".gemini", ".env"), `# 公开合成配置\nGEMINI_API_KEY='${expectedKey}'\nGOOGLE_GEMINI_BASE_URL='${endpoint}'\nGEMINI_MODEL='${model}'\n`);
await writeFile(join(fixtureRoot, "system.json"), "{}");
const environment = Object.fromEntries(["PATH", "PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { GEMINI_CLI_HOME: homePath, GEMINI_CLI_NO_RELAUNCH: "1", GEMINI_CLI_SYSTEM_SETTINGS_PATH: join(fixtureRoot, "system.json"), GEMINI_CLI_SYSTEM_DEFAULTS_PATH: join(fixtureRoot, "system.json"), DO_NOT_TRACK: "1", NO_COLOR: "1" });
Object.assign(environment, { CODEX_HOME: join(fixtureRoot, "unused-codex"), CLAUDE_CONFIG_DIR: join(fixtureRoot, "unused-claude") });
const phaseList = [];
let observedVersion = null;
try {
  const versionChild = spawn(process.execPath, [entryPath, "--version"], { cwd: projectPath, env: environment, windowsHide: true, stdio: ["ignore", "pipe", "ignore"] });
  let versionOutput = "";
  versionChild.stdout.on("data", chunk => { if (versionOutput.length < 4096) versionOutput += chunk; });
  const versionTimer = setTimeout(() => versionChild.kill(), 30000);
  const versionExit = await new Promise((resolveExit, reject) => { versionChild.once("error", reject); versionChild.once("close", resolveExit); });
  clearTimeout(versionTimer);
  assert.equal(versionExit, 0);
  assert.equal(versionOutput.trim(), "0.64.0", "本合同只核实精确版本 0.64.0");
  observedVersion = versionOutput.trim();
  if (dockTestBinary) {
    assert.equal(process.platform, "win32", "当前 Dock 原生联合观察限定 Windows");
    const launcherDirectory = resolve(dirname(entryPath), "../../../.bin");
    for (const name of ["gemini", "gemini.cmd", "gemini.ps1"]) assert((await readFile(join(launcherDirectory, name))).length > 0, "必须使用真实 npm wrapper 集合");
    const duplicateDirectory = join(fixtureRoot, "duplicate");
    await mkdir(duplicateDirectory);
    await writeFile(join(duplicateDirectory, "gemini.cmd"), '@echo off\r\necho executed>"%AGENT_DOCK_GEMINI_FIXTURE_ROOT%\\duplicate-executed.txt"\r\nexit /b 1\r\n');
    await writeFile(join(fixtureRoot, "gemini.cmd"), '@echo off\r\necho executed>"%AGENT_DOCK_GEMINI_FIXTURE_ROOT%\\cwd-executed.txt"\r\nexit /b 1\r\n');
    const testEnvironment = { ...environment, PATH: [".", "", launcherDirectory, `${launcherDirectory}\\..\\.bin`, launcherDirectory, dirname(process.execPath), join(process.env.SystemRoot, "System32")].join(";"), AGENT_DOCK_GEMINI_FIXTURE_ROOT: fixtureRoot, AGENT_DOCK_NODE_PATH: process.execPath };
    for (const duplicateCheck of [false, true]) {
      const test = spawn(dockTestBinary, ["--ignored", "--exact", "tests::gemini_config::windows_gemini_user_environment_is_discovered_read_only_by_application", "--nocapture"], { cwd: fixtureRoot, env: duplicateCheck ? { ...testEnvironment, PATH: `${duplicateDirectory};${testEnvironment.PATH}`, AGENT_DOCK_GEMINI_DUPLICATE_CHECK: "1" } : testEnvironment, windowsHide: true });
      let output = "";
      test.stdout.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
      test.stderr.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
      const timer = setTimeout(() => test.kill(), 60000);
      const exitCode = await new Promise((resolveExit, reject) => { test.once("error", reject); test.once("close", resolveExit); });
      clearTimeout(timer);
      if (exitCode !== 0) console.error(output.replaceAll("agent-dock-fixture-user-key", "<fixture-redacted>"));
      assert.equal(exitCode, 0, "Agent Dock 真实发现、脱敏读取与通用单文件拒写必须通过");
      console.log(JSON.stringify({ dockReport: JSON.parse(await readFile(join(fixtureRoot, duplicateCheck ? "dock-duplicate-report.json" : "dock-read-report.json"), "utf8")) }));
    }
    const processTest = spawn(dockTestBinary, ["--ignored", "--exact", "platform::cli::tests::windows_version_probe_reaps_node_descendants_on_timeout_and_parent_exit", "--nocapture"], { cwd: fixtureRoot, env: testEnvironment, windowsHide: true });
    let processOutput = "";
    processTest.stdout.on("data", chunk => { if (processOutput.length < 1024 * 1024) processOutput += chunk; });
    processTest.stderr.on("data", chunk => { if (processOutput.length < 1024 * 1024) processOutput += chunk; });
    const processTimer = setTimeout(() => processTest.kill(), 15000);
    const processExit = await new Promise((resolveExit, reject) => { processTest.once("error", reject); processTest.once("close", resolveExit); });
    clearTimeout(processTimer);
    if (processExit !== 0) console.error(processOutput);
    assert.equal(processExit, 0, "版本进程超时和父进程结束后必须回收 Node 后代");
    console.log(JSON.stringify({ processReport: JSON.parse(await readFile(join(fixtureRoot, "cli-process-report.json"), "utf8")) }));
    await assert.rejects(readFile(join(fixtureRoot, "cwd-executed.txt")), { code: "ENOENT" }, "相对 PATH 的工作目录候选不得执行");
  }
  const productionKey = `agent-dock-fixture-${randomUUID()}`;
  if (dockTestBinary) {
    await writeFile(settingsPath, JSON.stringify({ ...settings, security: { ...settings.security, auth: { selectedType: "oauth-personal" } } }));
    await writeFile(join(homePath, ".gemini", ".env"), "# original fixture\nGEMINI_API_KEY=old-user-key\nGOOGLE_GEMINI_BASE_URL=https://old.invalid\nGEMINI_MODEL=old-model\nKEEP=untouched\n");
    const launcherDirectory = resolve(dirname(entryPath), "../../../.bin");
    const testEnvironment = { ...environment, PATH: [launcherDirectory, dirname(process.execPath), join(process.env.SystemRoot, "System32")].join(";"), AGENT_DOCK_GEMINI_FIXTURE_ROOT: fixtureRoot, AGENT_DOCK_GEMINI_FIXTURE_ENDPOINT: endpoint, AGENT_DOCK_GEMINI_FIXTURE_KEY: productionKey };
    const test = spawn(dockTestBinary, ["--ignored", "--exact", "tests::gemini_direct::windows_gemini_production_switch_uses_native_keychain_and_both_user_files", "--nocapture"], { cwd: fixtureRoot, env: testEnvironment, windowsHide: true });
    let output = "";
    test.stdout.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
    test.stderr.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
    const timer = setTimeout(() => test.kill(), 60000);
    const exitCode = await new Promise((resolveExit, reject) => { test.once("error", reject); test.once("close", resolveExit); });
    clearTimeout(timer);
    if (exitCode !== 0) console.error(output.replaceAll(productionKey, "<fixture-redacted>"));
    assert.equal(exitCode, 0, "真实系统密钥链和正式双文件切换必须通过");
    console.log(JSON.stringify({ projectionReport: JSON.parse(await readFile(join(fixtureRoot, "projection-report.json"), "utf8")) }));
  }
  for (const nextPhase of verifySessions ? ["user-env", ...(resumeSession ? ["session-resume"] : [])] : [...(dockTestBinary ? ["production-provider-switch"] : []), "user-env", "inherited-env", "project-env", "enforced-auth-conflict"]) {
    phase = nextPhase;
    if (phase === "production-provider-switch") expectedKey = productionKey;
    if (phase === "user-env") {
      expectedKey = "agent-dock-fixture-user-key";
      await writeFile(settingsPath, JSON.stringify(settings));
      await writeFile(join(homePath, ".gemini", ".env"), `GEMINI_API_KEY='${expectedKey}'\nGOOGLE_GEMINI_BASE_URL='${endpoint}'\nGEMINI_MODEL='${model}'\n`);
    }
    if (phase === "inherited-env") expectedKey = "agent-dock-fixture-inherited-key";
    if (phase === "project-env") {
      expectedKey = "agent-dock-fixture-project-key";
      await writeFile(join(projectPath, ".gemini", ".env"), `GEMINI_API_KEY=${expectedKey}\nGOOGLE_GEMINI_BASE_URL=${endpoint}\nGEMINI_MODEL=${model}\n`);
    }
    if (phase === "enforced-auth-conflict") {
      await writeFile(settingsPath, JSON.stringify({ ...settings, security: { ...settings.security, auth: { selectedType: "gemini-api-key", enforcedType: "oauth-personal" } } }));
    }
    const requestOffset = requestList.length;
    const child = spawn(process.execPath, [entryPath, "--prompt", phase === "session-resume" ? "configuration fixture resumed" : "configuration fixture", "--output-format", "text", "--extensions", "none", ...(phase === "session-resume" ? ["--resume", fixtureSessionID] : verifySessions ? ["--session-id", fixtureSessionID] : [])], { cwd: phase === "session-resume" && process.platform === "win32" ? projectPath.toLowerCase() : projectPath, env: phase === "inherited-env" ? { ...environment, GEMINI_API_KEY: expectedKey } : environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderrLength = 0;
    child.stdout.on("data", chunk => { if (stdout.length < 1024 * 1024) stdout += chunk; });
    child.stderr.on("data", chunk => { stderrLength += chunk.length; });
    const timer = setTimeout(() => child.kill(), 45000);
    const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); });
    clearTimeout(timer);
    // 精确版本的 ProjectRegistry.save 会把成功前的重命名重试写到 stdout；单独记录，不放宽正文断言。
    const renameRetryNoticeList = [];
    const normalizedOutput = stdout.replace(/^Rename failed with (EPERM|EBUSY), retrying in (50|100|200|400)ms \(attempt ([1-4])\/5\)\.\.\.\r?\n/gm, (line, code, delay, attempt) => {
      if (Number(delay) !== 50 * 2 ** (Number(attempt) - 1)) return line;
      renameRetryNoticeList.push({ code, delayMs: Number(delay), attempt: Number(attempt) });
      return "";
    });
    const phaseReport = { phase, exitCode, outputMatches: normalizedOutput.trim() === expectedText, rawOutputMatches: stdout.trim() === expectedText, renameRetryNoticeList, stderrLength, requestCount: requestList.length - requestOffset };
    phaseList.push(phaseReport);
    if (phase === "enforced-auth-conflict") {
      assert.notEqual(exitCode, 0, "认证冲突不能假报成功");
      assert.equal(phaseReport.requestCount, 0, "认证冲突不得请求上游");
    } else {
      assert.equal(exitCode, 0, "原生 CLI 必须正常结束");
      assert(phaseReport.outputMatches, "CLI 必须返回本地固定文本");
      assert(phaseReport.requestCount > 0, "必须实际发出原生请求");
      assert(requestList.slice(requestOffset).every(request => request.keyMatches && !request.bearerPresent && !request.toolCallsRequested && request.pathname === `/v1beta/models/${model}:streamGenerateContent`), "原生模型、协议后缀和认证必须符合配置优先级");
    }
  }
  if (verifySessions) {
    const temporaryPath = join(homePath, ".gemini", "tmp");
    const sessionPathList = [];
    for (const directory of await readdir(temporaryPath, { withFileTypes: true })) {
      if (!directory.isDirectory()) continue;
      const chatsPath = join(temporaryPath, directory.name, "chats");
      for (const entry of await readdir(chatsPath, { withFileTypes: true }).catch(() => [])) {
        if (entry.isFile() && entry.name.startsWith("session-") && entry.name.endsWith(".jsonl")) sessionPathList.push(join(chatsPath, entry.name));
      }
    }
    assert.equal(sessionPathList.length, 1, "恢复必须追加同一原生主会话");
    const content = await readFile(sessionPathList[0], "utf8");
    assert(!content.includes(expectedKey), "原生日志不能包含夹具凭据");
    const recordList = content.trim().split("\n").map(line => JSON.parse(line));
    const sessionReport = { sourcePath: sessionPathList[0], recordCount: recordList.length, sessionId: recordList[0].sessionId, requestCount: requestList.length, resumedNonInteractive: resumeSession, credentialAbsent: true };
    await writeFile(join(fixtureRoot, "session-source-report.json"), JSON.stringify(sessionReport, null, 2));
    console.log(JSON.stringify({sessionReport}));
    if (sessionTestBinary) {
      const launcherDirectory = resolve(dirname(entryPath), "../../../.bin");
      const duplicateDirectory = join(fixtureRoot, "session-duplicate");
      await mkdir(duplicateDirectory);
      await writeFile(join(duplicateDirectory, "gemini.cmd"), '@echo off\r\nexit /b 1\r\n');
      const testEnvironment = { ...environment, PATH: [launcherDirectory, dirname(process.execPath), join(process.env.SystemRoot, "System32")].join(";"), AGENT_DOCK_GEMINI_FIXTURE_ROOT: fixtureRoot, AGENT_DOCK_GEMINI_SESSION_REQUEST_COUNT: String(sessionReport.requestCount) };
      for (const duplicateCheck of [false, true]) {
        const test = spawn(sessionTestBinary, ["--ignored", "--exact", "tests::gemini_session::windows_gemini_native_sessions_use_production_discovery_index_and_restore", "--nocapture"], { cwd: fixtureRoot, env: duplicateCheck ? { ...testEnvironment, PATH: `${duplicateDirectory};${testEnvironment.PATH}`, AGENT_DOCK_GEMINI_SESSION_DUPLICATE_CHECK: "1" } : testEnvironment, windowsHide: true });
        let output = "";
        test.stdout.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
        test.stderr.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
        const timer = setTimeout(() => test.kill(), 60000);
        const exitCode = await new Promise((resolveExit, reject) => { test.once("error", reject); test.once("close", resolveExit); });
        clearTimeout(timer);
        if (exitCode !== 0) console.error(output.replaceAll(expectedKey, "<fixture-redacted>"));
        assert.equal(exitCode, 0, "正式生产会话索引/恢复及重复安装拒绝必须通过");
      }
      const configPath = join(fixtureRoot, "session-agent-dock", "config");
      let checkedFileCount = 0;
      for (const name of ["config.db", "config.db-wal"]) {
        const bytes = await readFile(join(configPath, name)).catch(error => { if (error.code === "ENOENT") return undefined; throw error; });
        if (!bytes) continue;
        checkedFileCount++;
        assert(!bytes.includes(Buffer.from(expectedKey)), "数据库不得包含夹具Key");
      }
      await writeFile(join(fixtureRoot,"session-security-report.json"),JSON.stringify({sourceCredentialAbsent:true,databaseCredentialAbsent:true,checkedFileCount}));
      console.log(JSON.stringify({sessionIndexReport:JSON.parse(await readFile(join(fixtureRoot,"session-index-report.json"),"utf8")),duplicateReport:JSON.parse(await readFile(join(fixtureRoot,"session-duplicate-report.json"),"utf8")),checkedFileCount}));
    }
  }
} finally {
  server.closeAllConnections();
  await new Promise(resolveClose => server.close(resolveClose));
  const report = { observedVersion, entrySha256: createHash("sha256").update(await readFile(entryPath)).digest("hex"), phaseList, requestList };
  await writeFile(join(fixtureRoot, "report.json"), JSON.stringify(report, null, 2));
  console.log(JSON.stringify({ fixtureRoot, ...report }));
}
