import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { copyFile, mkdir, mkdtemp, readFile, stat, writeFile } from "node:fs/promises";
import { isAbsolute, join, resolve } from "node:path";

const binary = process.argv[2];
assert(binary && isAbsolute(binary));
assert.equal(process.platform, "win32");
const root = await mkdtemp(resolve(".playwright-mcp/cli-session-"));
const source = resolve("C:/Users/Yuwan/.codex/packages/standalone/releases/0.162.1-x86_64-pc-windows-msvc");
const metadataPath = resolve(".playwright-mcp/cli-native-source/official-release.json");
const release = JSON.parse(await readFile(metadataPath, "utf8"));
assert.equal(release.tag_name, "rust-v0.162.1");
assert.equal(release.draft, false);
assert.equal(release.prerelease, false);
await copyFile(metadataPath, join(root, "official-release.json"));
const artifactList = [
  ["codex-x86_64-pc-windows-msvc.exe", "bin/codex.exe"],
  ["codex-command-runner-x86_64-pc-windows-msvc.exe", "codex-resources/codex-command-runner.exe"],
  ["codex-windows-sandbox-setup-x86_64-pc-windows-msvc.exe", "codex-resources/codex-windows-sandbox-setup.exe"],
];
async function checkSource() {
  const recordList = [];
  for (const [name, relativePath] of artifactList) {
    const assetList = release.assets.filter(asset => asset.name === name);
    assert.equal(assetList.length, 1);
    const asset = assetList[0];
    assert.equal(asset.browser_download_url, `https://github.com/openai/codex/releases/download/rust-v0.162.1/${name}`);
    const path = join(source, relativePath);
    assert.equal((await stat(path)).size, asset.size);
    const digest = createHash("sha256");
    for await (const chunk of createReadStream(path)) digest.update(chunk);
    const sha256 = digest.digest("hex");
    assert.equal(asset.digest, `sha256:${sha256}`);
    recordList.push({ name, size: asset.size, sha256 });
  }
  return recordList;
}
const before = await checkSource();
await writeFile(join(root, "source-integrity-before.json"), JSON.stringify(before, null, 2));
const projectPath = join(root, "work's folder");
const sessionDirectory = join(root, "codex-home/sessions/2026/10/18");
await mkdir(projectPath);
await mkdir(sessionDirectory, { recursive: true });
await mkdir(join(root, "empty-home"));
const fixturePath = resolve("src-tauri/tests/fixtures/codex/3/main-session/input.jsonl");
const fixture = await readFile(fixturePath, "utf8");
const lineList = fixture.trim().split(/\r?\n/).map(line => {
  const event = JSON.parse(line);
  if (event.payload?.cwd) event.payload.cwd = projectPath;
  return JSON.stringify(event);
});
const sessionPath = join(sessionDirectory, "rollout-2026-10-18T11-09-02-11111111-1111-4111-8111-000000000001.jsonl");
const sessionBytes = Buffer.from(`${lineList.join("\n")}\n`);
await writeFile(sessionPath, sessionBytes);
const externalDirectoryList = [join(root, "external-one"), join(root, "external-two")];
for (const directory of externalDirectoryList) {
  await mkdir(directory);
  await writeFile(join(directory, "codex.cmd"), '@echo off\r\necho observed>"%AGENT_DOCK_CLI_SESSION_ROOT%\\external-executed.txt"\r\necho codex-cli 9.9.9\r\n');
}
const environment = Object.fromEntries(["SystemRoot", "WINDIR", "TEMP", "TMP", "COMSPEC", "PATHEXT"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, {
  PATH: [...externalDirectoryList, join(process.env.SystemRoot, "System32")].join(";"),
  USERPROFILE: join(root, "empty-home"), CODEX_HOME: join(root, "codex-home"),
  AGENT_DOCK_CLI_SESSION_ROOT: root, AGENT_DOCK_CLI_SESSION_SOURCE: source,
});
console.log(JSON.stringify({ root, stage: "source_verified", totalBytes: before.reduce((sum, record) => sum + record.size, 0) }));
const child = spawn(binary, ["--ignored", "--exact", "tests::cli_session_native::cli_session_managed_native_version_indexes_and_renders_absolute_restore_without_path_fallback", "--nocapture"], { cwd: root, env: environment, windowsHide: true });
let output = "";
child.stdout.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
child.stderr.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
const timer = setTimeout(() => child.kill(), 600000);
const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); });
clearTimeout(timer);
await writeFile(join(root, "test-output.txt"), output);
const after = await checkSource();
assert.deepEqual(after, before);
assert.deepEqual(await readFile(sessionPath), sessionBytes);
await writeFile(join(root, "source-integrity-report.json"), JSON.stringify({ before, after, unchanged: true, sourceLogUnchanged: true }, null, 2));
console.log(JSON.stringify({ root, exitCode, sourceUnchanged: true }));
if (exitCode !== 0) console.error(output);
assert.equal(exitCode, 0);
const report = JSON.parse(await readFile(join(root, "session-managed-report.json"), "utf8"));
console.log(JSON.stringify({ root, indexed: report.indexed, source: report.restoreCommand.executableSource, version: report.restoreCommand.toolVersion, revision: report.restoreCommand.managedRevision, pathFallbackExecuted: report.pathFallbackExecuted }));
