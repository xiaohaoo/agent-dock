import { BarChart3, Bot, Cloud, Database, FileSearch, FileText, FolderKanban, GitBranch, LayoutDashboard, MessageSquare, Puzzle, Server, Settings, Terminal } from "lucide-react";
import type { ToolId } from "./api";
import type { Location, NavigationType } from "react-router-dom";

export type PageKey = "overview" | "providers" | "providerDirect" | "providerProbe" | "providerQuota" | "tools" | "cli" | "mcp" | "mcpImport" | "mcpSync" | "prompts" | "promptSync" | "promptSource" | "promptImport" | "hermesMemory" | "skills" | "skillSync" | "projects" | "routing" | "routingRecovery" | "sessions" | "usage" | "sync" | "snapshotPreview" | "snapshotExport" | "snapshotImport" | "snapshotPull" | "syncRun" | "snapshotUpload" | "syncArchives" | "syncIncoming" | "settings";

export const pagePathMap: Record<PageKey, string> = {
  overview: "/overview",
  providers: "/providers",
  providerDirect: "/providers/switch",
  providerProbe: "/providers/check",
  providerQuota: "/providers/quota",
  tools: "/tools",
  cli: "/cli",
  mcp: "/mcp",
  mcpImport: "/mcp/import",
  mcpSync: "/mcp/sync",
  prompts: "/prompts",
  promptSync: "/prompts/sync",
  promptSource: "/prompts/source",
  promptImport: "/prompts/import",
  hermesMemory: "/prompts/hermes",
  skills: "/skills",
  skillSync: "/skills/sync",
  projects: "/projects",
  routing: "/routing",
  routingRecovery: "/routing/recovery",
  sessions: "/sessions",
  usage: "/usage",
  sync: "/sync",
  snapshotPreview: "/sync/preview",
  snapshotExport: "/sync/export",
  snapshotImport: "/sync/import",
  snapshotPull: "/sync/pull",
  syncRun: "/sync/run",
  snapshotUpload: "/sync/upload",
  syncArchives: "/sync/archives",
  syncIncoming: "/sync/incoming",
  settings: "/settings",
};
export const routingAggregationPath = `${pagePathMap.routing}/aggregation`;

export const sessionDetailPath = (sessionID: string) => `${pagePathMap.sessions}/${encodeURIComponent(sessionID)}`;
export const usageRequestPath = (attemptID: string) => "/usage/requests/" + encodeURIComponent(attemptID);
export const sessionIndexPath = "/sessions/index";
export const sessionDeletePath = "/sessions/delete";
export const pricingEditorPath = "/usage/pricing";
export const pricingImportPath = "/usage/pricing/import";
export function sessionDeleteSelectionPath(sessionIDList: string[]) { const query = new URLSearchParams({ scope: "indexed_sessions" }); for (const id of sessionIDList) query.append("sessionId", id); return sessionDeletePath + "?" + query; }
export function sessionIndexSourcePath(filePath: string, toolID: ToolId) { return sessionIndexPath + "?" + new URLSearchParams({ filePath, toolId: toolID }); }
export const providerCreatePath = `${pagePathMap.providers}/new`;
export const cliTaskPath = (operationID: string) => `${pagePathMap.cli}/tasks/${encodeURIComponent(operationID)}`;
export const cliBatchPath = `${pagePathMap.cli}/batches`;
export const providerDetailPath = (providerID: string) => `${pagePathMap.providers}/${encodeURIComponent(providerID)}`;
export const providerEditPath = (providerID: string) => `${providerDetailPath(providerID)}/edit`;
export const mcpCreatePath = `${pagePathMap.mcp}/new`;
export const mcpEditPath = (mcpID: string) => `${pagePathMap.mcp}/${encodeURIComponent(mcpID)}/edit`;
export const promptCreatePath = `${pagePathMap.prompts}/new`;
export const promptEditPath = (promptID: string) => `${pagePathMap.prompts}/${encodeURIComponent(promptID)}/edit`;
export const skillBindingCreatePath = (skillID: string) => `${pagePathMap.skills}/${encodeURIComponent(skillID)}/bindings/new`;
export const skillZipInstallPath = `${pagePathMap.skills}/install/zip`;
export const skillGithubInstallPath = `${pagePathMap.skills}/install/github`;
export const skillSourceInstallPath = `${pagePathMap.skills}/install/source`;
export const skillUpdatePath = pagePathMap.skills + "/updates";
export function skillBindingEditPath(skillID: string, toolID: ToolId, targetPath: string) {
  const query = new URLSearchParams({ toolId: toolID, targetPath });
  return `${pagePathMap.skills}/${encodeURIComponent(skillID)}/bindings/edit?${query}`;
}
export const projectCreatePath = `${pagePathMap.projects}/new`;
export const projectEditPath = (projectID: string) => `${pagePathMap.projects}/${encodeURIComponent(projectID)}/edit`;

/** 只有原位登记操作 ID 可以保留正在提交的页面；其他导航必须经过草稿守卫。 */
export function isOperationReceiptNavigation(currentLocation: Location, nextLocation: Location, historyAction: NavigationType) {
  const state: unknown = nextLocation.state;
  if (currentLocation.pathname === pricingImportPath && nextLocation.pathname === pricingImportPath && historyAction === "REPLACE" && nextLocation.hash === currentLocation.hash && typeof state === "object" && state !== null && "navigationIntent" in state && state.navigationIntent === "record-operation") {
    const previous = new URLSearchParams(currentLocation.search); const next = new URLSearchParams(nextLocation.search);
    const field = previous.has("previewId") ? "operationId" : "previewId";
    if (previous.has("operationId") || previous.has(field) || next.getAll(field).length !== 1 || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(next.get(field) ?? "")) return false;
    next.delete(field); return previous.toString() === next.toString();
  }
  if (currentLocation.pathname === sessionDeletePath && nextLocation.pathname === sessionDeletePath && historyAction === "REPLACE" && nextLocation.hash === currentLocation.hash && typeof state === "object" && state !== null && "navigationIntent" in state && state.navigationIntent === "record-operation") {
    const previous = new URLSearchParams(currentLocation.search); const next = new URLSearchParams(nextLocation.search);
    if (previous.has("operationId") || previous.has("scopeSha256") || next.getAll("operationId").length !== 1 || next.getAll("scopeSha256").length !== 1 || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(next.get("operationId") ?? "") || !/^[0-9a-f]{64}$/.test(next.get("scopeSha256") ?? "")) return false;
    next.delete("operationId"); next.delete("scopeSha256"); return previous.toString() === next.toString();
  }
  if (historyAction !== "REPLACE" || ![pagePathMap.providerQuota, pagePathMap.providerProbe, pagePathMap.skillSync, pagePathMap.providerDirect, pagePathMap.routingRecovery, pagePathMap.mcpSync, pagePathMap.promptSync, pagePathMap.promptSource, pagePathMap.promptImport, skillZipInstallPath, skillGithubInstallPath, skillUpdatePath, cliBatchPath, sessionIndexPath, pricingEditorPath].includes(currentLocation.pathname) || nextLocation.pathname !== currentLocation.pathname || nextLocation.hash !== currentLocation.hash || typeof state !== "object" || state === null || !("navigationIntent" in state) || state.navigationIntent !== "record-operation") return false;
  if ([skillUpdatePath, cliBatchPath, pricingEditorPath].includes(currentLocation.pathname)) {
    const previous = new URLSearchParams(currentLocation.search);
    const next = new URLSearchParams(nextLocation.search);
    if (previous.has("operationId") || next.getAll("operationId").length !== 1 || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(next.get("operationId") ?? "")) return false;
  }
  const currentQuery = new URLSearchParams(currentLocation.search);
  const nextQuery = new URLSearchParams(nextLocation.search);
  currentQuery.delete("operationId");
  nextQuery.delete("operationId");
  if ([skillZipInstallPath, skillGithubInstallPath].includes(currentLocation.pathname)) {
    // 仅首次登记本页安装身份可绕过草稿守卫，不能借收据导航替换已登记的任务。
    const uuidV4 = /^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i;
    const previous = new URLSearchParams(currentLocation.search);
    const next = new URLSearchParams(nextLocation.search);
    if (previous.has("operationId") || previous.has("skillId") || next.getAll("operationId").length !== 1 || next.getAll("skillId").length !== 1 || !uuidV4.test(next.get("operationId") ?? "") || !uuidV4.test(next.get("skillId") ?? "")) return false;
    nextQuery.delete("skillId");
    if (currentLocation.pathname === skillGithubInstallPath) {
      // GitHub 页面允许在提交前编辑仓库内 Skill 目录；目录值随操作地址更新，不改变已登记的操作身份。
      currentQuery.delete("repositoryPath");
      nextQuery.delete("repositoryPath");
      currentQuery.delete("expectedTreeSha");
      nextQuery.delete("expectedTreeSha");
    }
  }
  return currentQuery.toString() === nextQuery.toString();
}

export function providerDirectPath(toolID?: ToolId, providerID?: string) {
  const query = new URLSearchParams();
  if (toolID) query.set("toolId", toolID);
  if (providerID) query.set("providerId", providerID);
  return `${pagePathMap.providerDirect}${query.size ? `?${query}` : ""}`;
}

export const navigation = [
  { key: "overview" as const, label: "总览", icon: LayoutDashboard },
  { key: "providers" as const, label: "Providers", icon: Database },
  { key: "tools" as const, label: "工具配置", icon: Bot },
  { key: "mcp" as const, label: "MCP", icon: Server },
  { key: "mcpImport" as const, label: "原生 MCP 导入", icon: FileSearch },
  { key: "mcpSync" as const, label: "MCP 工具同步", icon: Server },
  { key: "prompts" as const, label: "Prompt", icon: FileText },
  { key: "promptSync" as const, label: "Prompt 工具同步", icon: FileText },
  { key: "promptImport" as const, label: "原生 Prompt 导入", icon: FileSearch },
  { key: "promptSource" as const, label: "Prompt 来源审查", icon: FileSearch },
  { key: "hermesMemory" as const, label: "Hermes 记忆", icon: FileText },
  { key: "skills" as const, label: "Skills", icon: Puzzle },
  { key: "skillSync" as const, label: "Skills 工具同步", icon: Puzzle },
  { key: "projects" as const, label: "项目", icon: FolderKanban },
  { key: "routing" as const, label: "本地路由", icon: GitBranch },
  { key: "sessions" as const, label: "会话", icon: MessageSquare },
  { key: "routingRecovery" as const, label: "路由恢复", icon: FileSearch },
  { key: "usage" as const, label: "用量", icon: BarChart3 },
  { key: "sync" as const, label: "云同步", icon: Cloud },
  { key: "snapshotPreview" as const, label: "快照预览", icon: FileSearch },
  { key: "snapshotExport" as const, label: "完整导出", icon: Database },
  { key: "snapshotImport" as const, label: "完整导入", icon: FileSearch },
  { key: "snapshotPull" as const, label: "云端拉取", icon: Cloud },
  { key: "syncRun" as const, label: "双向同步", icon: Cloud },
  { key: "snapshotUpload" as const, label: "快照上传", icon: Cloud },
  { key: "syncArchives" as const, label: "同步归档", icon: Database },
  { key: "syncIncoming" as const, label: "导入暂存", icon: Database },
  { key: "cli" as const, label: "CLI 管理", icon: Terminal },
  { key: "settings" as const, label: "设置", icon: Settings },
];

/**
 * 侧栏只展示稳定的一级工作区，导入、同步、编辑和恢复页面仍通过各业务页进入。
 * 这样可以减少同一层级的选择数量，同时保留所有深链接路由。
 */
const navigationByKey = Object.fromEntries(navigation.map((item) => [item.key, item])) as Record<PageKey, typeof navigation[number]>;
export const sidebarNavigation = [
  { label: "工作区", itemList: [navigationByKey.overview, navigationByKey.providers, navigationByKey.tools] },
  { label: "资源", itemList: [navigationByKey.mcp, navigationByKey.prompts, navigationByKey.skills, navigationByKey.projects] },
  { label: "运行", itemList: [navigationByKey.routing, navigationByKey.sessions, navigationByKey.usage] },
  { label: "系统", itemList: [navigationByKey.sync, navigationByKey.cli, navigationByKey.settings] },
] as const;

const sidebarPageKeyMap: Partial<Record<PageKey, PageKey>> = {
  providerDirect: "providers",
  providerProbe: "providers",
  providerQuota: "providers",
  mcpImport: "mcp",
  mcpSync: "mcp",
  promptSync: "prompts",
  promptSource: "prompts",
  promptImport: "prompts",
  hermesMemory: "prompts",
  skillSync: "skills",
  routingRecovery: "routing",
  snapshotPreview: "sync",
  snapshotExport: "sync",
  snapshotImport: "sync",
  snapshotPull: "sync",
  syncRun: "sync",
  snapshotUpload: "sync",
  syncArchives: "sync",
  syncIncoming: "sync",
};

export function sidebarPageKey(page: PageKey): PageKey {
  return sidebarPageKeyMap[page] ?? page;
}
