const fs = require('node:fs');
const assert = require('node:assert/strict');
const base = '2026-11-13-Windows正式release与便携恢复';
const evidenceLink = `[Windows正式release与便携恢复](验证/${base}.txt)`;
const descriptions = {
  P1: '真实Windows release表单新增/详情/编辑及原ID保留、项目快照引用拒删、取消保留和解除引用后二次确认删除通过；当前生效项/真实凭据/上游及跨平台未补验',
  P5: '真实Windows release按域名搜索、WebView下载JSON与后端逐字段相同、文件选择器重复导入跳过2项且新增0通过；本轮未补验排序/大数据分页或含真实凭据导出',
  P8: '真实Windows release通过“立即备份”创建的数据库恢复点，在独立坏库经候选校验和UI确认发布，完整重启后业务保持；退出后只读确认原坏库隔离哈希及源候选哈希保持、意图清理。样例无凭据，不替代工具首次写入/加密恢复验收',
  P14: '真实Windows release显示Provider编辑差异，设置草稿关闭取消保留、确认丢弃；完整重启保持已保存23795而非草稿23796。未补验工具切换差异或其他编辑器',
  R10: '真实Windows release四个进程均先调用退出准备后exit0；初始化坏库恢复窗口返回null，正常上下文返回真实运行状态。无活动原生路由接管，不能替代恢复直连及重新接管整体验收',
  U1: '真实Windows release从正式初始化空库确认索引I392三种固定版本CLI原生日志，60事件、原收据及6请求/普通输入30/缓存读16/输出18经正常重启和产品恢复点重启保持；回环合成上游不代表真实账号或其他版本/平台',
  S1: '真实Windows release明确确认索引Claude Code2.1.220/Codex0.162.1/GeminiCLI0.64.0的I392原生日志，最终9/30/21事件；Gemini收据23次变更与最终21事件分开核对，原收据保留。真实账号/故障组合/其他平台未补验',
  T1: '当前源码正式Windows release及PE AMD64便携包已构建，真实WebView2/IPC/SQLite、正常/坏库恢复重启及四进程exit0通过；3轮固定缓存实测通过，首恢复轮缓存审计竞态失败保留。程序未签名，需WebView2，macOS/Linux/安装器仍未完成或未验证',
  T5: '当前Windows便携发布目录保持空config且从未启动，独立同哈希release完成真实运行/重启/恢复；发布清单摘要保持、重复打包拒绝。不是跨设备云盘/凭据及三平台验收',
  T13: '真实Windows release手动创建数据库恢复点，独立候选校验及坏库恢复后重启/离线一致性通过；本轮未补验自动调度、空间展示或含凭据备份恢复',
  T15: '真实Windows release保存端口23795和manual备份策略，正常重启及产品恢复点重启持久一致，草稿23796确认丢弃；本轮未补验固定目录打开或其他策略调度',
};
const requirements = Object.keys(descriptions);
const acceptanceFile = 'doc/验收记录.md';
const existingAcceptance = fs.readFileSync(acceptanceFile, 'utf8');
assert(!existingAcceptance.includes('## I394 '));
const increment = `## I394 Windows正式release与便携恢复（2026-11-13）

- 关联${requirements.join('/')}；设计§4.4 I394、§13.2/13.3、§22.13。本轮无生产代码、依赖、迁移或工具资格变更，补齐包含I393等修复的正式Windows release与可启动便携交付。执行仓库原release配置（LTO/opt-level3等），前端类型及Vite19.14秒通过，Rust正式编译17分11秒通过，29条既有告警；构建前后654份已列源码/脚本/迁移/配置摘要一致，不声称覆盖未列静态资源。
- 新产物为 dist-portable-windows-0.1.0-20261113-I394，程序SHA256为 4811144430cfdefb39a9af217f3a25579553cb57f6f641c3418c232660860ba0，30191104字节/PE AMD64，替代本轮以前最新I356包；历史目录与记录保留。发布目录从未启动、config为空；独立运行和恢复目录使用同一程序。真实npm→PowerShell打包及重复目标拒绝、9项打包边界回归通过；未签名，运行需要WebView2，未生成安装器。
- 已完成且已验证（Windows限定子范围）：真实WebView2/IPC/正式初始化空SQLite，无API替换/响应延迟/索引植入，主流程16条、正常重启3条、坏库恢复3条、恢复后重启2条，共24条记录通过；主流程经历脚本修正后沿同库续行，非首轮一次全通过。覆盖设置、无认证Provider增改查删及项目引用拒删、真实下载/文件选择器重复导入、三工具明确索引与原收据、手动备份及草稿关闭确认。项目快照建立与解除引用用正常IPC，不声称项目切换/原生投影通过。
- Claude Code2.1.220/Codex0.162.1/GeminiCLI0.64.0日志沿用I392真实CLI连接回环合成上游的记录；最终9/30/21共60事件、6请求/普通输入30/缓存读16/输出18。实际产品创建的708608字节恢复点在隔离坏库通过独立候选/UI确认发布，正常重启和恢复后重启逐字段一致；两轮退出后只读integrity=ok/schema10、原索引收据、消息原始行摘要及四来源哈希保持，0凭据/待完成操作。源备份和候选哈希保持、损坏原库按操作UUID隔离且哈希相同、恢复意图清理通过。
- 四个真实进程85060/9988/64552/48288均取得exit0；正常与恢复后上下文真实退出准备，首次坏库恢复上下文返回null。首次/正常重启/恢复后重启3份缓存进程审计通过；首恢复轮因并行关闭导致审计失败单列，未追记通过。无运行中原生路由，不能替代R10整体验收。
- 中间失败保留：Provider保存后详情路由预期、Gemini收据23次变更与最终21事件混淆、CDP误连下载页面、短恢复窗口缓存审计竞态、离线脚本漏查UUID隔离子目录。原失败JSON/截图/日志归档，按实际产品合同修正测试并保留同库；未修改产品校验或清库。I378历史间歇失败根因和Messages跨协议流式初始用量待决保持。
- 已完成但未验证/未完成/待决：真实账号/密钥链/含秘密导出及加密恢复、全部工具/故障/协议组合、活动CLI和真实路由接管退出、macOS/Linux、签名/安装器及跨设备云盘/路径/凭据恢复。所有77项整项状态保持，本轮只补上述子范围。证据：${evidenceLink}、[结构化事实与归档摘要](验证/${base}.json)、[最终核对](验证/${base}-核对.json)。

`;
fs.writeFileSync(acceptanceFile, existingAcceptance.replace('# Agent Dock 逐项交付记录\r\n\r\n', '# Agent Dock 逐项交付记录\r\n\r\n' + increment).replace(/^# Agent Dock 逐项交付记录\n\n(?!## I394 )/, '# Agent Dock 逐项交付记录\n\n' + increment));
assert(fs.readFileSync(acceptanceFile, 'utf8').includes('## I394 '));

const designFile = 'doc/实现方案.md';
const design = fs.readFileSync(designFile, 'utf8');
assert(!design.includes('I394 Windows正式release'));
const designEntry = `I394 Windows正式release与便携恢复验收补充（2026-11-13，验证后归档）：本轮无生产实现变更，沿用I353/I356打包、固定缓存和坏库恢复合同。正式构建须使用仓库release配置，不以降低优化的调试程序冒充release；记录已列源码/配置摘要及二进制摘要，清洁发布目录保持空config不启动，独立同哈希目录执行实际桌面验证。新增业务校验使用正常UI/IPC，不植入主库/会话索引或替换API；真实文件下载与选择器导入和后端逐字段核对，项目引用测试不等于原生投影。数据库恢复应优先使用本次产品实际创建的恢复点，源程序正常退出后复制到独立目录并明确破坏该目录主库，经独立候选校验及确认发布后必须完整重启；退出后只读核对业务、原索引收据、源候选哈希、操作UUID子目录中的原坏库以及意图终态。索引收据变更数与最终事件基数分别记录。每次关闭须记录原进程退出码；缓存审计先于短窗口关闭执行，失败保留。无活动路由、无真实凭据样例及回环合成上游不得扩大外部资格或通过整项验收。

局部结果：正式release构建通过（Rust17分11秒，前端Vite19.14秒，29条既有告警），654份已列文件构建前后/最终摘要相同；24条累积桌面记录、9项打包测试、四次exit0和3轮实际缓存审计通过，首恢复轮缓存审计失败保留。正常与真实产品恢复点重启均保持60会话事件/6请求等业务，退出后只读完整性、源候选及隔离原库哈希通过。当前清洁发布目录为 dist-portable-windows-0.1.0-20261113-I394，未签名/需WebView2；I356作为历史产物保留。只补Windows限定证据，macOS/Linux、云盘跨设备、真实路由接管和凭据组合及77项整项状态保持。详见${evidenceLink}。

`;
assert(design.includes('## 5. SQLite 数据库设计'));
fs.writeFileSync(designFile, design.replace('## 5. SQLite 数据库设计', designEntry + '## 5. SQLite 数据库设计'));

const requirementFile = 'doc/需求开发.md';
const specification = fs.readFileSync(requirementFile, 'utf8');
const mappingStart = specification.indexOf('### 9.2 逐项验收映射');
const mappingEnd = specification.indexOf('### 9.3 验证记录', mappingStart);
assert(mappingStart >= 0 && mappingEnd > mappingStart);
let mapping = specification.slice(mappingStart, mappingEnd);
for (const [requirement, description] of Object.entries(descriptions)) {
  const expression = new RegExp(`^\\| ${requirement} \\|[^\\r\\n]+`, 'm');
  const row = mapping.match(expression)?.[0]; assert(row, requirement);
  const columns = row.split('|'); assert.equal(columns.length, 6);
  columns[3] += '；§4.4 I394 ';
  columns[4] += ` I394：${description}，整项状态保持。见${evidenceLink}。 `;
  mapping = mapping.replace(row, columns.join('|'));
}
fs.writeFileSync(requirementFile, specification.slice(0, mappingStart) + mapping + specification.slice(mappingEnd));

const readmeFile = 'README.md';
const readme = fs.readFileSync(readmeFile, 'utf8');
const oldRelease = 'I356 release 便携包已验证实际路径、重启与正常退出，替代未包含该修复的 I354 包。';
assert(readme.includes(oldRelease));
fs.writeFileSync(readmeFile, readme.replace(oldRelease, `当前 Windows 正式 release 便携目录为 [dist-portable-windows-0.1.0-20261113-I394](dist-portable-windows-0.1.0-20261113-I394/)，可运行其中的 Agent Dock.exe（未签名，需 WebView2）。发布目录保持空 config；独立同哈希程序已验证实际缓存路径、Provider 管理、文件导入导出、原生日志索引、产品恢复点恢复、重启及正常退出，范围见[交付证据](doc/验证/${base}.txt)。该目录替代旧 I356 发布包，历史产物保留。`));
console.log(JSON.stringify({ increment: 'I394', mappedRequirements: requirements, count: requirements.length }));
