const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const base = 'doc/验证/2026-11-13-工作区刷新导航与启动失败退出';
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const artifact = suffix => read('.playwright-mcp/workspace-navigation-I393-' + suffix + '.json');
const sha = file => createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const finalSourceList = ['src/components/agent-dock-workspace.tsx', 'src/api.ts', 'src-tauri/src/commands/app.rs'];
const sourceList = finalSourceList.map(file => ({ path: file, sha256: sha(file) }));
const firstLaunch = artifact('final-first-launch');
const firstExit = artifact('final-first-exit');
const restartLaunch = artifact('final-restart-launch');
const restartExit = artifact('final-restart-exit');
const offline = artifact('final-offline');
for (const [launch, exit] of [[firstLaunch, firstExit], [restartLaunch, restartExit], [artifact('recovery-before-launch'), artifact('recovery-before-exit')], [artifact('recovery-final-launch'), artifact('recovery-final-exit')], [artifact('recovery-restart-launch'), artifact('recovery-restart-exit')]]) {
  assert.equal(launch.processId, exit.processId); assert.equal(exit.exitCode, 0);
  let running = false;
  try { process.kill(exit.processId, 0); running = true; } catch (error) { if (error.code !== 'ESRCH') throw error; }
  assert.equal(running, false);
}
assert.equal(firstLaunch.workspaceSha256, sourceList[0].sha256);
assert.equal(restartLaunch.workspaceSha256, sourceList[0].sha256);
assert.equal(sha(path.join(firstLaunch.root, 'Agent Dock.exe')), offline.nativeExecutableSha256);
assert.equal(sha('src-tauri/target/debug/tauri-app.exe'), offline.nativeExecutableSha256);
assert.equal(artifact('regression').cases.length, 14);
assert.equal(artifact('capacity').cases.length, 8);
assert.equal(artifact('final-desktop').cases.length, 10);
assert.equal(artifact('final-restart').cases.length, 2);
assert.equal(artifact('recovery-observed-exit').exitCode, null);
for (const suffix of ['regression', 'capacity', 'final-desktop', 'final-restart', 'recovery-before', 'recovery-final', 'recovery-restart']) {
  const record = artifact(suffix); assert(!record.failure); assert.deepEqual(record.errors, []);
}
const fileNameList = fs.readdirSync('.playwright-mcp').filter(name => name.includes('I393') && fs.statSync(path.join('.playwright-mcp', name)).isFile());
const dependencies = ['session-native-I392-verified-generated.json', 'workspace-refresh-I392.html', 'workspace-refresh-I392.jsx'];
fs.mkdirSync(base, { recursive: true });
const archiveList = [];
for (const name of [...fileNameList, ...dependencies].sort()) {
  const source = path.join('.playwright-mcp', name);
  const target = path.join(base, name);
  fs.copyFileSync(source, target);
  assert.equal(sha(target), sha(source));
  archiveList.push({ path: target.replaceAll('\\', '/'), bytes: fs.statSync(target).size, sha256: sha(target) });
}
const facts = {
  increment: 'I393', date: '2026-11-13', requirements: ['P14', 'R10', 'S5', 'S7'],
  scope: { platform: 'Windows', nativeWebView: 'WebView2', realTauri: true, nativeApiReplacement: false, transportDelay: 'Only delay delivering original actual Rust Response, preserving status/headers/body/error', nativeNavigationDatabaseSeeded: false, recoveryCandidateFixtureSeeded: true, account: false, managedCredentials: false, realLiveRouteTakeover: false, releaseBundleBuilt: false },
  productionChange: { sourceList, newDependencies: false, newIpcCommands: false, newMigration: false, commandReturn: 'app_prepare_close: RuntimeStatusView | null; null only for immutable synchronous initialization failure before any runtime exists', oldRuntimeFailureStillBlocksClose: true },
  before: { source: artifact('source-before'), navigation: artifact('before'), startupFailure: artifact('recovery-before') },
  browser: { ipcReplacement: true, regression: artifact('regression'), capacity: artifact('capacity'), accessibility: artifact('accessibility') },
  native: { firstLaunch, firstExit, restartLaunch, restartExit, desktop: artifact('final-desktop'), restart: artifact('final-restart'), offline, originalSourceAtI392: read('.playwright-mcp/session-native-I392-verified-generated.json') },
  recovery: { candidate: artifact('recovery-final-candidate'), finalLaunch: artifact('recovery-final-launch'), final: artifact('recovery-final'), finalExit: artifact('recovery-final-exit'), restartLaunch: artifact('recovery-restart-launch'), restart: artifact('recovery-restart'), restartExit: artifact('recovery-restart-exit'), adoptedMonitorExit: artifact('recovery-observed-exit'), adoptedMonitorExitVerified: false },
  rust: { earlierFullSuite: { ...artifact('rust'), passed: 1703, failed: 0, ignored: 39, seconds: 601.56, finalStartupFailureCommandChangeIncluded: false }, finalSource: { nativeBuild: artifact('final-build'), routingQueue: { passed: 20, failed: 0, seconds: 4.04 }, databaseRecovery: { passed: 2, failed: 0, seconds: 0.61 } }, historicalI378RootCauseProvenFixed: false },
  failuresPreserved: [
    'Vite startup timeouts and ignored fixture transform cache', 'locator used after closing page, project save selector mismatch',
    'provider_list wrong argument nesting; rerun with actual top-level query/cursor/limit',
    'final navigation harness observed old route idle DOM; now wait for target sessions form mount before pausing next refresh',
    'wrong recovery command name; actual backup_recovery_candidates',
    'first manually copied main database omitted WAL and candidate was correctly rejected; final candidate uses read-only VACUUM INTO after source process exit',
    'recovery restart launcher attempted database hash after launching; SQLite file lock; monitor adopted only exact fixture process, exitCode null was not counted as zero; later same database fresh tracked process exited zero',
    'inline source-audit command PowerShell quotation SyntaxError; moved to dedicated checked script',
  ],
  limitations: ['Not all 77 requirements completed', 'Existing item-level statuses retained', 'No actual account, natural keychain failure, other tools copy combinations, macOS/Linux, final release/portable package verification', 'Synthetic loopback upstream in original I392 CLI logs', 'No currently running real routing takeover/restore coverage added', 'Messages inbound cross-protocol initial streaming usage still undecided', 'I389 old combination run remains failed; only shared guard sub-scope has reproduced/fixed evidence', '39 ignored tests not counted as passed'],
  archiveList,
};
fs.writeFileSync(base + '.json', JSON.stringify(facts, null, 2) + '\n');
const narrative = `I393 工作区刷新导航与启动失败退出（2026-11-13）

验收入口：需求开发.md §9.2 P14/R10/S5/S7；技术设计：实现方案.md §22.13 I393。
本记录仅证明以下子范围，全部77项整项状态保持；不能用本轮结果宣称全部功能完成。

一、实现与安全边界
生产修改只有 src/components/agent-dock-workspace.tsx、src/api.ts、src-tauri/src/commands/app.rs。
工作区将后台只读刷新 isRefreshing 与操作 isOperationBusy 分开；普通控件仍按两者之和禁用，离开守卫仅在操作中拦截，未保存草稿须确认。侧栏、直接hash、浏览器历史和会话返回可在刷新中进行。原请求代次负责忽略旧响应/停止后续批次；不声称已取消已发出的后端任务。刷新结束不能清除同时在途的退出保护。
桌面关闭不再依赖 connected 是否已更新，始终先 app_prepare_close。初始化是在窗口创建前同步完成且状态不可变；仅上下文创建失败、从未创建运行时或启动路由恢复任务时，退出命令明确返回null。前端不伪造 RuntimeStatusView；存在上下文仍执行CLI检查、真实直连恢复和路由日志排空，任何错误保持窗口并走原重试/等待强退流程。主窗口验证仍在检查上下文之前。无新依赖、命令、迁移或外部工具/上游资格。

二、复现与组件回归
原始组件源码摘要可从归档 baseline 逆向仅还原导入路径后重现，已与 source-before.json 摘要相等；三个 .diff 为本轮修改边界。修正前导航/关闭阻断由 before.json 留证。
正式React工作区及路由/表单/shadcn/ui，显式替换IPC/关闭事件：最终regression共14条记录，覆盖首次/手动刷新中导航、hash/历史、会话返回、草稿取消/明确丢弃、表单提交中导航/关闭拒绝、保存失败同操作ID重试、退出恢复在途/失败重试/未连接关闭与null结果。无浏览器运行异常。
容量回归8条：主读取峰值4，额度及绑定各1；失败保留旧列表/设置/额度，逐项失败继续其余，initialize/primary/quota/binding阻塞卸载后停止后续请求。明/暗主题两组均在reduce motion下animationName=none、键盘Enter导航及live刷新提示通过。替身不作为真实后端业务成功证据。

三、最终真实Windows程序
最终 npm run build 通过（tsc+Vite，Vite13.68秒），嵌入资产 cargo build --manifest-path src-tauri/Cargo.toml --offline -j 1 --features tauri/custom-protocol 通过（2分42秒，28条既有Rust告警及1条链接输出告警）。前后段旧构建均单独归档，不把旧二进制冒充最终产物。
最终 workspace SHA256：${sourceList[0].sha256}
最终 exe SHA256：${offline.nativeExecutableSha256}
固定独立程序目录 dist-portable-smoke-I393-navigation-final-20261113；真实WebView2、Tauri IPC、config/config.db正式初始化，未植入会话/项目索引，未替换API。沿用I392隔离Codex0.162.1原生日志（上游为回环合成模型）；通过UI明确确认索引30事件及原收据。
global fetch仅延迟后端已经返回的真实Response交付，原状态码/Header/正文/错误完整保留，Tauri invoke与业务API未替换。10条桌面记录覆盖侧栏三页、hash/后退、会话详情关闭、草稿取消/丢弃、真实project_save已提交但原响应被暂停时保护导航/hash/关闭，释放后只生成1项目；背景刷新中先一次真实退出准备再关闭。
最终首次进程${firstLaunch.processId}及重启${restartLaunch.processId}均由启动器持有句柄确认exit0。重启2条记录证明原30事件/收据/1项目/用量/0Provider保持；首次 app_initialize 原200响应尚未交付、connected=false时仍先一次prepare_close再关闭。
退出后Node SQLite readOnly核对 integrity_check=ok、schema10、1会话30事件逐字段与API一致、1项目、原索引操作completed、2请求（普通输入12/缓存读8/输出6）、0Provider/凭据/待完成操作。四份原生日志摘要保持。截图记录刷新与提交的不同状态；所有源/二进制/脚本/日志/图像摘要见结构化归档。

四、真实初始化失败恢复与退出
另建隔离恢复目录，故意写入损坏主库。修正前真实程序关闭误入“退出前恢复失败”及30秒强退等待；经明确按钮退出0。这一轮手工只复制源main.db遗漏WAL，候选被正确拒绝，不算恢复验证。
最终候选由源进程已退出后的只读连接VACUUM INTO生成一致独立文件，源main摘要保持、候选完整性及schema10/30事件校验通过；这属于恢复测试夹具，不证明产品备份创建链路。真实UI确认恢复、保留原坏库，仍要求完整退出重启。prepare_close真实返回200/null，没有伪造运行状态，89ms正常关闭（单样例测量），进程exit0。新进程打开恢复主库、原项目/30事件保持，关闭返回真实非监听RuntimeStatusView后exit0。
重启启动器曾在启动后取主库摘要遇SQLite锁，改为启动前取摘要；接管精确路径的原进程后，监控exitCode为null，明确不计exit0。原结果独立保留为recovery-observed。随后同一恢复库完整启动、验证及持句柄退出0，未清库重植掩盖。

五、Rust验证的源码时点
本轮前段完整库：cargo test --manifest-path src-tauri/Cargo.toml --offline -j 1 --lib -- --nocapture，默认测试并发，1703通过/0失败/39忽略，601.56秒，原始214KB日志完整归档。RUSTFLAGS=-C codegen-units=256 -C debuginfo=0 -C opt-level=0，CARGO_INCREMENTAL=0，CARGO_BUILD_JOBS=1。
该完整轮先于后续app_prepare_close无运行时分支修正；不能称最终Rust源码全量已跑。最终源码生产构建及routing_queue 20项（4.04秒）、database_recovery 2项（0.61秒）通过；新增命令分支由真实损坏数据库桌面闭环直接验证。I378历史并发失败此次未复现，根因未证明修复，I390等旧失败轮不改判。

六、中间失败及未验范围
原始失败JSON/截图、源码快照、构建测试日志和脚本在同名目录归档。包括Vite启动与忽略目录缓存、旧页面定位、项目失败文案选择器、provider_list参数层次、恢复命令误名、只复制main遗漏WAL、哈希时机锁冲突/接管退出码未知、内联PowerShell引号，以及最终导航脚本在路由挂载前误判旧按钮空闲。最后一项只修正脚本等待目标会话表单挂载，在同一数据库继续，用原已完成索引收据；原失败保留，未修改生产逻辑或清库掩盖。
Context7 React Router查询两次fetch failed，本轮useBlocker边界依据已安装react-router7.18.4实现；真实IPC延迟依据已锁定Tauri2.12.3脚本。使用typeui-fundamentals及已有主题令牌，无新增颜色对或语义化CSS类。
真实账号/系统密钥链、真实运行中的路由接管退出、其他编辑器/会话/复制组合、macOS/Linux及最终release/便携发布未补验；39项忽略不计通过。S5/S7仅共享导航守卫修复，未更改搜索/复制内容。I389原组合失败不追记全通过；Messages入站跨协议流式初始用量等待决保持，全部77项整项状态保持。

七、复核方法
同名JSON保存最终事实、不同源码时点、失败索引及所有附件SHA256；原始证据不是仅引用临时目录。源码快照/.diff和完整全量Rust原始日志可直接审查。若需重放，把归档脚本/fixture放回.playwright-mcp，并使用当前正式源码、既有node/cargo依赖和I392隔离原生日志环境；启动目录需新建。capture/docs/归档脚本为一次性记录工具，不应在已有基线上盲目执行；验证与启动器的窗口和目录条件会拒绝不安全重放。无需真实账号。
需求编号、§9.2链接、差异/脚本语法/归档摘要的最终复核另见同名-核对.json。
`;
fs.writeFileSync(base + '.txt', narrative);
console.log(JSON.stringify({ archivedFiles: archiveList.length, archivedBytes: archiveList.reduce((sum, file) => sum + file.bytes, 0), sourceList, finalExeSha256: offline.nativeExecutableSha256 }));
