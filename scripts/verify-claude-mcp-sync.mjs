import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { access, copyFile, mkdir, readFile, unlink, writeFile } from "node:fs/promises";
import { delimiter, join, resolve } from "node:path";

// 测试只能在本脚本生成并标记的目录写入；Rust 用例再次检查根目录与配置目录归属。
if (!process.argv[2]) throw Error("需要 Claude Code 2.1.220 的明确可执行文件路径");
const id = randomUUID();
const root = resolve(`.playwright-mcp/claude-mcp-sync-${id}`);
await mkdir(root, { recursive: false });
await writeFile(join(root, ".agent-dock-fixture"), id);
const executable = resolve(process.argv[2]);
const binaryDirectory = join(root, "bin");
await mkdir(binaryDirectory);
await copyFile(executable, join(binaryDirectory, "claude.exe"));
const pathKey = Object.keys(process.env).find(key => key.toUpperCase() === "PATH") ?? "PATH";
const pathList = [];
for (const directory of (process.env[pathKey] ?? "").split(delimiter).filter(Boolean)) {
  const hasClaude = (await Promise.all(["claude.exe", "claude.cmd"].map(async name => { try { await access(join(directory, name)); return true; } catch { return false; } }))).some(Boolean);
  if (!hasClaude) pathList.push(directory);
}
const logList = [];
const exitCode = await new Promise((resolveExit, reject) => {
  const child = spawn("cargo", ["test", "--lib", "mcp_tool_sync_real_claude_and_system_keychain_production_entry", "--", "--ignored", "--nocapture"], {
    cwd: resolve("src-tauri"), windowsHide: true,
    env: { ...process.env, [pathKey]: [binaryDirectory, ...pathList].join(delimiter), AGENT_DOCK_MCP_SYNC_ROOT: root, AGENT_DOCK_CLAUDE_MCP_EXECUTABLE: join(binaryDirectory, "claude.exe"), CLAUDE_CONFIG_DIR: join(root, "claude"), DISABLE_TELEMETRY: "1", DISABLE_ERROR_REPORTING: "1" }, stdio: ["ignore", "pipe", "pipe"],
  });
  child.stdout.on("data", chunk => logList.push(chunk)); child.stderr.on("data", chunk => logList.push(chunk));
  child.on("error", reject); child.on("close", resolveExit);
});
await writeFile(join(root, "native-test.txt"), Buffer.concat(logList));
if (exitCode !== 0) throw Error(`原生联合验证失败，证据保留于 ${root}`);
const report = JSON.parse(await readFile(join(root, "sync-report.json"), "utf8"));
await unlink(join(binaryDirectory, "claude.exe"));
console.log(JSON.stringify({ root, ...report }));
