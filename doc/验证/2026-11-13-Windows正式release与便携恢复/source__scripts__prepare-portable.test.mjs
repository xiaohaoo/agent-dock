import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { preparePortable } from "./prepare-portable.mjs";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
fs.mkdirSync(join(repoRoot, ".playwright-mcp"), { recursive: true });
const testRoot = fs.mkdtempSync(join(repoRoot, ".playwright-mcp/portable-packaging-tests-"));
const executableName = process.platform === "win32" ? "Agent Dock.exe" : "Agent-Dock";
const binary = join(testRoot, "explicit-test-fixture.bin");
// 该夹具只验证打包边界，不是可执行发布产物，也不证明桌面启动成功。
const fixtureBytes = Buffer.from("explicit packaging fixture, not an executable\n");
fs.writeFileSync(binary, fixtureBytes);

test("全新发布仅包含程序、空配置目录、说明与匹配哈希清单", () => {
  const output = join(testRoot, "fresh");
  const view = preparePortable(output, binary);
  assert.equal(view.outputRoot, output);
  assert.deepEqual(fs.readdirSync(output).sort(), [executableName, "config", "README.txt", "release-manifest.json"].sort());
  assert.deepEqual(fs.readdirSync(join(output, "config")), []);
  assert.equal(view.manifest.containsCredentials, false);
  assert.equal(view.manifest.executableSha256, createHash("sha256").update(fixtureBytes).digest("hex"));
  assert.deepEqual(JSON.parse(fs.readFileSync(join(output, "release-manifest.json"), "utf8")), view.manifest);
  assert.deepEqual(fs.readFileSync(join(output, executableName)), fixtureBytes);
  if (process.platform !== "win32") assert.equal(fs.statSync(join(output, executableName)).mode & 0o777, 0o755);
});

test("已有空目录、配置数据目录、完成发布目录和文件一律拒绝且内容不变", () => {
  const empty = join(testRoot, "existing-empty");
  fs.mkdirSync(empty);
  const populated = join(testRoot, "existing-live-config");
  fs.mkdirSync(join(populated, "config"), { recursive: true });
  const privateFixture = join(populated, "config", "private-test-fixture.txt");
  fs.writeFileSync(privateFixture, "must remain unchanged; fixture only");
  const file = join(testRoot, "existing-file");
  fs.writeFileSync(file, "do not overwrite");
  for (const output of [empty, populated, join(testRoot, "fresh"), file]) {
    const before = fs.statSync(output);
    assert.throws(() => preparePortable(output, binary), error => error.code === "EEXIST");
    assert.equal(fs.statSync(output).mtimeMs, before.mtimeMs);
  }
  assert.deepEqual(fs.readdirSync(empty), []);
  assert.deepEqual(fs.readdirSync(populated), ["config"]);
  assert.equal(fs.readFileSync(privateFixture, "utf8"), "must remain unchanged; fixture only");
  assert.equal(fs.readFileSync(file, "utf8"), "do not overwrite");
});

test("缺失、空或目录构建来源在创建发布目录前失败", () => {
  const empty = join(testRoot, "empty.bin"); fs.writeFileSync(empty, "");
  for (const [index, source] of [join(testRoot, "missing.bin"), empty, testRoot].entries()) {
    const output = join(testRoot, `invalid-source-${index}`);
    assert.throws(() => preparePortable(output, source));
    assert.equal(fs.existsSync(output), false);
  }
});

test("输出祖先链接和已有链接目标不被跟随或覆盖", () => {
  const actual = join(testRoot, "link-target"); fs.mkdirSync(actual);
  const link = join(testRoot, "linked-parent");
  fs.symlinkSync(actual, link, process.platform === "win32" ? "junction" : "dir");
  assert.throws(() => preparePortable(join(link, "new-package"), binary));
  assert.throws(() => preparePortable(link, binary));
  assert.deepEqual(fs.readdirSync(actual), []);
  assert.equal(fs.lstatSync(link).isSymbolicLink(), true);
});

test("发布文件写入失败保留未完成标记并不发布清单", () => {
  const output = join(testRoot, "failed-write");
  const originalOpen = fs.openSync;
  try {
    fs.openSync = (path, ...argumentList) => {
      if (String(path) === join(output, ".README.part")) throw Object.assign(Error("injected write failure"), { code: "EACCES" });
      return originalOpen(path, ...argumentList);
    };
    syncBuiltinESMExports();
    assert.throws(() => preparePortable(output, binary), /便携打包失败/);
  } finally { fs.openSync = originalOpen; syncBuiltinESMExports(); }
  assert.equal(fs.existsSync(join(output, ".incomplete")), true);
  assert.equal(fs.existsSync(join(output, "release-manifest.json")), false);
  assert.throws(() => preparePortable(output, binary), error => error.code === "EEXIST");
});

test("复制中来源变化不返回完成清单且保留未完成目录", () => {
  const source = join(testRoot, "changing-fixture.bin"); fs.writeFileSync(source, fixtureBytes);
  const output = join(testRoot, "changed-source");
  const originalRead = fs.readSync;
  let changed = false;
  try {
    fs.readSync = (...argumentList) => {
      const count = originalRead(...argumentList);
      if (!changed && count > 0) { changed = true; fs.appendFileSync(source, "changed"); }
      return count;
    };
    syncBuiltinESMExports();
    assert.throws(() => preparePortable(output, source), /便携打包失败/);
  } finally { fs.readSync = originalRead; syncBuiltinESMExports(); }
  assert.equal(changed, true);
  assert.equal(fs.existsSync(join(output, ".incomplete")), true);
  assert.equal(fs.existsSync(join(output, "release-manifest.json")), false);
});

test("发布前配置目录出现额外文件时拒绝无凭据清单且保留现场", () => {
  const output = join(testRoot, "unexpected-config");
  const originalRename = fs.renameSync;
  try {
    fs.renameSync = (source, target) => {
      originalRename(source, target);
      if (String(target) === join(output, "README.txt")) fs.writeFileSync(join(output, "config", "unexpected-fixture.txt"), "external fixture, must not ship");
    };
    syncBuiltinESMExports();
    assert.throws(() => preparePortable(output, binary), /便携打包失败/);
  } finally { fs.renameSync = originalRename; syncBuiltinESMExports(); }
  assert.equal(fs.existsSync(join(output, ".incomplete")), true);
  assert.equal(fs.existsSync(join(output, "release-manifest.json")), false);
  assert.equal(fs.readFileSync(join(output, "config", "unexpected-fixture.txt"), "utf8"), "external fixture, must not ship");
});

test("发布清单前再次核对二进制哈希，拒绝复制完成后被修改的产物", () => {
  const output = join(testRoot, "changed-output");
  const originalRename = fs.renameSync;
  try {
    fs.renameSync = (source, target) => {
      originalRename(source, target);
      if (String(target) === join(output, "README.txt")) fs.appendFileSync(join(output, executableName), "externally changed fixture");
    };
    syncBuiltinESMExports();
    assert.throws(() => preparePortable(output, binary), /便携打包失败/);
  } finally { fs.renameSync = originalRename; syncBuiltinESMExports(); }
  assert.equal(fs.existsSync(join(output, ".incomplete")), true);
  assert.equal(fs.existsSync(join(output, "release-manifest.json")), false);
});

test("并发脚本竞争同一输出只有一个完成且不能复用获胜目录", async () => {
  const output = join(testRoot, "concurrent");
  const run = () => new Promise((resolveRun, rejectRun) => {
    const child = spawn(process.execPath, [join(repoRoot, "scripts/prepare-portable.mjs"), output, binary], { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "", stderr = "";
    child.stdout.on("data", chunk => stdout += chunk);
    child.stderr.on("data", chunk => stderr += chunk);
    child.once("error", rejectRun);
    child.once("close", code => resolveRun({ code, stdout, stderr }));
  });
  const recordList = await Promise.all([run(), run()]);
  assert.deepEqual(recordList.map(item => item.code).sort(), [0, 1]);
  assert.match(recordList.find(item => item.code === 0).stdout, /已生成便携目录/);
  assert.match(recordList.find(item => item.code === 1).stderr, /目标目录已存在/);
  assert.deepEqual(fs.readFileSync(join(output, executableName)), fixtureBytes);
  assert.equal(fs.existsSync(join(output, ".incomplete")), false);
});
