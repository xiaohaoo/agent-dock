const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { spawnSync } = require('node:child_process');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const prefix = '.playwright-mcp/project-skill-unicode-I395-';
const base = 'doc/验证/2026-11-13-项目Skills中文目录发布与恢复';
const regression = read(prefix + 'regression.json');
const production = read(prefix + 'production.json');
assert.equal(regression.exitCode, 0); assert.equal(production.exitCode, 0);
assert(regression.sourceUnchangedDuringCheck && production.sourceUnchangedDuringCheck);
assert.deepEqual(regression.sourceList, production.sourceList);
for (const file of production.sourceList) assert.equal(sha(fs.readFileSync(file.path)), file.sha256);
const log = fs.readFileSync(prefix + 'regression.log', 'utf8');
const summary = [...log.matchAll(/test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;.*?finished in ([\d.]+)s/g)].at(-1);
assert(summary); assert.equal(Number(summary[2]), 0);
const tests = { passed: Number(summary[1]), failed: 0, ignored: Number(summary[3]), seconds: Number(summary[4]), defaultConcurrency: true, fullLibrarySuite: false };
const checkLog = fs.readFileSync(prefix + 'production.log', 'utf8');
assert(checkLog.includes('Finished'));
const evidenceLink = `[项目Skills中文目录发布与恢复](验证/${path.basename(base)}.txt)`;
const requirementList = ['P13', 'P14', 'M12', 'T14'];
const narrative = `I395 项目 Skills 中文目录发布与恢复（2026-11-13）
关联P13/P14/M12/T14；设计§12.4 I395及§20.2 D09。唯一验收入口仍为需求开发.md第9章全部77项，本轮只补限定子范围。

问题：单Skill采集/便携快照已支持UTF-8路径，项目发布在Application、Repository和恢复点逻辑身份中仍要求整条相对路径ASCII；即使解除这些检查，首次发布/删除回滚也会被Platform的缺失非ASCII父目录校验阻止。
实现：Domain新增validate_skill_publication_path，授权发现、组合/删除/恢复、Repository声明检查与ADBK恢复点共用。沿用512个UTF-8字节/32段/单段240字符及设备名、控制字符、穿越规则；最终文件名仍为ASCII，父目录的Unicode大小写转换须分别与ASCII转换相等。允许参考资料/嵌套目录/run.sh、无大小写映射的其他Unicode目录；不做Unicode规范化，不把é、Ä、İ、Σ等未经核实的大小写语义映射进目标。
Platform以最近真实祖先canonicalize为锚延伸尚未创建的上述Unicode目录，预览及锁定不创建目录；创建/发布前后复核身份一致。TargetLock的非ASCII文件名门禁及网络卷、链接/重解析点/硬链接、设备名/ADS拒绝保持。普通配置ID预算不变，无依赖/IPC/迁移/前端改动。

验证：新增6项测试（4项路径/生命周期、1项清单合并、1项目标锁/原子发布），并扩展恢复点身份、非法父目录拒绝及真实子进程互斥/退出释放测试。隔离CODEX_HOME、真实文件/SQLite/ADBK与内存凭据；不是系统密钥链或真实CLI验收。
1. 路径成功/空值/穿越/设备名/ADS/中文文件名和Unicode大小写拒绝，中文目录相对路径精确512字节接受、513拒绝。
2. 未存在目标首次预览无写入；中文嵌套文件和零字节文件首次发布、更新、加密首写点解密原字节及规范化路径一致、禁用空归属、再启用复用唯一首写点。
3. SQL发布阶段故障保存暂存/原ID；SQLite重开后暂存篡改拒绝且保留现场，恢复原暂存后原ID续交及终态重放成功。
4. 删除预览后外改拒绝；提交阶段SQL故障保留pending，删除空中文父目录后SQLite重开，以原ADBK恢复点回滚重建目录及零字节文件，重复回滚幂等。
5. 中文目录清单保留目标摘要、ASCII文件名大小写碰撞拒绝；独立程序锁目录在目录创建/原子发布前后互斥且身份一致。
6. 真实子进程对ASCII及中文缺失父目录两组持锁竞争，创建后仍拒绝另一副本；退出跳过Drop后内核释放，后续可取得锁。子进程77/83为测试约定退出码，不是桌面程序崩溃。
最终相关默认并发回归：${tests.passed}通过/0失败/${tests.ignored}忽略，${tests.seconds}秒；命令与测试编译参数见checks.ps1和regression.json。不是全库回归，与定向重叠结果不累加。4项忽略需显式原生CLI/系统密钥链环境，不计通过。既有I378默认并发历史失败本轮即使未复现也不关闭其根因待查。
无测试优化覆盖的生产cargo check --offline -j1 --lib通过，原始告警/耗时见production.log。11份相关源码在两项检查前后及归档时摘要一致，记录与实际源码绑定；范围格式/脚本语法/差异/77项映射另经最终检查。

失败历史：首轮中间实现1通过/3失败，均被缺失非ASCII父目录旧规则阻止；第二轮4通过/3失败，目录锁等已通过，生命周期被Repository遗漏的ASCII声明校验阻止。按调用链修复，未放宽失败断言。第一次扩大编译发现新增未使用导入，明确只终止自有rustc，exit101日志和source记录保留；清理后重跑最终完整相关组。一次apply_patch因上下文不符未应用，随后读实际源码精确修改，没有批量覆盖。

已完成且已验证：上述Windows隔离后端限定范围。已完成但未验证：真实Tauri/UI及正式CLI/账号/系统密钥链联合、macOS/Linux/跨进程不协作外改。未完成/待决：中文等非ASCII最终文件名、非ASCII大小写路径、大小写敏感目录、目录形状转换、全工具/全平台/跨设备范围及既有D项。没有用本机文件测试提升外部兼容资格。
本轮没有重建release或便携包，I394仍为旧源码产物，不包含本次修改。全部77项整项状态保持，目标未完成。
原始失败和成功日志、执行脚本、修改前/后源码、最小差异与SHA256清单见同名附件目录及JSON。
`;
assert(!fs.existsSync(base + '.json'));
fs.writeFileSync(base + '.txt', narrative);
const acceptanceFile = 'doc/验收记录.md';
const acceptance = fs.readFileSync(acceptanceFile, 'utf8');
assert(!acceptance.includes('## I395 '));
const increment = `## I395 项目Skills中文目录发布与恢复（2026-11-13）

- 关联P13/P14/M12/T14；设计§12.4 I395、§20.2 D09。修复整路径ASCII限制，支持“参考资料/嵌套目录/run.sh”等无Unicode大小写映射的父目录；最终文件名仍限ASCII。Domain统一发现授权/组合/删除/Repository声明/恢复点身份校验，Platform允许从真实祖先延伸这类缺失目录，预览不写入、创建/发布后核对同一身份。无新依赖/IPC/迁移或前端改动。
- 已完成且已验证（Windows隔离后端）：新增6项测试并扩展恢复点/拒绝/跨进程锁断言，覆盖512字节正反边界、首次发布/更新/加密首写点、禁用再启用、SQL故障后重开原ID续交及篡改拒绝、删除回滚重建目录和零字节文件、重复恢复幂等。真实子进程在目录创建前后跨副本互斥、退出跳过Drop后释放通过。
- 最终相关默认并发回归${tests.passed}通过/0失败/${tests.ignored}忽略（${tests.seconds}秒），不是全库；4项显式原生CLI/系统密钥链测试未执行。无测试编译覆盖的生产Rust检查通过，11份源码在检查前后/最终归档哈希相同。I378历史间歇失败根因仍保持待查。
- 中间失败保留：首轮1通过/3失败为缺失中文父目录的Platform门禁，第二轮4通过/3失败为Repository遗留ASCII声明；逐层补齐共用规则。一次扩大编译为清理新增未使用导入而明确中止，未执行测试；原日志和失败元数据保留。未放宽断言或清除来源来掩盖问题。
- 已完成但未验证/未完成/待决：本轮为隔离真实文件/SQLite/ADBK和内存凭据，不代表真实Tauri/CLI/账号/系统密钥链、非协作跨进程竞争或macOS/Linux；非ASCII最终文件名、非ASCII大小写映射、大小写敏感目录及其他外部边界继续受门禁约束。未重建I394 release/便携包，全部77项整项状态保持。证据：${evidenceLink}、[结构化事实与源码摘要](验证/${path.basename(base)}.json)。

`;
const headerEnd = acceptance.indexOf('\n', acceptance.indexOf('\n') + 1) + 1;
fs.writeFileSync(acceptanceFile, acceptance.slice(0, headerEnd) + '\n' + increment + acceptance.slice(headerEnd).replace(/^\r?\n/, ''));
const designFile = 'doc/实现方案.md';
let design = fs.readFileSync(designFile, 'utf8').replace(/\nI395 编码边界补充/, '\n\nI395 编码边界补充');
const decisionAnchor = '### 20.2 待明确事项';
assert(design.includes(decisionAnchor));
design = design.replace(decisionAnchor, decisionAnchor + `\n\nI395 D09 局部实现与验收（2026-11-13）：§12.4限定支持无Unicode大小写映射的父目录及ASCII文件名，项目发现/组合/Repository声明/ADBK和缺失父目录规范化现共用明确边界。Windows隔离后端${tests.passed}通过/0失败/${tests.ignored}忽略，生产Rust检查通过；不能视为真实CLI/密钥链、非ASCII文件名、大小写敏感目录或三平台资格。I378历史间歇失败根因不关闭，整项状态保持。详见${evidenceLink}。\n`);
fs.writeFileSync(designFile, design);
const specificationFile = 'doc/需求开发.md';
const specification = fs.readFileSync(specificationFile, 'utf8');
const start = specification.indexOf('### 9.2 逐项验收映射');
const end = specification.indexOf('### 9.3 验证记录', start);
let mapping = specification.slice(start, end);
for (const id of requirementList) {
  const row = mapping.match(new RegExp(`^\\| ${id} \\|[^\\r\\n]+`, 'm'))?.[0]; assert(row);
  const columns = row.split('|'); assert.equal(columns.length, 6);
  columns[3] += '；§12.4/§20.2 D09 I395 ';
  columns[4] += ` I395：项目Skills支持中文等无Unicode大小写映射的父目录及ASCII文件名，完整发布/更新/加密首写点/禁用/重开续交/删除回滚和跨副本锁已在Windows隔离后端验证；相关${tests.passed}通过/0失败/${tests.ignored}忽略。真实桌面/CLI/密钥链/其他平台、非ASCII文件名及整项状态保持，未重建release。见${evidenceLink}。 `;
  mapping = mapping.replace(row, columns.join('|'));
}
fs.writeFileSync(specificationFile, specification.slice(0, start) + mapping + specification.slice(end));
const trace = spawnSync(process.execPath, ['.playwright-mcp/session-export-I382-traceability.cjs'], { encoding: 'utf8' });
assert.equal(trace.status, 0, trace.stdout + trace.stderr);
const traceability = JSON.parse(trace.stdout);
fs.mkdirSync(base, { recursive: false });
const files = production.sourceList.map(file => ({ source: file.path, name: `source__${file.path.replaceAll('/', '__')}` }));
for (const name of fs.readdirSync('.playwright-mcp').filter(name => name.startsWith('project-skill-unicode-I395-') && fs.statSync(path.join('.playwright-mcp', name)).isFile())) files.push({ source: path.join('.playwright-mcp', name), name });
for (const name of fs.readdirSync(prefix + 'before')) files.push({ source: path.join(prefix + 'before', name), name: `before__${name}` });
const archiveList = files.map(file => {
  const bytes = fs.readFileSync(file.source);
  const target = path.join(base, file.name);
  fs.writeFileSync(target, bytes, { flag: 'wx' });
  assert.equal(sha(fs.readFileSync(target)), sha(bytes));
  return { sourcePath: file.source.replaceAll('\\', '/'), archivePath: target.replaceAll('\\', '/'), sha256: sha(bytes), bytes: bytes.length };
});
const record = { increment: 'I395', date: '2026-11-13', requirements: requirementList, design: '§12.4 I395; §20.2 D09', scope: { platform: 'Windows', realFilesSqliteAdbk: true, memoryCredentialStore: true, realCli: false, realTauri: false, systemKeychain: false, releaseRebuilt: false, all77WholeRequirementStatusesUnchanged: true }, tests, regression, production, traceability, failures: { first: { passed: 1, failed: 3, cause: 'missing Unicode parents still rejected in Platform' }, second: { passed: 4, failed: 3, cause: 'Repository declaration still ASCII-only' }, interruptedCompilation: { exitCode: 101, intentionallyStopped: true, reason: 'remove newly unused import before final check', testCount: 0 } }, archiveList, goalComplete: false };
fs.writeFileSync(base + '.json', JSON.stringify(record, null, 2));
console.log(JSON.stringify({ tests, traceability, archives: archiveList.length, sourceFiles: production.sourceList.length }, null, 2));
