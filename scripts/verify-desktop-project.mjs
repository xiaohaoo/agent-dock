import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { copyFile, mkdir, readFile, readdir, rmdir, writeFile } from "node:fs/promises";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { createServer } from "node:net";
import { createRequire } from "node:module";
import { spawn, spawnSync } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";
import { preparePortable } from "./prepare-portable.mjs";
import { startDesktopModel, writeDesktopMcp } from "./verify-desktop-project-model.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("C:/Users/Yuwan/AppData/Local/npm-cache/_npx/9833c18b2d85bc59/node_modules/playwright");
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const read = file => JSON.parse(readFileSync(file, "utf8").replace(/^\uFEFF/, ""));
const build = read(".playwright-mcp/project-desktop-I399-release-build.json");
assert(build.buildExitCode === 0 && build.sourceCheckExitCode === 0);
assert.equal(sha(await readFile("src-tauri/target/release/tauri-app.exe")), build.executableSha256);
const uuid = randomUUID(), root = resolve(`.playwright-mcp/project-desktop-I399-${uuid}`);
await mkdir(root); await writeFile(join(root, ".agent-dock-fixture"), uuid);
for (const name of ["native", "project", "bin"]) await mkdir(join(root, name));
await mkdir(join(root, "project/.git"));
const release = read(".playwright-mcp/cli-native-source/official-release.json");
assert(release.tag_name === "rust-v0.162.1" && !release.draft && !release.prerelease);
const artifactList = [];
for (const name of ["codex", "codex-command-runner", "codex-windows-sandbox-setup"]) {
  const file = `${name}.exe`, bytes = await readFile(join(".playwright-mcp/session-native-I392-codex-bin", file));
  const asset = release.assets.find(item => item.name === `${name}-x86_64-pc-windows-msvc.exe`);
  assert(asset && asset.size === bytes.length && asset.digest === `sha256:${sha(bytes)}`);
  await copyFile(join(".playwright-mcp/session-native-I392-codex-bin", file), join(root, "bin", file));
  artifactList.push({ name: file, sha256: sha(bytes), bytes: bytes.length, url: asset.browser_download_url });
}
const key = `synthetic-desktop-project-${randomUUID()}`, originalKey = `synthetic-desktop-original-${randomUUID()}`, authKey = `synthetic-desktop-auth-${randomUUID()}`;
const secrets = [key, originalKey, authKey];
const redact = text => secrets.reduce((current, secret) => current.replaceAll(secret, "<fixture-redacted>"), text);
const model = await startDesktopModel(root, key, redact);
await writeDesktopMcp(root);
const originalConfig = Buffer.from(`# Preserve isolated original comment I399\nmodel="original-fixture-model"\nmodel_provider="agent_dock"\napproval_policy="never"\n[model_providers.agent_dock]\nname="Agent Dock"\nbase_url="${model.baseUrl}"\nwire_api="responses"\nexperimental_bearer_token="${originalKey}"\n[skills.bundled]\nenabled=false\n[unknown]\nkeep="original-user-setting"\n`);
const originalAuth = Buffer.from(JSON.stringify({ OPENAI_API_KEY: authKey }));
await writeFile(join(root, "native/config.toml"), originalConfig);
await writeFile(join(root, "native/auth.json"), originalAuth);
await writeFile(join(root, "native/AGENTS.md"), "# User instructions\r\nOriginal user prompt I399\r\n");
preparePortable(join(root, "app"), "src-tauri/target/release/tauri-app.exe");
assert.deepEqual(await readdir(join(root, "app/config")), []);
const reserve = createServer(); await new Promise(done => reserve.listen(0, "127.0.0.1", done));
const debugPort = reserve.address().port; await new Promise(done => reserve.close(done));
const environment = Object.fromEntries(["PATHEXT", "SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, { PATH: [join(root, "bin"), join(process.env.SystemRoot, "System32")].join(";"), CODEX_HOME: join(root, "native"), CLAUDE_CONFIG_DIR: join(root, "unused-claude"), GEMINI_CLI_HOME: join(root, "unused-gemini"), HERMES_HOME: join(root, "unused-hermes"), DO_NOT_TRACK: "1", NO_COLOR: "1", WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-address=127.0.0.1 --remote-debugging-port=${debugPort}` });
assert(!environment.WEBVIEW2_USER_DATA_FOLDER && !environment.OPENAI_API_KEY);
const report = { increment: "I399", root, startedAt: new Date().toISOString(), executableSha256: build.executableSha256, artifactList, debugPort, modelPort: +new URL(model.baseUrl).port, realTauri: true, embeddedFrontend: true, apiReplacement: false, businessRowsSeeded: false, remoteAccountUsed: false, cases: [], launches: [], ipcEvents: [], errors: [] };
const persist = () => writeFileSync(join(root, "report.json"), JSON.stringify(report, null, 2));
const record = (name, details = {}) => { report.cases.push({ name, ...details }); persist(); console.log(name); };
console.log(JSON.stringify({ root, debugPort }));
let page, browser, application, applicationExit;
const invoke = (command, args) => page.evaluate(async ({ command, args }) => {
  try { return await window.__TAURI_INTERNALS__.invoke(command, args); }
  catch (error) { throw new Error(JSON.stringify(error)); }
}, { command, args });
const idle = () => page.waitForFunction(() => document.querySelector('button[aria-label="刷新实际状态"]:not(:disabled)'));
async function startApp() {
  application = spawn(join(root, "app/Agent Dock.exe"), [], { cwd: join(root, "app"), env: environment, windowsHide: true, stdio: "ignore" });
  const launch = { processId: application.pid, startedAt: new Date().toISOString() };
  report.launches.push(launch); persist();
  applicationExit = new Promise((done, reject) => { application.once("error", reject); application.once("exit", code => { launch.exitCode = code; launch.finishedAt = new Date().toISOString(); done(code); }); });
  let connected = false;
  for (let attempt = 0; attempt < 120; attempt++) {
    try { browser = await chromium.connectOverCDP(`http://127.0.0.1:${debugPort}`, { timeout: 1000 }); connected = true; break; }
    catch { await delay(250); }
  }
  assert(connected, "真实Tauri调试端口未就绪");
  for (let attempt = 0; attempt < 120; attempt++) {
    page = browser.contexts()[0].pages().find(candidate => candidate.url().startsWith("http://tauri.localhost"));
    if (page) break;
    await delay(250);
  }
  assert(page, "必须使用真实Tauri嵌入页面"); page.setDefaultTimeout(60000);
  page.on("pageerror", error => report.errors.push(redact(String(error))));
  page.on("response", response => {
    const command = new URL(response.url()).pathname.slice(1);
    if (["project_apply", "project_save", "project_capture", "project_native_preview", "project_native_apply", "project_native_resume", "tool_recover_pending", "app_prepare_close"].includes(command)) report.ipcEvents.push({ command, status: response.status() });
  });
  await idle();
  const paths = await invoke("app_get_paths");
  assert.equal(resolve(paths.databasePath), join(root, "app/config/config.db"));
  record("真实release窗口就绪，SQLite位于该程序旁config", { processId: launch.processId });
}
async function stopApp() {
  const closed = page.waitForEvent("close", { timeout: 30000 });
  await invoke("plugin:window|close", { label: "main" }).catch(error => { if (!String(error).includes("closed")) throw error; });
  await closed;
  const code = await Promise.race([applicationExit, delay(30000).then(() => { throw Error("窗口关闭后桌面进程未退出"); })]);
  assert.equal(code, 0); record("正常关闭真实窗口并确认应用进程退出");
  let isPortClosed = false;
  for (let attempt = 0; attempt < 100; attempt++) {
    try { await fetch(`http://127.0.0.1:${debugPort}/json/version`, { signal: AbortSignal.timeout(500) }); await delay(100); }
    catch { isPortClosed = true; break; }
  }
  assert(isPortClosed, "应用退出后原WebView调试端口未停止");
}
function audit(action, operationId) {
  const output = spawnSync("py", ["scripts/verify-desktop-project-audit.py", root, action, ...(operationId ? [operationId] : [])], { encoding: "utf8", windowsHide: true });
  assert.equal(output.status, 0, redact(output.stderr));
  return JSON.parse(output.stdout);
}
async function goProjects() {
  await page.getByRole("link", { name: "项目", exact: true }).click();
  await page.getByRole("button", { name: "新增项目", exact: true }).waitFor(); await idle();
}
async function captureProject(name, dirtyCheck = false) {
  await goProjects(); await page.getByRole("button", { name: "新增项目", exact: true }).click();
  await page.getByLabel("项目名称", { exact: true }).fill(name);
  await page.locator("#project-editor-directory").fill(`projects/${randomUUID()}`);
  if (dirtyCheck) {
    await page.getByRole("link", { name: "Providers", exact: true }).click();
    const leave = page.getByRole("dialog", { name: "丢弃未保存修改", exact: true });
    await leave.getByRole("button", { name: "取消", exact: true }).click();
    assert.equal(await page.getByLabel("项目名称", { exact: true }).inputValue(), name);
    record("真实项目编辑离开提示可取消，草稿保留");
  }
  await page.getByRole("button", { name: "读取并加入快照", exact: true }).click();
  await page.getByText("已加入草稿，保存快照后生效。", { exact: true }).waitFor();
  await page.getByRole("button", { name: "保存快照", exact: true }).click();
  await page.getByRole("button", { name: "新增项目", exact: true }).waitFor(); await idle();
  const projects = await invoke("project_list", { request: { query: name, cursor: null, limit: 200 } });
  const project = projects.items.find(item => item.name === name); assert(project);
  assert.equal(project.snapshot.toolList.length, 1);
  assert.equal(project.snapshot.toolList[0].toolId, "codex");
  assert.equal(project.snapshot.toolList[0].resourceSnapshotList.length, 3);
  record("真实项目页面采集并保存Provider/MCP/Prompt/Skill快照", { projectId: project.projectId, snapshotId: project.snapshotId, projectName: name });
  return project;
}
async function previewNative(project) {
  await goProjects();
  const card = page.locator('[data-slot="card"]').filter({ has: page.getByText(project.name, { exact: true }) }).filter({ has: page.getByRole("button", { name: "应用预检", exact: true }) });
  await card.getByRole("button", { name: "应用预检", exact: true }).click();
  const preflight = page.getByRole("dialog", { name: `${project.name} · 应用预检`, exact: true });
  await preflight.waitFor();
  const choices = preflight.getByRole("combobox");
  const choiceCount = await choices.count();
  for (let index = 0; index < choiceCount; index++) {
    await choices.nth(index).click();
    await page.getByRole("option", { name: "使用当前版本，应用快照设置", exact: true }).click();
  }
  if (choiceCount) {
    await preflight.getByRole("button", { name: "预览处理结果", exact: true }).click();
    await preflight.getByText("冲突处理已预检，请核对处理后差异再确认。", { exact: true }).waitFor();
    record("真实页面逐项确认当前版本与快照设置并复核差异", { choiceCount });
  }
  await preflight.getByRole("button", { name: "预检原生文件", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: `${project.name} · 原生配置`, exact: true });
  await dialog.getByText("原生文件预检完成，尚未写入。", { exact: true }).or(dialog.getByRole("alert")).first().waitFor();
  assert.equal(await dialog.getByRole("alert").count(), 0, await dialog.innerText());
  assert((await dialog.getByRole("list", { name: "原生文件预检", exact: true }).innerText()).includes("0.162.1"));
  const operationId = (await dialog.getByText(/^操作 ID：/).textContent()).match(/[a-f0-9-]{36}/)?.[0]; assert(operationId);
  record("真实页面展示原生CLI资格/文件摘要，尚未提交", { operationId, projectId: project.projectId });
  return { dialog, operationId };
}
async function closeDialogs() {
  for (let count = 0; count < 3 && await page.getByRole("dialog").count(); count++) {
    const dialog = page.getByRole("dialog").last();
    const button = dialog.getByRole("button", { name: "关闭", exact: true });
    if (await button.count()) await button.last().click();
    else await dialog.getByRole("button", { name: "确认", exact: true }).click();
  }
  assert.equal(await page.getByRole("dialog").count(), 0); await idle();
}
async function applyPreview(preview, shouldFail = false) {
  await preview.dialog.getByRole("button", { name: "确认写入原生配置", exact: true }).click();
  if (shouldFail) {
    await preview.dialog.getByRole("alert").filter({ hasText: "原生配置处理未确认" }).waitFor();
    await page.waitForFunction(async id => {
      const current = await window.__TAURI_INTERNALS__.invoke("operation_status", { operationId: id });
      return current.status === "recovery_required";
    }, preview.operationId);
    record("真实页面报告提交未确认并保留原ID恢复依据", { operationId: preview.operationId });
  } else {
    await preview.dialog.getByText("项目原生文件与内部绑定已联合提交。", { exact: true }).waitFor();
    const status = await invoke("operation_status", { operationId: preview.operationId });
    assert.equal(status.status, "committed");
    record("真实页面明确确认后文件与内部绑定联合提交", { operationId: preview.operationId });
  }
}
async function recover(operationId, action) {
  await goProjects();
  await page.getByRole("button", { name: "查看与恢复原操作", exact: true }).click();
  const dialog = page.getByRole("dialog").last();
  assert((await dialog.innerText()).includes(operationId));
  if (action === "resume") {
    await dialog.getByRole("button", { name: "确认续交原操作", exact: true }).click();
    await dialog.getByText("项目原生文件与内部绑定已联合提交。", { exact: true }).waitFor();
    assert.equal((await invoke("project_native_resume", { request: { operationId, confirm: true } })).status, "committed");
  } else {
    await dialog.getByRole("button", { name: "回滚原生配置", exact: true }).click();
    await dialog.getByText("确认回滚原生配置", { exact: true }).waitFor();
    await dialog.getByRole("button", { name: "保留现场", exact: true }).click();
    assert.equal((await invoke("operation_status", { operationId })).status, "recovery_required");
    await dialog.getByRole("button", { name: "回滚原生配置", exact: true }).click();
    await dialog.getByRole("button", { name: "确认回滚", exact: true }).click();
    await dialog.getByText("已恢复原生文件，原操作已回滚。", { exact: true }).waitFor();
    assert.equal((await invoke("tool_recover_pending", { request: { operationId, confirm: true } })).status, "rolled_back");
  }
  record("重启后真实页面恢复原操作并核对重复调用幂等", { operationId, action });
  await page.screenshot({ path: join(root, `desktop-${action}.png`) });
  await closeDialogs();
}
async function observeCli(phase) {
  await writeFile(join(root, "phase.txt"), phase);
  const child = spawn(join(root, "bin/codex.exe"), ["exec", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only", "--color", "never", "$project-native-fixture configuration fixture"], { cwd: join(root, "project"), env: environment, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  const output = []; child.stdout.on("data", chunk => output.push(chunk)); child.stderr.resume();
  const timer = setTimeout(() => child.kill(), 90000);
  const exitCode = await new Promise((done, reject) => { child.once("error", reject); child.once("close", done); }); clearTimeout(timer);
  assert.equal(exitCode, 0, `原生Codex阶段${phase}退出失败`);
  assert(Buffer.concat(output).includes(Buffer.from("agent-dock-project-fixture-ok")));
  const observations = model.requestList.filter(item => item.phase === phase);
  if (phase === "disabled") assert(observations.length === 1 && observations.every(item => !item.promptObserved && !item.descriptionObserved && !item.bodyObserved && !item.mcpDeclared));
  else assert(observations.length === 2 && observations.every(item => item.promptObserved && item.descriptionObserved && item.bodyObserved && item.mcpDeclared) && observations.some(item => item.mcpResultObserved && (phase === "enabled" ? item.resourceOriginalObserved : item.resourceUpdatedObserved)));
  assert(observations.every(item => item.keyMatches && item.model === "fixture-project-model" && item.originalPromptObserved));
  assert.equal(model.serverError, undefined);
  record("真实Codex读取页面发布的Provider/Prompt/Skill，MCP实际读取中文资源", { phase, modelRequests: observations.length, processId: child.pid, exitCode });
}

let hasDatabase = false;
try {
  assert(audit("shared-root").nativeSharedRootAbsent); report.nativeSharedRootAbsent = true;
  await startApp(); hasDatabase = true;
  const settings = await invoke("settings_get");
  await invoke("settings_update", { request: { operationId: randomUUID(), expectedRevision: settings.revision, patch: { theme: settings.theme, language: settings.language, listenPort: settings.listenPort, backupPolicy: "manual", allowLocalProvider: true }, confirm: true } });
  let provider = await invoke("provider_create", { request: { operationId: randomUUID(), expectedRevision: 0, patch: { name: "I399 本机联合连接", category: "local", protocol: "openai_responses", baseUrl: model.baseUrl, authType: "api_key", models: ["fixture-project-model"], enabled: true }, credentialChanges: [], confirm: true } });
  const handle = await invoke("credential_input_prepare", { request: { providerId: provider.providerId, expectedRevision: provider.revision, kind: "api_key", slot: "" } });
  await page.evaluate(async ({ handle, key }) => window.__TAURI_INTERNALS__.invoke("credential_input_upload", new TextEncoder().encode(key), { headers: { "x-agent-dock-input": handle } }), { handle, key });
  await invoke("credential_update", { request: { operationId: randomUUID(), providerId: provider.providerId, expectedRevision: provider.revision, changeList: [{ intent: "set", kind: "api_key", slot: "", inputHandle: handle }], confirm: true } });
  provider = await invoke("provider_get", { providerId: provider.providerId });
  const config = await invoke("tool_read_config", { toolId: "codex" });
  const direct = await invoke("provider_direct_preview", { selection: { toolId: "codex", providerId: provider.providerId, modelId: "fixture-project-model", expectedProviderRevision: provider.revision, expectedBindingRevision: null, expectedConfigHash: config.configHash, expectedCliRevision: config.cliRevision } });
  await invoke("provider_direct_switch", { request: { operationId: randomUUID(), selection: direct.selection, confirm: true } });
  const mcp = await invoke("mcp_save", { request: { operationId: randomUUID(), expectedRevision: 0, name: "I399 本机项目MCP", config: { command: process.execPath, argumentList: [join(root, "mcp.cjs")], credentialSlotList: [] }, bindingPatchList: [{ toolId: "codex", enabled: true, expectedRevision: 0 }], confirm: true } });
  const prompt = await invoke("prompt_save", { request: { operationId: randomUUID(), expectedRevision: 0, name: "I399 项目指令", promptType: "project", content: "Project managed prompt I399", enabled: true, bindingPatchList: [{ toolId: "codex", targetPath: "AGENTS.md", enabled: true, sortOrder: 1, expectedRevision: 0 }], confirm: true } });
  const skillId = randomUUID(), source = join(root, "app/config/skills", skillId), target = join(root, "native/skills", `agent-dock-${skillId}`);
  await mkdir(join(source, "参考资料"), { recursive: true });
  await writeFile(join(source, "SKILL.md"), "---\nname: project-native-fixture\ndescription: Project native skill discovery I399\n---\n# Project Skill\nProject native skill body I399\nRead the resource at 参考资料/说明.md.\n");
  await writeFile(join(source, "参考资料/说明.md"), "project-native-resource-original-I399");
  await writeFile(join(source, "参考资料/空白.txt"), "");
  await invoke("skill_scan", { request: { operationId: randomUUID(), confirm: true } });
  await invoke("skill_set_enabled", { request: { operationId: randomUUID(), skillId, toolId: "codex", targetPath: `skills/agent-dock-${skillId}`, expectedRevision: 0, enabled: true, confirm: true } });
  await writeFile(join(root, "identity.json"), JSON.stringify({ skillId, mcpId: mcp.mcpId, promptId: prompt.promptId, providerId: provider.providerId }));
  record("起点对象经真实IPC创建，凭据安全上传至系统密钥链，无业务表植入");
  const first = await captureProject("I399 启用项目", true);
  const before = await readFile(join(root, "native/config.toml"));
  const preview = await previewNative(first);
  assert.deepEqual(await readFile(join(root, "native/config.toml")), before); assert(!existsSync(target));
  // 主动制造确认后的非受管外改，页面必须报告失败且不发布任何资源。
  const external = Buffer.concat([before, Buffer.from("\n# externalAfterDesktopPreviewI399\n")]);
  await writeFile(join(root, "native/config.toml"), external);
  await preview.dialog.getByRole("button", { name: "确认写入原生配置", exact: true }).click();
  await preview.dialog.getByRole("alert").filter({ hasText: "原生配置处理未确认" }).waitFor();
  assert.deepEqual(await readFile(join(root, "native/config.toml")), external); assert(!existsSync(target));
  assert.deepEqual(await invoke("project_native_pending"), []);
  record("真实页面确认后外改被拒绝，文件保持外改字节且资源未发布", { operationId: preview.operationId });
  await closeDialogs();
  // 夹具显式解决外改并重新预检，不借测试放宽生产哈希门禁。
  await writeFile(join(root, "native/config.toml"), before);
  await applyPreview(await previewNative(first)); await closeDialogs();
  assert((await readdir(target)).includes("SKILL.md"));
  await observeCli("enabled");
  await writeFile(join(source, "参考资料/说明.md"), "project-native-resource-updated-I399");
  await invoke("skill_scan", { request: { operationId: randomUUID(), confirm: true } });
  const updated = await captureProject("I399 更新项目");
  const updatePreview = await previewNative(updated);
  audit("fail-complete", updatePreview.operationId); await applyPreview(updatePreview, true);
  await stopApp(); audit("drop-trigger"); await startApp();
  await recover(updatePreview.operationId, "resume"); await observeCli("updated");

  const currentMcp = await invoke("mcp_get", { mcpId: mcp.mcpId });
  const currentPrompt = await invoke("prompt_get", { promptId: prompt.promptId });
  const currentSkill = await invoke("skill_get", { skillId });
  await invoke("mcp_set_bindings_enabled", { request: { operationId: randomUUID(), mcpId: mcp.mcpId, bindingList: currentMcp.bindingList.map(item => ({ toolId: item.toolId, expectedRevision: item.revision })), enabled: false, confirm: true } });
  await invoke("prompt_set_bindings_enabled", { request: { operationId: randomUUID(), promptId: prompt.promptId, bindingList: currentPrompt.bindingList.map(item => ({ toolId: item.toolId, targetPath: item.targetPath, expectedRevision: item.revision })), enabled: false, confirm: true } });
  await invoke("skill_set_bindings_enabled", { request: { operationId: randomUUID(), skillId, bindingList: currentSkill.bindingList.map(item => ({ toolId: item.toolId, targetPath: item.targetPath, expectedRevision: item.revision })), enabled: false, confirm: true } });
  const disabled = await captureProject("I399 禁用项目");
  const deletion = await previewNative(disabled);
  audit("fail-complete", deletion.operationId); await applyPreview(deletion, true);
  assert(!existsSync(join(target, "SKILL.md")) && !existsSync(join(target, "参考资料/说明.md")));
  await stopApp(); audit("drop-trigger");
  // 非递归删除本轮已空的目录，证明恢复入口能重建目录而非仅覆盖现存文件。
  await rmdir(join(target, "参考资料")); await rmdir(target); assert(!existsSync(target));
  await startApp(); await recover(deletion.operationId, "rollback");
  assert.equal(await readFile(join(target, "参考资料/说明.md"), "utf8"), "project-native-resource-updated-I399");
  assert.equal((await readFile(join(target, "参考资料/空白.txt"))).length, 0);
  assert((await readdir(target)).includes("SKILL.md")); await observeCli("rolled_back");
  await applyPreview(await previewNative(disabled)); await closeDialogs(); await observeCli("disabled");
  await applyPreview(await previewNative(updated)); await closeDialogs(); await observeCli("reenabled");
  assert.deepEqual(await invoke("project_native_pending"), []);
  const finalConfig = await readFile(join(root, "native/config.toml"), "utf8");
  assert(finalConfig.includes("# Preserve isolated original comment I399") && /keep\s*=\s*"original-user-setting"/.test(finalConfig) && /\[skills\.bundled\][^[]*enabled\s*=\s*false/.test(finalConfig));
  assert.deepEqual(await readFile(join(root, "native/auth.json")), originalAuth);
  assert((await readFile(join(root, "native/AGENTS.md"), "utf8")).includes("Original user prompt I399"));
  const exported = JSON.stringify(await invoke("project_snapshot_export"));
  assert(secrets.every(secret => !exported.includes(secret)) && !/experimental_bearer_token|credentialRef/.test(exported));
  await page.screenshot({ path: join(root, "desktop-final.png") });
  await stopApp();
  report.audit = audit("cleanup", sha(originalConfig));
  assert(report.audit.originalConfigDecryptedMatch && report.audit.allReferencesAbsent && report.audit.pendingCount === 0);
  const pending = [join(root, "app")]; let scannedFileCount = 0;
  while (pending.length) {
    const directory = pending.pop();
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      assert(!entry.isSymbolicLink()); const file = join(directory, entry.name);
      if (entry.isDirectory()) pending.push(file);
      else { const bytes = await readFile(file); assert(secrets.every(secret => !bytes.includes(Buffer.from(secret))), "应用目录发现合成凭据"); scannedFileCount++; }
    }
  }
  assert.deepEqual(report.errors, []);
  report.scannedFileCount = scannedFileCount; report.syntheticSecretFound = false;
  report.originalConfigSha256 = sha(originalConfig); report.authUnchanged = true;
  report.passed = true; record("真实release项目联合、重启续交/回滚、禁用再启用及凭据独立审计全部通过");
} catch (error) {
  report.passed = false; report.failure = redact(String(error));
  if (page && !page.isClosed()) {
    try { report.body = redact(await page.locator("body").innerText()); await page.screenshot({ path: join(root, "desktop-failure.png") }); } catch {}
    try { await stopApp(); } catch { if (application?.exitCode === null) { application.kill(); await applicationExit; report.forcedFixtureExit = true; } }
  }
  if (application?.exitCode === null) { application.kill(); await applicationExit; report.forcedFixtureExit = true; }
  if (hasDatabase) {
    try { report.audit = audit("cleanup", sha(originalConfig)); }
    catch (error) { report.auditFailure = redact(String(error)); try { report.audit = audit("cleanup"); } catch (error) { report.cleanupFailure = redact(String(error)); } }
  }
  process.exitCode = 1;
} finally {
  report.requestList = model.requestList; report.serverError = model.serverError;
  await model.close(); report.finishedAt = new Date().toISOString(); persist();
  console.log(JSON.stringify({ root, passed: report.passed, failure: report.failure, cases: report.cases.length, audit: report.audit ? { references: report.audit.referenceCount, cleaned: report.audit.allReferencesAbsent, decrypted: report.audit.originalConfigDecryptedMatch } : null }));
}
