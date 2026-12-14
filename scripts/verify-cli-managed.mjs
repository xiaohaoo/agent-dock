import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtemp, mkdir, readFile, symlink, writeFile } from "node:fs/promises";
import { isAbsolute, join, resolve } from "node:path";

const binary = process.argv[2];
assert(binary && isAbsolute(binary));
assert.equal(process.platform, "win32");
const root = await mkdtemp(resolve(".playwright-mcp/cli-managed-"));
const operationID = randomUUID();
const candidateDirectory = join(root, "config", "cli", "staging", operationID);
const externalDirectory = join(root, "external");
await mkdir(candidateDirectory, { recursive: true });
await mkdir(externalDirectory);
const aliasDirectory = join(root, "managed-alias");
await symlink(candidateDirectory, aliasDirectory, "junction");
await writeFile(join(externalDirectory, "codex.cmd"), '@echo off\r\necho observed>"%AGENT_DOCK_CLI_DISCOVERY_ROOT%\\external-executed.txt"\r\necho codex-cli 9.9.9\r\n');
await writeFile(join(externalDirectory, "claude.cmd"), '@echo off\r\n"%AGENT_DOCK_NODE_PATH%" "%~dp0version-probe.cjs"\r\n');
await writeFile(join(externalDirectory, "version-probe.cjs"), `const fs=require("node:fs"), path=require("node:path");
const root=process.env.AGENT_DOCK_CLI_DISCOVERY_ROOT;
fs.writeFileSync(path.join(root,"probe-started.txt"),"started");
const deadline=Date.now()+15000;
while(!fs.existsSync(path.join(root,"probe-release.txt")) && Date.now()<deadline) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,10);
console.log("Claude Code 2.1.220");`);
const environment = Object.fromEntries(["SystemRoot", "WINDIR", "TEMP", "TMP", "COMSPEC", "PATHEXT"].filter(name => process.env[name]).map(name => [name, process.env[name]]));
Object.assign(environment, {
  PATH: [externalDirectory, candidateDirectory, aliasDirectory, join(process.env.SystemRoot, "System32")].join(";"),
  AGENT_DOCK_NODE_PATH: process.execPath,
  AGENT_DOCK_CLI_DISCOVERY_ROOT: root,
  AGENT_DOCK_CLI_DISCOVERY_ID: operationID,
});
const child = spawn(binary, ["--ignored", "--exact", "tests::cli_activation::cli_managed_isolated_candidates_cancellation_and_snapshot_change_use_production_service", "--nocapture"], { cwd: root, env: environment, windowsHide: true });
let output = "";
child.stdout.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
child.stderr.on("data", chunk => { if (output.length < 1024 * 1024) output += chunk; });
const timer = setTimeout(() => child.kill(), 60000);
const exitCode = await new Promise((resolveExit, reject) => { child.once("error", reject); child.once("close", resolveExit); });
clearTimeout(timer);
await writeFile(join(root, "test-output.txt"), output);
console.log(JSON.stringify({ root, exitCode }));
if (exitCode !== 0) console.error(output);
assert.equal(exitCode, 0);
console.log(await readFile(join(root, "managed-discovery-report.json"), "utf8"));
