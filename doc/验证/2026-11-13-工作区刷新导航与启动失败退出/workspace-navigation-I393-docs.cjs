const fs = require('node:fs');
const assert = require('node:assert/strict');
const designPath = 'doc/实现方案.md';
let design = fs.readFileSync(designPath, 'utf8');
const oldContract = '不因 connected 尚未更新而直接销毁窗口。刷新按钮';
const newContract = '不因 connected 尚未更新而直接销毁窗口。app_prepare_close 的结果为 RuntimeStatusView 或 null：上下文在窗口创建前同步初始化且不可变，仅上下文初始化失败、从未创建运行时或启动恢复任务时返回 null，前端不据此伪造运行状态；已存在上下文时仍执行原 CLI 退出检查和路由恢复，任何失败继续阻止关闭。数据库恢复发布后仍使用失败上下文，必须正常退出并由新进程加载恢复库。刷新按钮';
assert(design.includes(oldContract));
design = design.replace(oldContract, newContract);
fs.writeFileSync(designPath, design);

const path = 'doc/需求开发.md';
const requirement = fs.readFileSync(path, 'utf8');
const sectionStart = requirement.indexOf('### 9.2 逐项验收映射');
const sectionEnd = requirement.indexOf('### 9.3 验证记录', sectionStart);
assert(sectionStart > 0 && sectionEnd > sectionStart);
const additions = {
  P14: 'I393：工作区将只读刷新与操作状态分开，刷新中侧栏/hash/历史可导航，草稿取消/明确丢弃及真实提交保护保留。最终正式Windows程序和显式IPC组件分别验证；无新增配置差异或其他编辑器覆盖，整项状态保持。',
  R10: 'I393：首次刷新尚未连接或刷新中关闭均先执行真实退出恢复；后端仅在同步初始化失败、从未创建运行时时明确返回null，数据库恢复后正常退出并重启加载原项目/会话。最终Windows进程均exit0；真实运行中路由接管/恢复仍沿用既有资格，未以无路由样例替代，整项状态保持。',
  S5: 'I393：定位全局刷新误用提交忙碌状态导致离开被阻断，修复后真实Codex30事件详情可在刷新中返回，侧栏/hash/历史通过。大纲与搜索内容未改，I389历史失败仅此守卫子范围获替代证据，其他根因和整项状态保持。',
  S7: 'I393：修复共享工作区刷新守卫误挡导航，保留草稿与提交保护；真实会话返回和导航通过。未改复制正文/剪贴板能力，未补验其他工具轮次，I389历史组合轮不追记全通过，整项状态保持。',
};
let mapping = requirement.slice(sectionStart, sectionEnd);
for (const [id, note] of Object.entries(additions)) {
  const expression = new RegExp('^\\| ' + id + ' \\|.*$', 'm');
  const match = mapping.match(expression);
  assert(match && !match[0].includes('I393'));
  const columns = match[0].split('|');
  columns[3] = columns[3].trimEnd() + '；§22.13 I393 ';
  const updated = columns.join('|').replace(/\s*\|\s*$/, ' ' + note + '见[工作区刷新导航与启动失败退出](验证/2026-11-13-工作区刷新导航与启动失败退出.txt)。 |');
  mapping = mapping.replace(match[0], updated);
}
fs.writeFileSync(path, requirement.slice(0, sectionStart) + mapping + requirement.slice(sectionEnd));

const deliveryPath = 'doc/验收记录.md';
const delivery = fs.readFileSync(deliveryPath, 'utf8');
assert(!delivery.includes('## I393 '));
const entry = `## I393 工作区刷新导航与启动失败退出（2026-11-13）

- 关联P14/R10/S5/S7；设计§22.13。复现并修复全局只读刷新误用提交忙碌状态，侧栏/hash/历史/会话返回可在刷新中进行，草稿确认与提交保护保持；刷新结束不再清除在途退出保护。桌面首次刷新未连接仍须先调用退出准备，后端仅在同步初始化失败且从未创建运行时时返回null，不伪造路由恢复结果。三处生产修改，无新依赖/IPC/迁移或工具资格。
- 最终前端类型/构建及嵌入资产Windows debug构建通过（原生2分42秒，28条既有Rust告警及1条链接输出告警）；显式IPC组件14条记录、容量8条、明暗主题/减少动画/键盘2组通过。真实WebView2/IPC/正式初始化SQLite的10条导航/提交/退出记录和2条重启/首次刷新关闭记录通过，未替换业务API，仅暂停Rust已返回原响应的交付。
- 最终进程首次、重启均exit0；退出后只读核对完整性ok、schema10、1会话30事件、1项目、原索引收据及2请求用量保持，0Provider/凭据/待完成操作，四份原生日志摘要保持。真实损坏库另复现修正前误入30秒等待；修正后有效候选经确认恢复、89ms正常关闭，新进程保留项目/30事件并返回真实运行状态后exit0。
- 全量库默认并发回归1703通过/0失败/39忽略（601.56秒）发生在后续启动失败退出分支修正之前；最终Rust源码另经生产构建及路由退出/恢复22项通过（20+2），未将先前全量结果冒充最终源码全量。I378并发失败本轮未复现但根因未证明修复，I390等历史失败轮保留。
- 中间失败保留：Vite启动/缓存、定位与请求参数、最终导航挂载竞态、恢复命令名、直接复制主库遗漏WAL导致候选拒绝、启动后哈希遇SQLite锁、接管监控进程exitCode为null、内联脚本引号。修正测试脚本并沿同库继续，不清库掩盖；新完整候选来自源进程退出后的只读一致快照，接管监控一轮不计exit0，随后同恢复库另完整启动/退出取得0。
- 未完成或未验证：本轮真实日志来源沿用I392的Codex0.162.1回环合成模型记录，真实账号/密钥链、运行中的真实路由接管退出、其他编辑器/会话/复制组合、macOS/Linux及最终release/便携交付未补验。I389仅共享守卫子范围获复现与修复证据，原组合轮不改判；Messages跨协议流式初始用量待决和全部77项整项状态保持。详见[文字证据](验证/2026-11-13-工作区刷新导航与启动失败退出.txt)、[结构化事实及归档摘要](验证/2026-11-13-工作区刷新导航与启动失败退出.json)。

`;
fs.writeFileSync(deliveryPath, delivery.replace(/^(# Agent Dock 逐项交付记录\r?\n)\r?\n/, '$1\n' + entry));
console.log('I393 design, delivery, and four existing acceptance mappings updated without changing requirement definitions');
