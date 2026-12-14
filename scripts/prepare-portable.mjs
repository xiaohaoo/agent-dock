import { createHash, randomUUID } from "node:crypto";
import { closeSync, constants, fstatSync, fsyncSync, lstatSync, mkdirSync, openSync, readSync, readdirSync, readFileSync, renameSync, unlinkSync, writeSync, fchmodSync } from "node:fs";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function inspectAncestors(path, allowMissing = false) {
  for (let current = path; ; current = dirname(current)) {
    try {
      const metadata = lstatSync(current);
      if (metadata.isSymbolicLink() || !metadata.isDirectory()) throw Error("路径祖先必须是普通目录，不能包含链接。");
    } catch (error) {
      if (!allowMissing || error.code !== "ENOENT") throw error;
    }
    if (dirname(current) === current) break;
  }
}

function writeDurable(path, content) {
  const descriptor = openSync(path, "wx", 0o600);
  try {
    const byteArray = Buffer.from(content);
    for (let offset = 0; offset < byteArray.length;) offset += writeSync(descriptor, byteArray, offset, byteArray.length - offset);
    fsyncSync(descriptor);
  } finally { closeSync(descriptor); }
}

function copyExecutable(sourcePath, temporaryPath) {
  inspectAncestors(dirname(sourcePath));
  const sourceMetadata = lstatSync(sourcePath, { bigint: true });
  if (!sourceMetadata.isFile() || sourceMetadata.isSymbolicLink() || sourceMetadata.size === 0n) throw Error("构建产物必须是非空普通文件。");
  const source = openSync(sourcePath, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  let target;
  try {
    const before = fstatSync(source, { bigint: true });
    if (before.dev !== sourceMetadata.dev || before.ino !== sourceMetadata.ino || !before.isFile()) throw Error("构建产物身份已变化。");
    target = openSync(temporaryPath, "wx", 0o600);
    const hash = createHash("sha256");
    const byteArray = Buffer.alloc(64 * 1024);
    let copiedSize = 0n;
    for (;;) {
      const count = readSync(source, byteArray, 0, byteArray.length, null);
      if (!count) break;
      hash.update(byteArray.subarray(0, count));
      for (let offset = 0; offset < count;) offset += writeSync(target, byteArray, offset, count - offset);
      copiedSize += BigInt(count);
      if (copiedSize > before.size) throw Error("构建产物在复制期间增长，请重新构建。");
    }
    const after = fstatSync(source, { bigint: true });
    const current = lstatSync(sourcePath, { bigint: true });
    if (copiedSize !== before.size || before.size !== after.size || before.mtimeNs !== after.mtimeNs || before.ctimeNs !== after.ctimeNs || current.dev !== before.dev || current.ino !== before.ino || current.size !== after.size || current.mtimeNs !== after.mtimeNs || current.ctimeNs !== after.ctimeNs || current.isSymbolicLink()) throw Error("构建产物在复制期间发生变化，请重新构建。");
    if (process.platform !== "win32") fchmodSync(target, 0o755);
    fsyncSync(target);
    return hash.digest("hex");
  } finally {
    if (target !== undefined) closeSync(target);
    closeSync(source);
  }
}

function hashFile(path) {
  const descriptor = openSync(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const hash = createHash("sha256");
    const byteArray = Buffer.alloc(64 * 1024);
    for (;;) {
      const count = readSync(descriptor, byteArray, 0, byteArray.length, null);
      if (!count) return hash.digest("hex");
      hash.update(byteArray.subarray(0, count));
    }
  } finally { closeSync(descriptor); }
}

export function preparePortable(outputDirectory = "dist-portable", binaryPath = "") {
  if (!outputDirectory || outputDirectory.includes("\0")) throw Error("便携目录参数无效。");
  const config = JSON.parse(readFileSync(join(repoRoot, "src-tauri/tauri.conf.json"), "utf8"));
  if (typeof config.version !== "string" || !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/.test(config.version)) throw Error("发布版本无效。");
  const executableName = process.platform === "win32" ? "Agent Dock.exe" : "Agent-Dock";
  if (!binaryPath) {
    const suffix = process.platform === "win32" ? ".exe" : "";
    binaryPath = ["tauri-app", "agent-dock"].map(name => join(repoRoot, "src-tauri/target/release", name + suffix)).find(path => {
      try { return lstatSync(path).isFile(); } catch { return false; }
    });
  }
  if (!binaryPath) throw Error("未找到构建产物。请先运行 tauri build，或指定可执行文件。");
  const sourcePath = resolve(binaryPath);
  const sourceMetadata = lstatSync(sourcePath);
  if (!sourceMetadata.isFile() || sourceMetadata.isSymbolicLink() || sourceMetadata.size === 0) throw Error("构建产物必须是非空普通文件。");
  const outputRoot = isAbsolute(outputDirectory) ? resolve(outputDirectory) : resolve(repoRoot, outputDirectory);
  inspectAncestors(dirname(outputRoot), true);
  mkdirSync(dirname(outputRoot), { recursive: true });
  inspectAncestors(dirname(outputRoot));
  // 独占创建，拒绝空目录、已有发布包和实际运行目录；不执行覆盖或递归清理。
  mkdirSync(outputRoot, { mode: 0o700 });
  const markerPath = join(outputRoot, ".incomplete");
  try {
    writeDurable(markerPath, "Agent Dock 便携包尚未完成，请勿作为发布产物使用。\n");
    mkdirSync(join(outputRoot, "config"), { mode: 0o700 });
    const temporaryBinary = join(outputRoot, `.executable-${randomUUID()}.part`);
    const executableSha256 = copyExecutable(sourcePath, temporaryBinary);
    const executablePath = join(outputRoot, executableName);
    renameSync(temporaryBinary, executablePath);
    const readme = `Agent Dock 便携目录\n\n启动：${executableName}\n配置目录：config/\n\n请将整个目录放在可写位置运行。发布时 config 为空，不包含数据库或凭据。\n仅在所有设备关闭应用后传递运行目录；异机凭据和路径须重新关联。\n出现 .incomplete 标记的目录未完成打包，请勿发布。\nWindows 需要 WebView2 Runtime；Linux 需要 WebKitGTK 4.1；macOS 签名与系统许可需单独验证。\n`;
    const temporaryReadme = join(outputRoot, ".README.part");
    writeDurable(temporaryReadme, readme);
    renameSync(temporaryReadme, join(outputRoot, "README.txt"));
    const manifest = { format: "agent-dock-portable", version: config.version, executable: executableName, executableSha256, configDirectory: "config", containsCredentials: false };
    const temporaryManifest = join(outputRoot, ".manifest.part");
    writeDurable(temporaryManifest, JSON.stringify(manifest, null, 2) + "\n");
    const expectedEntrySet = new Set([executableName, "config", "README.txt", ".manifest.part", ".incomplete"]);
    const entryList = readdirSync(outputRoot);
    if (entryList.length !== expectedEntrySet.size || entryList.some(entry => !expectedEntrySet.has(entry)) || readdirSync(join(outputRoot, "config")).length) throw Error("发布目录出现额外内容，不能声明为干净发布包。");
    for (const entry of entryList) {
      const metadata = lstatSync(join(outputRoot, entry));
      if (metadata.isSymbolicLink() || (entry === "config" ? !metadata.isDirectory() : !metadata.isFile())) throw Error("发布目录项发生变化。");
    }
    if (hashFile(executablePath) !== executableSha256) throw Error("便携构建产物读回哈希不一致。");
    renameSync(temporaryManifest, join(outputRoot, "release-manifest.json"));
    unlinkSync(markerPath);
    return { outputRoot, manifest };
  } catch (error) {
    throw new Error("便携打包失败，已保留未完成目录；请勿发布或复用该目录。", { cause: error });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    if (process.argv.length > 4) throw Error("用法：node scripts/prepare-portable.mjs [输出目录] [可执行文件]");
    const { outputRoot } = preparePortable(process.argv[2], process.argv[3]);
    process.stdout.write(`已生成便携目录：${outputRoot}\n`);
  } catch (error) {
    process.stderr.write(`便携打包失败：${error.code === "EEXIST" ? "目标目录已存在，请使用全新输出目录；已有文件未被覆盖。" : error.message}\n`);
    process.exitCode = 1;
  }
}
