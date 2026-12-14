import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

// 只在随机隔离配置目录核对原生格式，不启动 MCP 服务或接触真实账号。
const executable = resolve(process.argv[2] ?? "");
if (!process.argv[2]) throw new Error("需要明确的 Claude Code 可执行文件路径");
const root = await mkdtemp(resolve(".playwright-mcp/claude-mcp-"));
const configDirectory = join(root, "claude");
const run = argumentList => new Promise((resolveRun, reject) => {
  const child = spawn(executable, argumentList, { cwd: root, env: { ...process.env, CLAUDE_CONFIG_DIR: configDirectory, DISABLE_TELEMETRY: "1", DISABLE_ERROR_REPORTING: "1" }, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  let stdout = ""; let stderr = "";
  const timeout = setTimeout(() => { child.kill(); reject(new Error("原生格式核对超时")); }, 30000);
  child.stdout.on("data", chunk => { stdout += chunk; if (stdout.length > 1024 * 1024) child.kill(); });
  child.stderr.on("data", chunk => { stderr += chunk; if (stderr.length > 1024 * 1024) child.kill(); });
  child.on("error", error => { clearTimeout(timeout); reject(error); });
  child.on("close", code => { clearTimeout(timeout); resolveRun({ code, stdout, stderr }); });
});
const version = await run(["--version"]);
if (version.code !== 0 || version.stdout.trim() !== "2.1.220 (Claude Code)") throw new Error("原生版本不符合格式核对合同");
const definitionMap = {
  "fixture-stdio": { type: "stdio", command: "fixture-mcp", args: ["--mode", "read"], env: { FIXTURE_API_KEY: "synthetic-mcp-credential-for-format-observation" } },
  "fixture-http": { type: "http", url: "http://127.0.0.1:9/mcp", headers: { Authorization: "Bearer synthetic-http-credential-for-format-observation" } },
  "fixture-sse": { type: "sse", url: "http://127.0.0.1:9/sse", headers: { "X-Fixture-Key": "synthetic-sse-credential-for-format-observation" } },
};
const observationList = [];
for (const [name, definition] of Object.entries(definitionMap)) {
  const added = await run(["mcp", "add-json", "--scope", "user", name, JSON.stringify(definition)]);
  if (added.code !== 0) throw new Error("隔离原生 MCP 登记失败");
  observationList.push({ name, transport: definition.type, addExitCode: added.code });
}
const nativeConfig = JSON.parse(await readFile(join(configDirectory, ".claude.json"), "utf8"));
for (const [name, definition] of Object.entries(definitionMap)) {
  if (JSON.stringify(nativeConfig.mcpServers[name]) !== JSON.stringify(definition)) throw new Error("原生保存字段与输入不一致");
}
const artifact = { mcpServers: nativeConfig.mcpServers };
await writeFile(join(root, "native-mcp.json"), JSON.stringify(artifact, null, 2));
const report = { executableSha256: createHash("sha256").update(await readFile(executable)).digest("hex"), version: version.stdout.trim(), observationList, savedFieldsMatch: true, didStartMcpServers: false };
await writeFile(join(root, "format-report.json"), JSON.stringify(report, null, 2));
console.log(JSON.stringify({ root, ...report }));
