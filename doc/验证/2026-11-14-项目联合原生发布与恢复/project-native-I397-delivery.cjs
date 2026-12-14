const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const prefix = '.playwright-mcp/project-native-I397-';
const base = 'doc/验证/2026-11-14-项目联合原生发布与恢复';
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const nativeRoots = [
  'dd279ea3-e7af-43a2-ace3-34c9c4eef1fd',
  '5b00aadc-4f02-4290-a022-07f812ff2ac1',
  'aa338e64-a385-41a3-94e3-3b07642b1cf5',
  process.argv[2],
].map(id => { assert(id && /^[0-9a-f-]{36}$/.test(id)); return prefix + id; });
const nativeRunList = nativeRoots.map(root => ({ root, report: read(root + '/report.json'), audit: read(root + '/independent-audit.json') }));
assert.deepEqual(nativeRunList.map(item => item.report.passed), [false, false, true, true]);
for (const { audit } of nativeRunList) assert(audit.allReferencesAbsent && audit.databaseUnchanged && audit.integrity === 'ok');
const finalNative = nativeRunList.at(-1);
const regression = read(prefix + 'regression.json'), production = read(prefix + 'production.json');
assert.equal(regression.exitCode, 0); assert.equal(production.exitCode, 0);
assert(regression.sourceUnchangedDuringCheck && production.sourceUnchangedDuringCheck);
assert.deepEqual(regression.sourceList, production.sourceList);
for (const source of production.sourceList) assert.equal(sha(fs.readFileSync(source.path)), source.sha256);
const log = fs.readFileSync(prefix + 'regression.log', 'utf8');
const match = [...log.matchAll(/test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;.*?finished in ([\d.]+)s/g)].at(-1);
assert(match && Number(match[2]) === 0);
const tests = { passed: Number(match[1]), failed: 0, ignored: Number(match[3]), seconds: Number(match[4]), defaultConcurrency: true, fullLibrarySuite: false };
const testExecutable = { path: finalNative.report.testBinary, sha256: finalNative.report.testSha256 };
assert.equal(sha(fs.readFileSync(testExecutable.path)), testExecutable.sha256);
const requirementList = ['P6', 'P7', 'P8', 'P13', 'P14', 'M4', 'M8', 'M12', 'T14'];
const link = `[项目联合原生发布与恢复](验证/${path.basename(base)}.txt)`;
const description = '真实Claude在正常执行后向独立.claude.json增加运行字段，项目第二次预览被历史整文件哈希永久阻断。Application组合现仅在Claude独立MCP目标、全部旧归属节点语义未变、旧快照synced且fileHash=desiredHash及已知project-native-v1/mcp-user-v1格式时，保留实际新文件中的非受管字段重新预览。受管节点变动/删除/禁用复活、未知受管节点、缺钥、坏快照及其他文件外改仍拒绝；预览后外改必须重新确认。未改依赖、IPC、迁移、前端或工具资格。';
const validation = 'Windows/Claude Code2.1.220/显式CLAUDE_CONFIG_DIR，固定摘要真实CLI、生产ProjectService预览/发布/续交、系统密钥链和回环合成模型/MCP，未使用in_isolation。五阶段enabled/updated/rolled_back/disabled/reenabled实际观察Provider认证及模型、用户与受管Prompt、Skill发现/加载、Read中文资源、MCP声明/实际调用及结果带回模型。SQL完成故障后SQLite关闭重开原ID续交/重放，删除故障后回滚重建中文资源与空文件并重放；禁用不再注入三类资源，再启用恢复。最终用例另验生产预览后外改返回external_modified、目标与资源保持、无pending，然后重新预览成功。首写含认证原文恢复点以ADBK/真实系统密钥链解密逐字节相等，应用目录扫描未发现两种合成密钥；退出后独立WinCred存在性检查全部随机引用不存在，SQLite只读完整性ok且哈希不变。';
const failures = '原生首轮MCP通配许可不足导致90秒超时，改为CLI明确授予精确工具名；第二轮真实CLI全部首阶段观测通过后，暴露运行字段导致次轮external_modified，按上述合同修复。隔离回归先误将TEXT projection_version当数值，2通过/1失败；改为已知格式白名单后正向到达外改拒绝，断言误期待生产错误码而隔离授权先返回Conflict，仍2通过/1失败。核对现有授权合同后精确断言隔离冲突，并补真实生产外改拒绝，不修改生产错误码。所有失败原始日志/源码快照保留，失败轮未改判。';
const limits = '仅Windows固定Claude版本及显式目录，合成上游不代表真实账号或公网；未验真实Tauri项目操作、Codex/Gemini项目联合、其他平台/默认目录、跨设备恢复、非协作进程竞态。清除测试密钥链后夹具内ADBK不可再解密，密文未归档，解密证明来自清理前实际断言。I378历史并发失败根因、Messages跨协议流式初始用量待决保持。未重建release，I394便携包不含I395/I396/I397修改；全部77项整项状态保持，整体目标未完成。';
const resultText = `三项新增隔离回归最终通过；相关默认并发${tests.passed}通过/0失败/${tests.ignored}忽略，${tests.seconds}秒，非全库，范围重叠不相加。显式原生测试另1通过/0失败（最终轮），忽略项不当作通过。生产cargo check --offline -j1 --lib通过；${production.sourceList.length}份源码/脚本在检查前后摘要一致。`;
assert(!fs.existsSync(base + '.json'));
fs.writeFileSync(base + '.txt', `I397 项目联合原生发布与恢复（2026-11-14）\n关联${requirementList.join('/')}；设计§12.4 I397、§20.2 D09。唯一验收入口为需求第9章全部77项。\n\n${description}\n\n已完成且已验证：${validation}\n\n${resultText}\n\n失败历史：${failures}\n\n已完成但未验证/未完成/受待决事项阻塞：${limits}\n\n最终真实CLI运行${finalNative.root}；${finalNative.audit.referenceCount}个引用独立检查不存在，${finalNative.audit.encryptedBackupCount}个加密备份，应用目录${finalNative.report.scannedFileCount}文件扫描。各失败和成功轮分别保留报告及独立审计，不归档原生明文认证配置或原始模型请求。命令/源码摘要/差异和日志见同名附件目录；最终检查见-核对.json。\n`);
let acceptance = fs.readFileSync('doc/验收记录.md', 'utf8');
assert(!acceptance.includes('## I397 '));
const headerEnd = acceptance.indexOf('\n', acceptance.indexOf('\n') + 1) + 1;
const increment = `## I397 项目联合原生发布与恢复（2026-11-14）\n\n- 关联${requirementList.join('/')}；设计§12.4 I397、§20.2 D09。${description}\n- 已完成且已验证：${validation}\n- ${resultText}最终独立审计${finalNative.audit.referenceCount}引用不存在、${finalNative.audit.encryptedBackupCount}加密备份、${finalNative.report.scannedFileCount}应用文件未发现合成凭据。\n- 中间失败保留：${failures}\n- 已完成但未验证/未完成/待决：${limits}证据：${link}、[结构化事实与归档摘要](验证/${path.basename(base)}.json)。\n\n`;
fs.writeFileSync('doc/验收记录.md', acceptance.slice(0, headerEnd) + '\n' + increment + acceptance.slice(headerEnd).replace(/^\r?\n/, ''));
let design = fs.readFileSync('doc/实现方案.md', 'utf8');
design = design.replace('P5/P8/P13/P14/M4/M8/M12/T14，编码前登记', 'P6/P7/P8/P13/P14/M4/M8/M12/T14，编码前登记');
design = design.replace('旧快照须synced且fileHash=desiredHash，至少', '旧快照须synced且fileHash=desiredHash、projectionVersion为已知project-native-v1/mcp-user-v1，至少');
design = design.replace('### 20.2 待明确事项', `### 20.2 待明确事项\n\nI397 D09 局部实现与验收（2026-11-14）：${description}${validation}${resultText}${limits}见${link}。\n`);
fs.writeFileSync('doc/实现方案.md', design);
const specification = fs.readFileSync('doc/需求开发.md', 'utf8');
const start = specification.indexOf('### 9.2 逐项验收映射'), end = specification.indexOf('### 9.3 验证记录', start);
assert(start > 0 && end > start);
let mapping = specification.slice(start, end);
for (const id of requirementList) {
  const row = mapping.match(new RegExp(`^\\| ${id} \\|[^\\r\\n]+`, 'm'))?.[0]; assert(row);
  const columns = row.split('|'); assert.equal(columns.length, 6);
  columns[3] += '；§12.4/§20.2 D09 I397 ';
  columns[4] += ` I397：Windows固定Claude真实CLI/系统密钥链的项目四资源联合发布、重开续交/删除回滚、中文资源实际读取及MCP实际调用、禁用再启用和生产预览后外改拒绝已验证；相关${tests.passed}通过/0失败/${tests.ignored}忽略，原生另1通过。仅合成上游，真实Tauri/账号/其他工具与平台未验证，整项状态保持。见${link}。 `;
  mapping = mapping.replace(row, columns.join('|'));
}
fs.writeFileSync('doc/需求开发.md', specification.slice(0, start) + mapping + specification.slice(end));
const trace = spawnSync(process.execPath, ['.playwright-mcp/session-export-I382-traceability.cjs'], { encoding: 'utf8', windowsHide: true });
assert.equal(trace.status, 0, trace.stdout + trace.stderr);
const traceability = JSON.parse(trace.stdout);
let patch = '';
for (const name of fs.readdirSync(prefix + 'before')) {
  const target = name.replaceAll('__', '/');
  const diff = spawnSync('git', ['diff', '--no-index', '--', prefix + 'before/' + name, target], { encoding: 'utf8', windowsHide: true });
  assert([0, 1].includes(diff.status)); patch += diff.stdout;
}
for (const file of ['src-tauri/src/tests/project_snapshot/project_projection/native_claude.rs', 'src-tauri/src/tests/project_snapshot/project_projection/publication/mcp_rebase.rs', 'scripts/verify-native-project.mjs']) {
  const diff = spawnSync('git', ['diff', '--no-index', '--', '/dev/null', file], { encoding: 'utf8', windowsHide: true });
  assert.equal(diff.status, 1, diff.stderr); patch += diff.stdout;
}
fs.writeFileSync(prefix + 'changes.patch', patch);
fs.mkdirSync(base);
const fileMap = new Map();
const add = (source, name) => { assert(!fileMap.has(name)); fileMap.set(name, source); };
for (const source of production.sourceList) add(source.path, 'source__' + source.path.replaceAll('/', '__'));
for (const name of fs.readdirSync('.playwright-mcp').filter(name => name.startsWith('project-native-I397-') && fs.statSync('.playwright-mcp/' + name).isFile())) add('.playwright-mcp/' + name, name);
for (const name of fs.readdirSync(prefix + 'before')) add(prefix + 'before/' + name, 'before__' + name);
for (let index = 0; index < nativeRoots.length; index++) {
  const root = nativeRoots[index];
  for (const name of fs.readdirSync(root).filter(name => ['backend-output.txt', 'backend-report.json', 'report.json', 'independent-audit.json', 'mcp-calls.jsonl', 'mcp.cjs'].includes(name) || /^preview-[0-9a-f-]+\.json$/.test(name))) add(root + '/' + name, `native-run${index + 1}__${name}`);
}
const archiveList = [...fileMap].map(([name, source]) => {
  const bytes = fs.readFileSync(source), target = base + '/' + name;
  assert(!/synthetic-(?:project|original)-[a-f0-9-]{36}/i.test(bytes.toString('utf8')), `归档发现合成凭据：${source}`);
  fs.writeFileSync(target, bytes, { flag: 'wx' }); assert.equal(sha(fs.readFileSync(target)), sha(bytes));
  return { sourcePath: source.replaceAll('\\', '/'), archivePath: target.replaceAll('\\', '/'), sha256: sha(bytes), bytes: bytes.length };
});
fs.writeFileSync(base + '.json', JSON.stringify({ increment: 'I397', requirements: requirementList, scope: { platform: 'Windows', cliVersion: 'Claude Code 2.1.220', explicitConfigDirectory: true, productionAuthorization: true, localSyntheticModel: true, systemKeychain: true, realTauri: false, remoteAccount: false, releaseRebuilt: false, all77WholeRequirementStatusesUnchanged: true }, tests, testExecutable, nativeRunList, regression, production, traceability, failures, limits, archiveList, goalComplete: false }, null, 2));
console.log(JSON.stringify({ tests, traceability, archives: archiveList.length, sourceFiles: production.sourceList.length, finalNativeRoot: finalNative.root }, null, 2));
