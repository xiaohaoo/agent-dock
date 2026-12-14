const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const prefix = '.playwright-mcp/project-codex-I398-';
const base = 'doc/验证/2026-11-14-Codex项目联合发布与入口名恢复';
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const [codexId, claudeId] = process.argv.slice(2);
for (const id of [codexId, claudeId]) assert(/^[0-9a-f-]{36}$/.test(id));
const codexRoots = ['9108d0dc-51e2-439a-918c-cfa4f89bbbaf', 'a12cd9ce-25e8-41e6-bbfc-c133f6d0e09e', '1e3eced4-d29e-4798-bd21-ff0ecadd3a2a', codexId].map(id => prefix + id);
const claudeRoots = ['b9de08d6-1dc3-4b3f-b56a-ac5e3eb69ebd', 'a6f1eaca-2b29-4022-8425-e59b5bf4cfde', claudeId].map(id => '.playwright-mcp/project-native-I397-' + id);
const nativeRunList = [...codexRoots, ...claudeRoots].map(root => ({ root, report: read(root + '/report.json'), audit: read(root + '/independent-audit.json') }));
assert.deepEqual(nativeRunList.map(item => item.report.passed), [false, false, false, true, true, false, true]);
for (const { audit } of nativeRunList) assert(audit.integrity === 'ok' && audit.allReferencesAbsent && audit.databaseUnchanged && audit.pendingCount === 0);
const finalCodex = nativeRunList[3], finalClaude = nativeRunList[6];
assert(finalCodex.report.postPreviewExternalChangeRejected && finalCodex.audit.exactNativeMetadataName);
const regression = read(prefix + 'regression.json'), production = read(prefix + 'production.json');
for (const check of [regression, production]) assert(check.exitCode === 0 && check.sourceUnchangedDuringCheck);
assert.deepEqual(regression.sourceList, production.sourceList);
for (const source of production.sourceList) assert.equal(sha(fs.readFileSync(source.path)), source.sha256);
assert.equal(finalCodex.report.testSha256, finalClaude.report.testSha256);
const testExecutable = { path: finalCodex.report.testBinary, sha256: finalCodex.report.testSha256 };
assert.equal(sha(fs.readFileSync(testExecutable.path)), testExecutable.sha256);
const match = [...fs.readFileSync(prefix + 'regression.log', 'utf8').matchAll(/test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;.*?finished in ([\d.]+)s/g)].at(-1);
assert(match && match[2] === '0');
const tests = { passed: +match[1], failed: 0, ignored: +match[3], seconds: +match[4], defaultConcurrency: true, fullLibrarySuite: false };
const requirements = ['P6', 'P7', 'P8', 'P13', 'P14', 'M4', 'M8', 'M12', 'T14'];
const link = `[Codex项目联合发布与入口名恢复](验证/${path.basename(base)}.txt)`;
const description = '真实Codex发现项目发布入口实际为skill.md，固定版本加载器精确要求SKILL.md。Platform现于目标锁与持久意图内核对普通文件、ASCII等价名、规范化身份及前后内容哈希，用MoveFileExW校正实际根入口名并刷新父目录；正文原子发布与名称校正为两步，中断沿原pending恢复。Application在同哈希发布、已发布正文续交及删除回滚中同样恢复名称；Windows禁用授权按既有ASCII折叠身份去重真实目录项与快照补偿路径，保留原文件摘要。普通资源不改名，源路径冲突与既有外改/链接/目录资格门禁保持，未改依赖、IPC、迁移或工具资格。';
const validation = 'Windows/Codex0.162.1/显式CODEX_HOME，官方摘要固定三件套，ProjectService生产授权入口、真实系统密钥链、回环Responses合成模型与stdio MCP。五阶段enabled/updated/rolled_back/disabled/reenabled实际观测Provider认证及模型、原用户与受管AGENTS.md、显式Skill正文、MCP声明/调用及从真实中文资源读取的结果带回后续模型请求。更新SQL完成故障后关库重开原ID续交/重放，删除故障后回滚重建中文目录与空文件/重放，干净禁用三类资源不注入，再启用恢复。config.toml注释/未知字段/关闭内置Skills设置及auth.json原字节保留，含认证首写点用真实密钥链解密逐字节核对。独立只读SQLite/WinCred存在性审计、应用树三种合成密钥扫描通过。相同最终测试程序另跑Claude2.1.220原生完整五阶段及生产预览后外改拒绝回归。';
const failures = '保留全部失败：共享测试抽取初次编译缺SkillService导入；Codex首轮因继承未关闭stdin管道等待EOF，90秒超时、未发模型请求；第二轮Provider/Prompt正确但Skill未加载，另暴露MCP namespace声明与夹具平面工具假设不符；修复生产入口名及夹具namespace后，第三轮两阶段CLI资源读取/MCP调用通过，禁用预览暴露目录项与快照重复，Claude同源回归亦同样失败。隔离名称测试初次误用私有TestRoot字段导致编译失败；禁用合并测试首次漏导入私有辅助函数亦编译失败；均修复测试边界导入，未扩大可见性。失败轮原始受限日志、驱动及编译失败源码保留，未改判。独立原生Skills六阶段预检仅用于定位，不作为生产项目发布证明。ReplaceFile/MoveFile大小写诊断现场曾有后续探测改动，只归档脚本，不声称原报告代表最终状态。';
const limits = '仅Windows固定Codex与Claude版本、显式随机目录和本地合成上游；真实Tauri项目联合、真实Provider账号/公网、Gemini项目联合、默认目录、macOS/Linux、跨设备/非协作外写竞态未验证。不是整库测试，忽略项不是通过，范围重叠不相加。名称校正故障中断以隔离状态模拟覆盖，未证明断电时设备持久性。清理密钥链后夹具ADBK不可再解密，解密证明来自清理前断言，密文/原生认证配置/原始模型请求不归档。I378历史并发失败根因与Messages跨协议流式初始用量仍待决。I394便携release未重建，不含I395至I398修改；全部77项整项状态保持，整体目标未完成。';
const result = `相关默认并发${tests.passed}通过/0失败/${tests.ignored}忽略，${tests.seconds}秒；最终两个显式原生用例各1通过/0失败。新增名称/快照合并定向回归结果见日志，重叠不重复计数。生产cargo check --offline -j1 --lib通过，${production.sourceList.length}份源码/脚本在两项检查前后摘要一致。最终Codex独立审计${finalCodex.audit.referenceCount}引用不存在/${finalCodex.audit.encryptedBackupCount}加密备份/${finalCodex.report.scannedFileCount}应用文件扫描；Claude为${finalClaude.audit.referenceCount}/${finalClaude.audit.encryptedBackupCount}/${finalClaude.report.scannedFileCount}。`;
assert(!fs.existsSync(base + '.json') && !fs.existsSync(base));
fs.writeFileSync(base + '.txt', `I398 Codex项目联合发布与入口名恢复（2026-11-14）\n关联${requirements.join('/')}；设计§12.4 I398、§20.2 D09。唯一验收入口为需求第9章全部77项。\n\n${description}\n\n已完成且已验证：${validation}\n\n${result}\n\n失败历史：${failures}\n\n已完成但未验证/未完成/受待决事项阻塞：${limits}\n\n最终Codex：${finalCodex.root}\n最终Claude：${finalClaude.root}\n命令、源码、失败历史和独立审计见同名附件目录；最终核对见-核对.json。\n`);
let acceptance = fs.readFileSync('doc/验收记录.md', 'utf8');
assert(!acceptance.includes('## I398 '));
const position = acceptance.indexOf('## I397 ');
assert(position > 0);
acceptance = acceptance.slice(0, position) + `## I398 Codex项目联合发布与入口名恢复（2026-11-14）\n\n- 关联${requirements.join('/')}；设计§12.4 I398、§20.2 D09。${description}\n- 已完成且已验证：${validation}\n- ${result}\n- 中间失败保留：${failures}\n- 已完成但未验证/未完成/待决：${limits}证据：${link}、[结构化事实与归档摘要](验证/${path.basename(base)}.json)。\n\n` + acceptance.slice(position);
fs.writeFileSync('doc/验收记录.md', acceptance);
let design = fs.readFileSync('doc/实现方案.md', 'utf8');
design = design.replace('### 20.2 待明确事项', `### 20.2 待明确事项\n\nI398 D09 局部实现与验收（2026-11-14）：${description}${validation}${result}${limits}见${link}。\n`);
fs.writeFileSync('doc/实现方案.md', design);
const specification = fs.readFileSync('doc/需求开发.md', 'utf8');
const start = specification.indexOf('### 9.2 逐项验收映射'), end = specification.indexOf('### 9.3 验证记录', start);
assert(start > 0 && end > start);
let mapping = specification.slice(start, end);
for (const id of requirements) {
  const row = mapping.match(new RegExp(`^\\| ${id} \\|[^\\r\\n]+`, 'm'))?.[0]; assert(row);
  const columns = row.split('|'); assert.equal(columns.length, 6);
  columns[3] += '；§12.4/§20.2 D09 I398 ';
  columns[4] += ` I398：Windows固定Codex真实CLI/系统密钥链项目联合发布、中文资源MCP实际读取、重开续交/删除回滚/禁用再启用及SKILL.md实际入口名恢复已验证；同源Claude回归通过。相关${tests.passed}通过/0失败/${tests.ignored}忽略，最终原生另各1通过；合成上游，真实Tauri/账号/其他平台未验证，整项状态保持。见${link}。 `;
  mapping = mapping.replace(row, columns.join('|'));
}
fs.writeFileSync('doc/需求开发.md', specification.slice(0, start) + mapping + specification.slice(end));
const trace = spawnSync(process.execPath, ['.playwright-mcp/session-export-I382-traceability.cjs'], { encoding: 'utf8', windowsHide: true });
assert.equal(trace.status, 0, trace.stdout + trace.stderr);
const traceability = JSON.parse(trace.stdout);
let patch = '';
const beforeNames = fs.readdirSync(prefix + 'before');
for (const name of beforeNames) {
  const target = name.replaceAll('__', '/');
  const diff = spawnSync('git', ['diff', '--no-index', '--', prefix + 'before/' + name, target], { encoding: 'utf8', windowsHide: true });
  assert([0, 1].includes(diff.status)); patch += diff.stdout;
}
for (const source of production.sourceList.filter(item => !beforeNames.includes(item.path.replaceAll('/', '__')) && /(?:native_codex|native_support|name_case|verify-native-codex-project)/.test(item.path))) {
  const diff = spawnSync('git', ['diff', '--no-index', '--', '/dev/null', source.path], { encoding: 'utf8', windowsHide: true });
  assert.equal(diff.status, 1, diff.stderr); patch += diff.stdout;
}
fs.writeFileSync(prefix + 'changes.patch', patch);
fs.mkdirSync(base);
const files = new Map();
const add = (source, name) => { assert(!files.has(name)); files.set(name, source); };
for (const source of production.sourceList) add(source.path, 'source__' + source.path.replaceAll('/', '__'));
for (const name of fs.readdirSync('.playwright-mcp').filter(name => name.startsWith('project-codex-I398-') && fs.statSync('.playwright-mcp/' + name).isFile())) add('.playwright-mcp/' + name, name);
for (const name of beforeNames) add(prefix + 'before/' + name, 'before__' + name);
for (let index = 0; index < nativeRunList.length; index++) {
  const root = nativeRunList[index].root;
  for (const name of fs.readdirSync(root).filter(name => ['backend-output.txt', 'backend-report.json', 'report.json', 'independent-audit.json', 'mcp-calls.jsonl', 'mcp.cjs'].includes(name) || /^preview-[0-9a-f-]+\.json$/.test(name))) add(root + '/' + name, `native-run${index + 1}__${name}`);
}
for (const name of ['report.json', 'request-report.json']) add('.playwright-mcp/codex-skills-a5d3ab5b-5a37-4243-9ee3-c43ccf943419/' + name, 'discovery-preflight__' + name);
add('.playwright-mcp/codex-skills-source/codex-rs_ext_skills_src_loader_discovery.rs', 'codex-pinned-loader-discovery.rs');
add('.playwright-mcp/codex-skills-source/tree.json', 'codex-pinned-source-tree.json');
add('.playwright-mcp/cli-native-source/official-release.json', 'codex-official-release.json');
add('.playwright-mcp/project-native-I397-audit.py', 'claude-independent-audit.py');
const archiveList = [...files].map(([name, source]) => {
  const bytes = fs.readFileSync(source), target = base + '/' + name;
  assert(!/synthetic-(?:(?:codex-)?(?:project|original|auth))-[a-f0-9-]{36}/i.test(bytes.toString('utf8')), `归档发现合成凭据：${source}`);
  fs.writeFileSync(target, bytes, { flag: 'wx' });
  return { sourcePath: source.replaceAll('\\', '/'), archivePath: target, sha256: sha(bytes), bytes: bytes.length };
});
fs.writeFileSync(base + '.json', JSON.stringify({ increment: 'I398', requirements, scope: { platform: 'Windows', codexVersion: '0.162.1', claudeVersion: '2.1.220', explicitConfigDirectories: true, productionAuthorization: true, localSyntheticModel: true, systemKeychain: true, realTauri: false, remoteAccount: false, releaseRebuilt: false, all77WholeRequirementStatusesUnchanged: true }, tests, testExecutable, nativeRunList, regression, production, traceability, failures, limits, archiveList, goalComplete: false }, null, 2));
console.log(JSON.stringify({ tests, traceability, archives: archiveList.length, sourceFiles: production.sourceList.length, finalCodex: finalCodex.root, finalClaude: finalClaude.root }, null, 2));
