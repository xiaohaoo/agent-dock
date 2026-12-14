import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, readFile, realpath } from "node:fs/promises";
import { basename, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

// 仅在隔离目录验证正式下载/校验/暂存管线；不执行载荷或改动已安装CLI。
const binaryPath = process.argv[2];
assert(binaryPath && isAbsolute(binaryPath), "需要Rust测试二进制绝对路径");
const workspacePath = resolve(fileURLToPath(new URL("..", import.meta.url)));
await mkdir(join(workspacePath, ".playwright-mcp"), { recursive: true });
const isResume = process.argv[3] === "--resume";
assert(process.argv[3] === undefined || isResume, "仅支持显式--resume模式");
let root;
if (isResume) {
  const requestedRoot = process.argv[4];
  const operationID = process.argv[5];
  assert(requestedRoot && isAbsolute(requestedRoot), "恢复需要已有隔离目录绝对路径");
  root = await realpath(requestedRoot);
  const scopePath = await realpath(join(workspacePath, ".playwright-mcp"));
  const relativePath = relative(scopePath, root);
  assert(relativePath && !isAbsolute(relativePath) && !relativePath.startsWith(`..${sep}`) && relativePath !== "..", "只能恢复本工作区的隔离验证目录");
  assert(basename(root).startsWith("cli-artifact-"), "需要CLI载荷隔离目录");
  assert(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(operationID ?? ""), "需要原操作UUID v4");
} else {
  root = await mkdtemp(join(workspacePath, ".playwright-mcp", "cli-artifact-"));
}
const environment = Object.fromEntries(["SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "COMSPEC"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
environment.AGENT_DOCK_CLI_ARTIFACT_ROOT = root;
if (isResume) environment.AGENT_DOCK_CLI_ARTIFACT_RESUME_ID = process.argv[5];
const child = spawn(binaryPath, ["--ignored", "--exact", "tests::cli_artifact::cli_artifact_real_official_release_is_downloaded_hashed_and_journaled_without_installing", "--nocapture"], { cwd: root, env: environment, windowsHide: true });
console.log(JSON.stringify({ root, processID: child.pid, installed: false, executed: false }));
let output = "";
child.stdout.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
child.stderr.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
const timer = setTimeout(() => child.kill(), 720000);
const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); });
clearTimeout(timer);
if (exitCode !== 0) console.error(output);
try {
  console.log(await readFile(join(root, "cli-artifact-report.json"), "utf8"));
} catch (error) {
  if (exitCode === 0) throw error;
}
assert.equal(exitCode, 0, "正式CLI载荷准备必须全部校验完成");
