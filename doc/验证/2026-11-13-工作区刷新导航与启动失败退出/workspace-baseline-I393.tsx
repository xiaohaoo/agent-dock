import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import type { ChangeEvent } from "react";
import { Navigate, RouterProvider, useBlocker, useLocation, useNavigate, useNavigationType, useParams } from "react-router-dom";
import { Check, CircleAlert, RefreshCw, X } from "lucide-react";
import { api, errorMessage } from "/src/api";
import type { CliExecutable, CliPage, DatabaseRecoveryCandidate, DeepLinkPreview, Mcp, McpExport, OperationStatusResponse, PathsView, Project, ProjectExport, ProjectPendingApplyView, Prompt, PromptExport, Provider, ProviderExport, ProviderPreset, QuotaView, RoutingConfig, RuntimeStatusView, Session, SessionFileView, SessionQuery, SettingsView, Skill, SkillRemoteSearchResult, SkillScanResult, SnapshotImportResult, SnapshotResolution, ToolBinding, ToolConfigPreviewView, ToolConfigReadView, ToolDetection, ToolId, ToolMode, ToolPendingOperationView, UsageDataSource, UsageSummary, UsageTrendPoint, UsageQuery, WslDiscoveryView, WslPathPreviewView } from "/src/api";
import { Button } from "/src/components/ui/button";
import { Checkbox } from "/src/components/ui/checkbox";
import { Input } from "/src/components/ui/input";
import { Label } from "/src/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "/src/components/ui/select";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "/src/components/ui/dialog";
import { Badge } from "/src/components/ui/badge";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "/src/components/ui/table";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "/src/components/ui/card";
import { Alert, AlertDescription, AlertTitle } from "/src/components/ui/alert";
import type { SessionListReadState } from "/src/components/sessions-page";
const PricingEditor = lazy(() => import("/src/components/pricing-editor").then(module => ({ default: module.PricingEditor })));
import { formatUTC } from "/src/lib/time";
import { downloadBlob } from "/src/lib/download";
import { createWorkspaceHashRouter } from "/src/lib/hash-router";
const SessionViewer = lazy(() => import("/src/components/session-viewer").then((module) => ({ default: module.SessionViewer })));
const SessionsPage = lazy(() => import("/src/components/sessions-page").then((module) => ({ default: module.SessionsPage })));
const OverviewPage = lazy(() => import("/src/components/overview-page").then((module) => ({ default: module.OverviewPage })));
const ProvidersPage = lazy(() => import("/src/components/providers-page").then((module) => ({ default: module.ProvidersPage })));
const ProviderRecordPage = lazy(() => import("/src/components/provider-record-page").then((module) => ({ default: module.ProviderRecordPage })));
const ProviderQuotaPage = lazy(() => import("/src/components/provider-quota-page").then((module) => ({ default: module.ProviderQuotaPage })));
const ProviderProbePage = lazy(() => import("/src/components/provider-probe-page").then((module) => ({ default: module.ProviderProbePage })));
const ProviderDirectPage = lazy(() => import("/src/components/provider-direct-page").then((module) => ({ default: module.ProviderDirectPage })));
const ToolsPage = lazy(() => import("/src/components/tools-page").then((module) => ({ default: module.ToolsPage })));
const CliPageView = lazy(() => import("/src/components/cli-page").then((module) => ({ default: module.CliPageView })));
const CliTaskPage = lazy(() => import("/src/components/cli-task-page").then((module) => ({ default: module.CliTaskPage })));
const CliBatchPage = lazy(() => import("/src/components/cli-batch-page").then((module) => ({ default: module.CliBatchPage })));
const McpEditorPage = lazy(() => import("/src/components/mcp-editor-page").then((module) => ({ default: module.McpEditorPage })));
const McpPage = lazy(() => import("/src/components/mcp-page").then((module) => ({ default: module.McpPage })));
const SkillToolSyncPage = lazy(() => import("/src/components/skill-tool-sync-page").then((module) => ({ default: module.SkillToolSyncPage })));
const McpToolSyncPage = lazy(() => import("/src/components/mcp-tool-sync-page").then((module) => ({ default: module.McpToolSyncPage })));
const McpNativeImportPage = lazy(() => import("/src/components/mcp-native-import-page").then((module) => ({ default: module.McpNativeImportPage })));
const PromptNativeImportPage = lazy(() => import("/src/components/prompt-native-import-page").then((module) => ({ default: module.PromptNativeImportPage })));
const PromptSourcePage = lazy(() => import("/src/components/prompt-source-page").then((module) => ({ default: module.PromptSourcePage })));
const PromptToolSyncPage = lazy(() => import("/src/components/prompt-tool-sync-page").then((module) => ({ default: module.PromptToolSyncPage })));
const HermesMemoryPage = lazy(() => import("/src/components/hermes-memory-page").then((module) => ({ default: module.HermesMemoryPage })));
const PromptEditorPage = lazy(() => import("/src/components/prompt-editor-page").then((module) => ({ default: module.PromptEditorPage })));
const PromptsPage = lazy(() => import("/src/components/prompts-page").then((module) => ({ default: module.PromptsPage })));
const SkillBindingEditorPage = lazy(() => import("/src/components/skill-binding-editor-page").then((module) => ({ default: module.SkillBindingEditorPage })));
const SkillUpdatePanel = lazy(() => import("/src/components/skill-update-panel").then(module => ({ default: module.SkillUpdatePanel })));
const SkillUpdateHistory = lazy(() => import("/src/components/skill-update-history").then(module => ({ default: module.SkillUpdateHistory })));
const SkillsPage = lazy(() => import("/src/components/skills-page").then((module) => ({ default: module.SkillsPage })));
const ProjectsPage = lazy(() => import("/src/components/projects-page").then((module) => ({ default: module.ProjectsPage })));
const ProjectEditorPage = lazy(() => import("/src/components/project-editor-page").then((module) => ({ default: module.ProjectEditorPage })));
const UsagePage = lazy(() => import("/src/components/usage-page").then((module) => ({ default: module.UsagePage })));
const SessionDeletePage = lazy(() => import("/src/components/session-delete-page").then(module => ({ default: module.SessionDeletePage })));
const SessionIndexPage = lazy(() => import("/src/components/session-index-page").then(module => ({ default: module.SessionIndexPage })));
const UsageRequestPage = lazy(() => import("/src/components/usage-request-page").then(module => ({ default: module.UsageRequestPage })));
const RoutingPage = lazy(() => import("/src/components/routing-page").then((module) => ({ default: module.RoutingPage })));
const RoutingRecoveryPage = lazy(() => import("/src/components/routing-recovery-page").then((module) => ({ default: module.RoutingRecoveryPage })));
const SettingsPage = lazy(() => import("/src/components/settings-page").then((module) => ({ default: module.SettingsPage })));
const SyncPage = lazy(() => import("/src/components/sync-page").then((module) => ({ default: module.SyncPage })));
const PortablePreviewPage = lazy(() => import("/src/components/portable-preview-page").then((module) => ({ default: module.PortablePreviewPage })));
const PortableExportPage = lazy(() => import("/src/components/portable-export-page").then((module) => ({ default: module.PortableExportPage })));
const PortableImportPage = lazy(() => import("/src/components/portable-import-page").then((module) => ({ default: module.PortableImportPage })));
const RemoteUploadPage = lazy(() => import("/src/components/remote-upload-page").then((module) => ({ default: module.RemoteUploadPage })));
const SyncArchivesPage = lazy(() => import("/src/components/sync-archives-page").then((module) => ({ default: module.SyncArchivesPage })));
const SyncIncomingPage = lazy(() => import("/src/components/sync-incoming-page").then((module) => ({ default: module.SyncIncomingPage })));
import { CredentialEditor } from "/src/components/credential-editor";
import { McpCredentialEditor } from "/src/components/mcp-credential-editor";
const PricingImporter = lazy(() => import("/src/components/pricing-importer").then(module => ({ default: module.PricingImporter })));
import { ProjectPreflightDialog } from "/src/components/project-snapshot-editor";
import { ProjectNativePublicationDialog } from "/src/components/project-native-publication-dialog";
import type { ProjectNativeTarget } from "/src/components/project-native-publication-dialog";
const SkillZipInstaller = lazy(() => import("/src/components/skill-zip-installer").then((module) => ({ default: module.SkillZipInstaller })));
const SkillGithubInstaller = lazy(() => import("/src/components/skill-github-installer").then((module) => ({ default: module.SkillGithubInstaller })));
const SkillSourcePage = lazy(() => import("/src/components/skill-source-page").then((module) => ({ default: module.SkillSourcePage })));
import { RoutePage } from "/src/components/route-page";
import { RouteErrorBoundary } from "/src/components/route-error-boundary";
import { AppSidebar } from "/src/components/app-sidebar";
import { pricingImportPath, pricingEditorPath, routingAggregationPath, skillUpdatePath, cliBatchPath, cliTaskPath, skillSourceInstallPath, skillGithubInstallPath, skillZipInstallPath, skillBindingCreatePath, skillBindingEditPath, promptCreatePath, promptEditPath, mcpCreatePath, mcpEditPath, isOperationReceiptNavigation, navigation, pagePathMap, projectCreatePath, projectEditPath, providerCreatePath, providerDetailPath, providerEditPath, providerDirectPath, sessionDeletePath, sessionDeleteSelectionPath, sessionIndexSourcePath, sessionDetailPath, type PageKey } from "/src/routes";
import "/src/App.css";

const protocolMap = { anthropic_messages: "Anthropic Messages", openai_chat: "OpenAI Chat Completions", openai_responses: "OpenAI Responses", gemini_native: "Gemini Native" };
const promptToolOptionList: Array<{ toolId: ToolId; label: string }> = [
  { toolId: "claude_code", label: "Claude Code" },
  { toolId: "claude_desktop", label: "Claude Desktop" },
  { toolId: "codex", label: "Codex" },
  { toolId: "gemini_cli", label: "Gemini CLI" },
  { toolId: "grok_build", label: "Grok Build" },
  { toolId: "open_code", label: "OpenCode" },
  { toolId: "open_claw", label: "OpenClaw" },
  { toolId: "hermes", label: "Hermes" },
  { toolId: "pi", label: "Pi" },
  { toolId: "minimax_code", label: "MiniMax Code" },
];
const snapshotOperationStatusLabel = (status: OperationStatusResponse) => {
  const phaseLabelMap: Record<string, string> = { preparing: "准备中", committing: "提交中", waiting_user: "等待处理", completed: "已完成", failed: "失败", recovery_required: "需要恢复" };
  return phaseLabelMap[status.phase ?? status.status] ?? status.status;
};
const isTerminalSnapshotOperation = (status: OperationStatusResponse["status"]) => ["completed", "failed", "not_published", "rolled_back", "cancelled", "recovery_required"].includes(status);
const errorOperationID = (error: unknown): string | undefined => {
  if (typeof error !== "object" || error === null || !("operationId" in error)) return undefined;
  const operationID = (error as { operationId?: unknown }).operationId;
  return typeof operationID === "string" && operationID.length > 0 ? operationID : undefined;
};
type RouteNavigationState = {
  notice?: string;
  action?: "new-provider" | "deep-link";
  deepLinkURL?: string;
  deepLinkPreview?: DeepLinkPreview;
  resource?: string;
  resourceId?: string;
};

const router = createWorkspaceHashRouter([
  { path: "/", element: <Navigate to={pagePathMap.overview} replace /> },
  ...(Object.entries(pagePathMap) as Array<[PageKey, string]>).map(([key, path]) => ({ path, element: <WorkspaceRoute routePage={key} /> })),
  { path: routingAggregationPath, element: <WorkspaceRoute routePage="routing" /> },
  { path: `${pagePathMap.sessions}/:sessionID`, element: <WorkspaceRoute routePage="sessions" /> },
  { path: `${pagePathMap.cli}/tasks/:operationID`, element: <WorkspaceRoute routePage="cli" /> },
  { path: cliBatchPath, element: <WorkspaceRoute routePage="cli" /> },
  { path: pricingImportPath, element: <WorkspaceRoute routePage="usage" /> },
  { path: pricingEditorPath, element: <WorkspaceRoute routePage="usage" /> },
  { path: "/usage/requests/:attemptID", element: <WorkspaceRoute routePage="usage" /> },
  { path: "/sessions/index", element: <WorkspaceRoute routePage="sessions" /> },
  { path: sessionDeletePath, element: <WorkspaceRoute routePage="sessions" /> },
  { path: projectCreatePath, element: <WorkspaceRoute routePage="projects" /> },
  { path: `${pagePathMap.projects}/:projectID/edit`, element: <WorkspaceRoute routePage="projects" /> },
  { path: `${pagePathMap.skills}/:skillID/bindings/new`, element: <WorkspaceRoute routePage="skills" /> },
  { path: `${pagePathMap.skills}/:skillID/bindings/edit`, element: <WorkspaceRoute routePage="skills" /> },
  { path: skillZipInstallPath, element: <WorkspaceRoute routePage="skills" /> },
  { path: skillGithubInstallPath, element: <WorkspaceRoute routePage="skills" /> },
  { path: skillUpdatePath, element: <WorkspaceRoute routePage="skills" /> },
  { path: skillSourceInstallPath, element: <WorkspaceRoute routePage="skills" /> },
  { path: promptCreatePath, element: <WorkspaceRoute routePage="prompts" /> },
  { path: `${pagePathMap.prompts}/:promptID/edit`, element: <WorkspaceRoute routePage="prompts" /> },
  { path: mcpCreatePath, element: <WorkspaceRoute routePage="mcp" /> },
  { path: `${pagePathMap.mcp}/:mcpID/edit`, element: <WorkspaceRoute routePage="mcp" /> },
  { path: providerCreatePath, element: <WorkspaceRoute routePage="providers" /> },
  { path: `${pagePathMap.providers}/:providerID`, element: <WorkspaceRoute routePage="providers" /> },
  { path: `${pagePathMap.providers}/:providerID/edit`, element: <WorkspaceRoute routePage="providers" /> },
  { path: "*", element: <Navigate to={pagePathMap.overview} replace /> },
]);

export default function App() {
  return <RouterProvider router={router} />;
}

function WorkspaceRoute({ routePage }: { routePage: PageKey }) {
  const location = useLocation();
  const historyAction = useNavigationType();
  const { sessionID, projectID, providerID, mcpID, promptID, skillID, operationID } = useParams<{ sessionID: string; projectID: string; providerID: string; mcpID: string; promptID: string; skillID: string; operationID: string }>();
  const instanceRef = useRef({ location, key: location.key });
  if (instanceRef.current.location !== location) {
    const previous = instanceRef.current.location;
    const isSameURL = previous.pathname === location.pathname && previous.search === location.search && previous.hash === location.hash;
    const key = isSameURL || isOperationReceiptNavigation(previous, location, historyAction) ? instanceRef.current.key : location.key;
    instanceRef.current = { location, key };
  }
  return <AgentDockWorkspace key={instanceRef.current.key} routePage={routePage} routeSessionID={sessionID} routeProjectID={projectID} routeProviderID={providerID} routeMcpID={mcpID} routePromptID={promptID} routeSkillID={skillID} routeCliOperationID={operationID} />;
}

function AgentDockWorkspace({ routePage, routeSessionID, routeProjectID, routeProviderID, routeMcpID, routePromptID, routeSkillID, routeCliOperationID }: { routePage: PageKey; routeSessionID?: string; routeProjectID?: string; routeProviderID?: string; routeMcpID?: string; routePromptID?: string; routeSkillID?: string; routeCliOperationID?: string }) {
  const location = useLocation();
  const routerNavigate = useNavigate();
  const page = routePage;
  const isCliTaskRoute = page === "cli" && Boolean(routeCliOperationID);
  const { attemptID } = useParams<{ attemptID: string }>();
  const isUsageRequestRoute = page === "usage" && attemptID !== undefined;
  const isProjectEditorRoute = page === "projects" && (location.pathname === projectCreatePath || Boolean(routeProjectID));
  const isSkillBindingEditorRoute = page === "skills" && Boolean(routeSkillID);
  const isPromptEditorRoute = page === "prompts" && (location.pathname === promptCreatePath || Boolean(routePromptID));
  const isMcpEditorRoute = page === "mcp" && (location.pathname === mcpCreatePath || Boolean(routeMcpID));
  const isProviderRecordRoute = page === "providers" && (location.pathname === providerCreatePath || Boolean(routeProviderID));
  const providerRecordMode = location.pathname === providerCreatePath ? "create" : location.pathname.endsWith("/edit") ? "edit" : "view";
  const pageLabel = location.pathname === pricingImportPath ? "导入 models.dev 价格" : location.pathname === pricingEditorPath ? "模型自定义价格" : location.pathname === sessionDeletePath ? "删除会话索引" : location.pathname === "/sessions/index" ? "会话日志索引" : isUsageRequestRoute ? "请求详情" : location.pathname === cliBatchPath ? "CLI 批量升级" : location.pathname === skillUpdatePath ? "Skills 批量更新" : isCliTaskRoute ? "CLI 版本任务" : location.pathname === skillSourceInstallPath ? "审查 Skill 安装来源" : location.pathname === skillZipInstallPath ? "从 ZIP 安装 Skill" : location.pathname === skillGithubInstallPath ? "从 GitHub 安装 Skill" : isSkillBindingEditorRoute ? location.pathname.endsWith("/edit") ? "编辑 Skill 绑定" : "新增 Skill 绑定" : isPromptEditorRoute ? routePromptID ? "编辑 Prompt" : "新增 Prompt" : isMcpEditorRoute ? routeMcpID ? "编辑 MCP" : "新增 MCP" : isProviderRecordRoute ? providerRecordMode === "create" ? "新增 Provider" : providerRecordMode === "edit" ? "编辑 Provider" : "Provider 详情" : page === "providerQuota" ? "余额详情" : page === "providerProbe" ? "协议检查" : page === "providerDirect" ? "直连切换" : navigation.find((item) => item.key === page)?.label ?? "工作区";
  const [providerList, setProviderList] = useState<Provider[]>([]);
  const [providerReadError, setProviderReadError] = useState("");
  const [providerReadErrorKind, setProviderReadErrorKind] = useState<"search" | "page" | "">("");
  const [quotaMap, setQuotaMap] = useState<Record<string, QuotaView>>({});
  const [providerPresetList, setProviderPresetList] = useState<ProviderPreset[]>([]);
  const [providerPresetOpen, setProviderPresetOpen] = useState(false);
  const [toolList, setToolList] = useState<ToolDetection[]>([]);
  const [toolReadError, setToolReadError] = useState("");
  const [toolBindingMap, setToolBindingMap] = useState<Record<string, ToolBinding>>({});
  const [toolPendingOperationList, setToolPendingOperationList] = useState<ToolPendingOperationView[]>([]);
  const [pendingReadError, setPendingReadError] = useState("");
  const [toolConfig, setToolConfig] = useState<ToolConfigReadView>();
  const [toolConfigDirty, setToolConfigDirty] = useState(false);
  const [settings, setSettings] = useState<SettingsView>();
  const [settingsReadError, setSettingsReadError] = useState("");
  const [backupList, setBackupList] = useState<import("/src/api").BackupView[]>([]);
  const [backupPendingOperationList, setBackupPendingOperationList] = useState<OperationStatusResponse[]>([]);
  const [backupStorageUsage, setBackupStorageUsage] = useState<import("/src/api").BackupStorageUsage>();
  const [backupReadError, setBackupReadError] = useState("");
  const [databaseRecoveryCandidateList, setDatabaseRecoveryCandidateList] = useState<DatabaseRecoveryCandidate[]>([]);
  const [databaseRecoveryPublished, setDatabaseRecoveryPublished] = useState(false);
  const [paths, setPaths] = useState<PathsView>();
  const [runtime, setRuntime] = useState<RuntimeStatusView>();
  const [runtimeReadError, setRuntimeReadError] = useState("");
  const [cliPage, setCliPage] = useState<CliPage>({ items: [], nextCursor: null, hasMore: false });
  const [cliReadError, setCliReadError] = useState("");
  const [wslDiscovery, setWslDiscovery] = useState<WslDiscoveryView>();
  const [wslPathPreview, setWslPathPreview] = useState<WslPathPreviewView>();
  const [mcpList, setMcpList] = useState<Mcp[]>([]);
  const [mcpReadError, setMcpReadError] = useState("");
  const [mcpReadErrorKind, setMcpReadErrorKind] = useState<"search" | "page" | "">("");
  const [mcpNextCursor, setMcpNextCursor] = useState<string | null>();
  const [mcpQuery, setMcpQuery] = useState("");

  const [credentialMcp, setCredentialMcp] = useState<Mcp>();
  const [promptList, setPromptList] = useState<Prompt[]>([]);
  const [promptReadError, setPromptReadError] = useState("");
  const [promptReadErrorKind, setPromptReadErrorKind] = useState<"search" | "page" | "">("");
  const [promptNextCursor, setPromptNextCursor] = useState<string | null>();
  const [promptQuery, setPromptQuery] = useState("");
  const [skillList, setSkillList] = useState<Skill[]>([]);
  const [skillReadError, setSkillReadError] = useState("");
  const [skillReadErrorKind, setSkillReadErrorKind] = useState<"search" | "page" | "">("");
  const [skillNextCursor, setSkillNextCursor] = useState<string | null>();
  const [skillQuery, setSkillQuery] = useState("");
  const [skillScanIssues, setSkillScanIssues] = useState<SkillScanResult["issueList"]>([]);
  const [remoteSkillQuery, setRemoteSkillQuery] = useState("");
  const [remoteSkillSource, setRemoteSkillSource] = useState<"github" | "skills_sh">("github");
  const [remoteSkillResult, setRemoteSkillResult] = useState<SkillRemoteSearchResult>();
  const [remoteSkillError, setRemoteSkillError] = useState("");
  const [remoteSkillFailedPage, setRemoteSkillFailedPage] = useState<number | null>(null);
  const [remoteSkillPage, setRemoteSkillPage] = useState(1);
  const [projectList, setProjectList] = useState<Project[]>([]);
  const [projectReadError, setProjectReadError] = useState("");
  const [projectReadErrorKind, setProjectReadErrorKind] = useState<"search" | "page" | "">("");
  const [projectNextCursor, setProjectNextCursor] = useState<string | null>();
  const [projectQuery, setProjectQuery] = useState("");
  const [projectPreflight, setProjectPreflight] = useState<{ project: Project; result: import("/src/api").ProjectApplyResult }>();
  const [projectApplyError, setProjectApplyError] = useState("");
  const [projectNativeTarget, setProjectNativeTarget] = useState<ProjectNativeTarget>();
  const [projectNativeRefreshVersion, setProjectNativeRefreshVersion] = useState(0);
  const [projectResolutionDirty, setProjectResolutionDirty] = useState(false);
  const projectApplyRequestRef = useRef<import("/src/api").ProjectApplyRequest | undefined>(undefined);
  const projectApplySubmittingRef = useRef(false);
  const [projectOperationStatus, setProjectOperationStatus] = useState<OperationStatusResponse>();
  const [projectPendingApplyList, setProjectPendingApplyList] = useState<ProjectPendingApplyView[]>([]);
  const [routingTool, setRoutingTool] = useState<ToolId>("codex");
  const [routingConfig, setRoutingConfig] = useState<RoutingConfig>();
  const [routingReadError, setRoutingReadError] = useState("");
  const [sessionList, setSessionList] = useState<Session[]>([]);
  const [sessionFileList, setSessionFileList] = useState<SessionFileView[]>([]);
  const [sessionFileReadState, setSessionFileReadState] = useState<import("/src/components/session-file-discovery").SessionFileReadState>({ phase: "loading" });
  const [hasSessionFileResults, setHasSessionFileResults] = useState(false);
  const sessionFileBusyRef = useRef(false);
  const [sessionNextCursor, setSessionNextCursor] = useState<string | null>();
  const [sessionAppliedQuery, setSessionAppliedQuery] = useState<Partial<SessionQuery>>({});
  const [sessionFilterQuery, setSessionFilterQuery] = useState<Partial<SessionQuery>>({});
  const [sessionReadState, setSessionReadState] = useState<SessionListReadState>({ phase: "loading" });
  const [hasSessionResults, setHasSessionResults] = useState(false);
  const sessionRetryQueryRef = useRef<Partial<SessionQuery>>({});
  const sessionReadBusyRef = useRef(false);
  const [routeSessionQueryPending, setRouteSessionQueryPending] = useState(false);
  const sessionQueryRequestIDRef = useRef(0);
  const sessionFileRequestIDRef = useRef(0);
  const usageQueryRequestIDRef = useRef(0);
  const providerPageRequestIDRef = useRef(0);
  const mcpPageRequestIDRef = useRef(0);
  const promptPageRequestIDRef = useRef(0);
  const skillPageRequestIDRef = useRef(0);
  const remoteSkillRequestIDRef = useRef(0);
  const projectPageRequestIDRef = useRef(0);
  const pendingProjectApplyRequestIDRef = useRef(0);
  const projectOperationRequestIDRef = useRef(0);
  const backupOperationRequestIDRef = useRef(0);
  const toolPendingRequestIDRef = useRef(0);
  const routingOperationRequestIDRef = useRef(0);
  const routingConfigRequestIDRef = useRef(0);
  const cliRequestIDRef = useRef(0);
  const quotaRequestIDMapRef = useRef<Record<string, number>>({});
  const toolModeRequestIDMapRef = useRef<Record<string, number>>({});
  const mcpBindingRequestIDMapRef = useRef<Record<string, number>>({});
  const promptBindingRequestIDMapRef = useRef<Record<string, number>>({});
  const skillBindingRequestIDMapRef = useRef<Record<string, number>>({});
  const settingsRequestIDRef = useRef(0);
  const [selectedSessionIDSet, setSelectedSessionIDSet] = useState<Set<string>>(new Set());
  const [usageSummary, setUsageSummary] = useState<UsageSummary>();
  const [usageTrend, setUsageTrend] = useState<UsageTrendPoint[]>([]);
  const [usageDetailList, setUsageDetailList] = useState<import("/src/api").RequestLog[]>([]);
  const [usageDetailNextCursor, setUsageDetailNextCursor] = useState<string | null>();
  const [usageQueryError, setUsageQueryError] = useState("");
  const [usageDetailError, setUsageDetailError] = useState("");
  const [usageTool, setUsageTool] = useState<ToolId | "">("");
  const [usageDataSource, setUsageDataSource] = useState<UsageDataSource | "">("");
  const [usageProviderID, setUsageProviderID] = useState("");
  const [usageModelID, setUsageModelID] = useState("");
  const [usageFromDate, setUsageFromDate] = useState("");
  const [usageToDate, setUsageToDate] = useState("");
  const [usageValidation, setUsageValidation] = useState("");
  const [usageFilterLabel, setUsageFilterLabel] = useState("全部已索引记录");
  const [usageAppliedQuery, setUsageAppliedQuery] = useState<Partial<UsageQuery>>({});

  const [nextCursor, setNextCursor] = useState<string | null>();
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState("manual");
  const [draggedProviderID, setDraggedProviderID] = useState<string>();
  const [credentialProvider, setCredentialProvider] = useState<Provider>();
  const [formDirty, setDirty] = useState(false);
  const [routingQueueDirty, setRoutingQueueDirty] = useState(false);
  const [routingAliasDirty, setRoutingAliasDirty] = useState(false);
  const [routingDraftVersion, setRoutingDraftVersion] = useState(0);
  const [snapshotResolutionList, setSnapshotResolutionList] = useState<SnapshotResolution[]>([]);
  const dirty = formDirty || routingQueueDirty || routingAliasDirty || toolConfigDirty || projectResolutionDirty || snapshotResolutionList.length > 0;
  const [busy, setBusy] = useState(false);
  const [connected, setConnected] = useState(false);
  const [notice, setNotice] = useState("");
  useEffect(() => {
    const state = location.state;
    if (typeof state !== "object" || state === null) return;
    if ("notice" in state && typeof state.notice === "string" && state.notice) setNotice(state.notice);
    const action = "action" in state && typeof state.action === "string" ? state.action : undefined;
    if (page === "providers" && action === "new-provider") { routerNavigate(providerCreatePath, { replace: true }); return; }
    if (action === "deep-link") {
      if ("deepLinkURL" in state && typeof state.deepLinkURL === "string") setDeepLinkURL(state.deepLinkURL);
      if ("deepLinkPreview" in state && typeof state.deepLinkPreview === "object" && state.deepLinkPreview !== null) setDeepLinkPreview(state.deepLinkPreview as DeepLinkPreview);
      const resource = "resource" in state && typeof state.resource === "string" ? state.resource : undefined;
      const resourceId = "resourceId" in state && typeof state.resourceId === "string" ? state.resourceId : "";
      if (resource === "provider") void searchProviders(resourceId);
      if (resource === "mcp") void searchMcps(resourceId);
      if (resource === "prompt") void searchPrompts(resourceId);
      if (resource === "project") void searchProjects(resourceId);
      if (resource === "session" && resourceId) {
        sessionRetryQueryRef.current = { sessionId: resourceId };
        setSessionAppliedQuery({ sessionId: resourceId });
        setSessionFilterQuery({ sessionId: resourceId });
        setRouteSessionQueryPending(true);
      }
    }
    if (!("notice" in state) && !("action" in state)) return;
    routerNavigate(location.pathname, { replace: true, state: null });
  }, [location.key, location.pathname, location.state, page, routerNavigate]);
  const [deepLinkURL, setDeepLinkURL] = useState("");
  const [deepLinkPreview, setDeepLinkPreview] = useState<DeepLinkPreview>();
  const [snapshotImportDraft, setSnapshotImportDraft] = useState<{ archiveBase64: string; archiveSha256: string }>();
  const [snapshotImportPreview, setSnapshotImportPreview] = useState<SnapshotImportResult["preview"]>();
  const [snapshotImportFileName, setSnapshotImportFileName] = useState("");
  const [snapshotAction, setSnapshotAction] = useState<"export" | "preview" | "import">();
  const [snapshotOperationStatus, setSnapshotOperationStatus] = useState<OperationStatusResponse>();
  const snapshotInputRef = useRef<HTMLInputElement>(null);
  const mainContentRef = useRef<HTMLElement>(null);
  const refreshRequestIDRef = useRef(0);
  const [confirm, setConfirm] = useState<{ title: string; description: string; action: () => void }>();
  const [closePreparationFailure, setClosePreparationFailure] = useState<{ message: string; startedAt: number }>();
  const [closeWaitSeconds, setCloseWaitSeconds] = useState(30);
  const closePreparationRetryRef = useRef<(() => void) | undefined>(undefined);
  const closeGuardRef = useRef({ dirty: false, busy: false, routingListening: false, connected: false, allowClose: false });
  closeGuardRef.current.connected = connected;
  closeGuardRef.current.dirty = dirty;
  closeGuardRef.current.busy = busy;
  closeGuardRef.current.routingListening = runtime?.listening ?? false;
  const navigationBlocker = useBlocker(({ currentLocation, nextLocation, historyAction }) => {
    if (isOperationReceiptNavigation(currentLocation, nextLocation, historyAction)) return false;
    const isSameURL = currentLocation.pathname === nextLocation.pathname && currentLocation.search === nextLocation.search && currentLocation.hash === nextLocation.hash;
    return !isSameURL && (closeGuardRef.current.dirty || closeGuardRef.current.busy);
  });
  useEffect(() => {
    if (navigationBlocker.state === "blocked" && busy) {
      setNotice("操作正在执行，请等待结果后离开；当前操作不会被中断。");
      navigationBlocker.reset();
    }
  }, [navigationBlocker, busy]);
  useEffect(() => {
    if (!closePreparationFailure) {
      setCloseWaitSeconds(30);
      return;
    }
    const updateWaitSeconds = () => setCloseWaitSeconds(Math.max(0, 30 - Math.floor((performance.now() - closePreparationFailure.startedAt) / 1000)));
    updateWaitSeconds();
    const timer = window.setInterval(updateWaitSeconds, 1000);
    return () => window.clearInterval(timer);
  }, [closePreparationFailure]);
  useEffect(() => {
    const isSessionDetailRoute = page === "sessions" && location.pathname !== "/sessions/index" && location.pathname !== sessionDeletePath && Boolean(routeSessionID) && location.pathname.startsWith(`${pagePathMap.sessions}/`);
    if (location.pathname !== pagePathMap[page] && location.pathname !== routingAggregationPath && location.pathname !== skillZipInstallPath && location.pathname !== skillGithubInstallPath && location.pathname !== skillSourceInstallPath && location.pathname !== skillUpdatePath && location.pathname !== cliBatchPath && location.pathname !== "/sessions/index" && location.pathname !== sessionDeletePath && location.pathname !== pricingEditorPath && location.pathname !== pricingImportPath && !isCliTaskRoute && !isUsageRequestRoute && !isSessionDetailRoute && !isProjectEditorRoute && !isProviderRecordRoute && !isMcpEditorRoute && !isPromptEditorRoute && !isSkillBindingEditorRoute) routerNavigate(pagePathMap.overview, { replace: true });
  }, [location.pathname, page, routeSessionID, isCliTaskRoute, isUsageRequestRoute, routerNavigate, isProjectEditorRoute, isProviderRecordRoute, isMcpEditorRoute, isPromptEditorRoute, isSkillBindingEditorRoute]);

  const refresh = async () => {
    if (!api.isDesktop()) { setSessionReadState({ phase: "unavailable" }); setSessionFileReadState({ phase: "unavailable" }); setNotice("请通过 Tauri 桌面程序打开，以读取实际本地数据。"); return; }
    const requestID = refreshRequestIDRef.current + 1;
    refreshRequestIDRef.current = requestID;
    providerPageRequestIDRef.current += 1;
    mcpPageRequestIDRef.current += 1;
    promptPageRequestIDRef.current += 1;
    skillPageRequestIDRef.current += 1;
    projectPageRequestIDRef.current += 1;
    usageQueryRequestIDRef.current += 1;
    sessionFileRequestIDRef.current += 1;
    const sessionFileRequestID = sessionFileRequestIDRef.current;
    sessionFileBusyRef.current = true;
    setSessionFileReadState({ phase: "loading" });
    pendingProjectApplyRequestIDRef.current += 1;
    projectOperationRequestIDRef.current += 1;
    backupOperationRequestIDRef.current += 1;
    toolPendingRequestIDRef.current += 1;
    routingOperationRequestIDRef.current += 1;
    routingConfigRequestIDRef.current += 1;
    cliRequestIDRef.current += 1;
    quotaRequestIDMapRef.current = Object.fromEntries(Object.entries(quotaRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    toolModeRequestIDMapRef.current = Object.fromEntries(Object.entries(toolModeRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    mcpBindingRequestIDMapRef.current = Object.fromEntries(Object.entries(mcpBindingRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    promptBindingRequestIDMapRef.current = Object.fromEntries(Object.entries(promptBindingRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    skillBindingRequestIDMapRef.current = Object.fromEntries(Object.entries(skillBindingRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    settingsRequestIDRef.current += 1;
    const hasPendingRouteSessionQuery = routeSessionQueryPending;
    const refreshSessionQuery = sessionRetryQueryRef.current;
    if (!hasPendingRouteSessionQuery) sessionQueryRequestIDRef.current += 1;
    const sessionQueryRequestID = sessionQueryRequestIDRef.current;
    if (!hasPendingRouteSessionQuery) {
      sessionReadBusyRef.current = true;
      setSessionReadState({ phase: hasSessionResults ? "searching" : "loading" });
    }
    const providerPageRequestID = providerPageRequestIDRef.current;
    const mcpPageRequestID = mcpPageRequestIDRef.current;
    const promptPageRequestID = promptPageRequestIDRef.current;
    const skillPageRequestID = skillPageRequestIDRef.current;
    const projectPageRequestID = projectPageRequestIDRef.current;
    const usageQueryRequestID = usageQueryRequestIDRef.current;
    const routingConfigRequestID = routingConfigRequestIDRef.current;
    const cliRequestID = cliRequestIDRef.current;
    setBusy(true);
    try {
      const actualPaths = await api.initialize();
      if (requestID !== refreshRequestIDRef.current) return;
      // 后端普通任务容量为 8；刷新每批至多占 4 项，为当前页面读取和状态轮询留出容量。
      const [providerPageResult, detectedToolsResult, preferencesResult, runtimeResult] = await Promise.all([
        api.providers().then((page) => ({ page }), (error: unknown) => ({ error })),
        api.detectTools().then((toolList) => ({ toolList }), (error: unknown) => ({ error })),
        api.settings().then((settings) => ({ settings }), (error: unknown) => ({ error })),
        api.runtime().then((status) => ({ status }), (error: unknown) => ({ error })),
      ]);
      if (requestID !== refreshRequestIDRef.current) return;
      const [backupPageResult, backupPendingResult, backupStorageResult, mcpPageResult] = await Promise.all([
        api.backups().then((page) => ({ page }), (error: unknown) => ({ error })),
        api.backupPendingOperations().then((operationList) => ({ operationList }), (error: unknown) => ({ error })),
        api.backupStorageUsage().then((usage) => ({ usage }), (error: unknown) => ({ error })),
        api.mcps().then((page) => ({ page }), (error: unknown) => ({ error })),
      ]);
      if (requestID !== refreshRequestIDRef.current) return;
      const [promptPageResult, skillPageResult, projectPageResult, pendingProjectAppliesResult] = await Promise.all([
        api.prompts().then((page) => ({ page }), (error: unknown) => ({ error })),
        api.skills().then((page) => ({ page }), (error: unknown) => ({ error })),
        api.projects().then((page) => ({ page }), (error: unknown) => ({ error })),
        api.pendingProjectApplies().then((list) => ({ list }), (error: unknown) => ({ error })),
      ]);
      if (requestID !== refreshRequestIDRef.current) return;
      const [pendingToolOperationsResult, routeConfigResult, sessionPage, sessionFiles] = await Promise.all([
        api.toolPendingOperations().then((list) => ({ list }), (error: unknown) => ({ error })),
        api.routingConfig(routingTool).then((config) => ({ config }), (error: unknown) => ({ error })),
        api.sessions(refreshSessionQuery).then((sessionPage) => ({ sessionPage }), (error: unknown) => ({ error })),
        api.sessionDiscoveryReport().then((report) => ({ report }), (error: unknown) => ({ error })),
      ]);
      if (requestID !== refreshRequestIDRef.current) return;
      const [usageSummaryResult, usageTrendResult, usageDetailResult, cliResult] = await Promise.all([
        api.usageSummary(usageAppliedQuery).then((summary) => ({ summary }), (error: unknown) => ({ error })),
        api.usageTrend(usageAppliedQuery).then((trend) => ({ trend }), (error: unknown) => ({ error })),
        api.usageDetails(usageAppliedQuery).then((details) => ({ details }), (error: unknown) => ({ error })),
        api.cliList().then((page) => ({ page }), (error: unknown) => ({ error })),
      ]);
      if (requestID !== refreshRequestIDRef.current) return;
      const wsl = await api.wslDiscover().catch(() => undefined);
      if (requestID !== refreshRequestIDRef.current) return;
      setPaths(actualPaths);
      const providerPage = "page" in providerPageResult ? providerPageResult.page : undefined;
      if (providerPageRequestID === providerPageRequestIDRef.current) {
        if (providerPage) {
          setProviderList(providerPage.items); setNextCursor(providerPage.nextCursor); setProviderReadError(""); setProviderReadErrorKind("");
        } else {
          setProviderReadError("error" in providerPageResult ? errorMessage(providerPageResult.error) : "Provider 列表读取失败"); setProviderReadErrorKind("search");
        }
      }
      if (providerPage) {
      const quotaRefreshMap = Object.fromEntries(providerPage.items.map((provider) => {
        const quotaRequestID = (quotaRequestIDMapRef.current[provider.providerId] ?? 0) + 1;
        quotaRequestIDMapRef.current[provider.providerId] = quotaRequestID;
        return [provider.providerId, quotaRequestID] as const;
      }));
      void (async () => {
        const quotaList: QuotaView[] = [];
        for (const provider of providerPage.items) {
          if (requestID !== refreshRequestIDRef.current) return;
          try { quotaList.push(await api.quota(provider.providerId)); } catch { /* 保留该 Provider 上次已核实的额度。 */ }
        }
        if (requestID !== refreshRequestIDRef.current) return;
        setQuotaMap((current) => {
          const nextMap = { ...current };
          quotaList.filter((quota): quota is QuotaView => Boolean(quota)).forEach((quota) => {
            if (quotaRefreshMap[quota.providerId] === quotaRequestIDMapRef.current[quota.providerId]) nextMap[quota.providerId] = quota;
          });
          return nextMap;
        });
      })();
      }
      if ("toolList" in detectedToolsResult) {
        setToolList(detectedToolsResult.toolList);
        setToolReadError("");
        void (async () => {
          const bindingResultList: Array<{ toolId: ToolId; binding: ToolBinding } | { toolId: ToolId; error: string }> = [];
          for (const tool of detectedToolsResult.toolList) {
            if (requestID !== refreshRequestIDRef.current) return;
            try { bindingResultList.push({ toolId: tool.toolId, binding: await api.toolBinding(tool.toolId) }); }
            catch (error) { bindingResultList.push({ toolId: tool.toolId, error: errorMessage(error) }); }
          }
          if (requestID !== refreshRequestIDRef.current) return;
          setToolBindingMap((currentMap) => {
            const nextMap = { ...currentMap };
            const detectedToolIDSet = new Set(bindingResultList.map((entry) => entry.toolId));
            Object.keys(nextMap).filter((toolID) => !detectedToolIDSet.has(toolID as ToolId)).forEach((toolID) => { delete nextMap[toolID]; });
            bindingResultList.filter((entry): entry is { toolId: ToolId; binding: ToolBinding } => "binding" in entry).forEach((entry) => { nextMap[entry.toolId] = entry.binding; });
            return nextMap;
          });
          const failedBindingList = bindingResultList.filter((entry): entry is { toolId: ToolId; error: string } => "error" in entry);
          setToolReadError(failedBindingList.length ? `部分工具绑定读取失败：${failedBindingList.map((entry) => `${entry.toolId.replace(/_/g, " ")}（${entry.error}）`).join("、")}` : "");
        })();
      } else {
        setToolReadError(errorMessage(detectedToolsResult.error));
      }
      if ("settings" in preferencesResult) { setSettings(preferencesResult.settings); setSettingsReadError(""); }
      else setSettingsReadError(errorMessage(preferencesResult.error));
      if ("status" in runtimeResult) { setRuntime(runtimeResult.status); setRuntimeReadError(""); }
      else setRuntimeReadError(errorMessage(runtimeResult.error));
      const backupErrorList: string[] = [];
      if ("page" in backupPageResult) setBackupList(backupPageResult.page.items); else backupErrorList.push(`恢复点列表：${errorMessage(backupPageResult.error)}`);
      if ("operationList" in backupPendingResult) setBackupPendingOperationList(backupPendingResult.operationList); else backupErrorList.push(`待处理操作：${errorMessage(backupPendingResult.error)}`);
      if ("usage" in backupStorageResult) setBackupStorageUsage(backupStorageResult.usage); else backupErrorList.push(`容量扫描：${errorMessage(backupStorageResult.error)}`);
      setBackupReadError(backupErrorList.join("；"));
      setConnected(true);
      if (mcpPageRequestID === mcpPageRequestIDRef.current) {
        if ("page" in mcpPageResult) {
          setMcpList(mcpPageResult.page.items); setMcpNextCursor(mcpPageResult.page.nextCursor); setMcpReadError(""); setMcpReadErrorKind("");
        } else {
          setMcpReadError(errorMessage(mcpPageResult.error)); setMcpReadErrorKind("search");
        }
      }
      if (promptPageRequestID === promptPageRequestIDRef.current) {
        if ("page" in promptPageResult) {
          setPromptList(promptPageResult.page.items); setPromptNextCursor(promptPageResult.page.nextCursor); setPromptReadError(""); setPromptReadErrorKind("");
        } else {
          setPromptReadError(errorMessage(promptPageResult.error)); setPromptReadErrorKind("search");
        }
      }
      if (skillPageRequestID === skillPageRequestIDRef.current) {
        if ("page" in skillPageResult) {
          setSkillList(skillPageResult.page.items); setSkillNextCursor(skillPageResult.page.nextCursor ?? null); setSkillReadError(""); setSkillReadErrorKind("");
        } else {
          setSkillReadError(errorMessage(skillPageResult.error)); setSkillReadErrorKind("search");
        }
      }
      if (projectPageRequestID === projectPageRequestIDRef.current) {
        if ("page" in projectPageResult) {
          setProjectList(projectPageResult.page.items); setProjectNextCursor(projectPageResult.page.nextCursor ?? null); setProjectReadError(""); setProjectReadErrorKind("");
        } else {
          setProjectReadError(errorMessage(projectPageResult.error)); setProjectReadErrorKind("search");
        }
      }
      const pendingReadErrorList: string[] = [];
      if ("list" in pendingProjectAppliesResult) setProjectPendingApplyList(pendingProjectAppliesResult.list);
      else pendingReadErrorList.push(`待处理项目应用：${errorMessage(pendingProjectAppliesResult.error)}`);
      if ("list" in pendingToolOperationsResult) setToolPendingOperationList(pendingToolOperationsResult.list);
      else pendingReadErrorList.push(`待恢复工具配置：${errorMessage(pendingToolOperationsResult.error)}`);
      setPendingReadError(pendingReadErrorList.join("；"));
      if (pendingReadErrorList.length) setNotice(pendingReadErrorList.join("；"));
      if (routingConfigRequestID === routingConfigRequestIDRef.current) {
        if ("config" in routeConfigResult) { setRoutingConfig(routeConfigResult.config); setRoutingReadError(""); }
        else setRoutingReadError(errorMessage(routeConfigResult.error));
      }
      if (!hasPendingRouteSessionQuery && sessionQueryRequestID === sessionQueryRequestIDRef.current) {
        if ("sessionPage" in sessionPage) {
          setSessionList(sessionPage.sessionPage.items); setSessionNextCursor(sessionPage.sessionPage.nextCursor); setSelectedSessionIDSet(new Set());
          setHasSessionResults(true);
          setSessionAppliedQuery(refreshSessionQuery);
          setSessionFilterQuery({ ...refreshSessionQuery });
          setSessionReadState({ phase: "idle" });
        } else {
          setSessionReadState({ phase: "failed", kind: "search", message: errorMessage(sessionPage.error) });
        }
      }
      if (sessionFileRequestID === sessionFileRequestIDRef.current) {
        if ("report" in sessionFiles) {
          setSessionFileList(sessionFiles.report.fileList);
          setHasSessionFileResults(true);
          setSessionFileReadState({ phase: "idle", failureList: sessionFiles.report.failureList });
        } else {
          setSessionFileReadState({ phase: "failed", message: errorMessage(sessionFiles.error) });
        }
      }
      if (usageQueryRequestID === usageQueryRequestIDRef.current) {
        const usageQueryErrorList: string[] = [];
        if ("summary" in usageSummaryResult) setUsageSummary(usageSummaryResult.summary);
        else usageQueryErrorList.push(`汇总：${errorMessage(usageSummaryResult.error)}`);
        if ("trend" in usageTrendResult) setUsageTrend(usageTrendResult.trend);
        else usageQueryErrorList.push(`趋势：${errorMessage(usageTrendResult.error)}`);
        if ("details" in usageDetailResult) {
          setUsageDetailList(usageDetailResult.details.items); setUsageDetailNextCursor(usageDetailResult.details.nextCursor ?? null); setUsageDetailError("");
        } else {
          setUsageDetailError(errorMessage(usageDetailResult.error));
        }
        setUsageQueryError(usageQueryErrorList.join("；"));
      }
      if (cliRequestID === cliRequestIDRef.current) {
        if ("page" in cliResult) { setCliPage(cliResult.page); setCliReadError(""); }
        else setCliReadError(errorMessage(cliResult.error));
      }
      setWslDiscovery(wsl);
    } catch (error) {
      if (requestID !== refreshRequestIDRef.current) return;
      if (!hasPendingRouteSessionQuery && sessionQueryRequestID === sessionQueryRequestIDRef.current) setSessionReadState({ phase: "failed", kind: "search", message: errorMessage(error) });
      if (sessionFileRequestID === sessionFileRequestIDRef.current) setSessionFileReadState({ phase: "failed", message: errorMessage(error) });
      setConnected(false);
      try {
        const candidateList = await api.databaseRecoveryCandidates();
        if (requestID === refreshRequestIDRef.current) setDatabaseRecoveryCandidateList(candidateList);
      } catch { if (requestID === refreshRequestIDRef.current) setDatabaseRecoveryCandidateList([]); }
      if (requestID === refreshRequestIDRef.current) setNotice(errorMessage(error));
    }
    finally {
      if (!hasPendingRouteSessionQuery && sessionQueryRequestID === sessionQueryRequestIDRef.current) sessionReadBusyRef.current = false;
      if (sessionFileRequestID === sessionFileRequestIDRef.current) sessionFileBusyRef.current = false;
      if (requestID === refreshRequestIDRef.current) setBusy(false);
    }
  };
  useEffect(() => { void refresh(); }, []);
  useEffect(() => () => {
    refreshRequestIDRef.current += 1;
    sessionQueryRequestIDRef.current += 1;
    providerPageRequestIDRef.current += 1;
    mcpPageRequestIDRef.current += 1;
    promptPageRequestIDRef.current += 1;
    skillPageRequestIDRef.current += 1;
    projectPageRequestIDRef.current += 1;
    usageQueryRequestIDRef.current += 1;
    sessionFileRequestIDRef.current += 1;
    pendingProjectApplyRequestIDRef.current += 1;
    projectOperationRequestIDRef.current += 1;
    backupOperationRequestIDRef.current += 1;
    toolPendingRequestIDRef.current += 1;
    routingOperationRequestIDRef.current += 1;
    routingConfigRequestIDRef.current += 1;
    cliRequestIDRef.current += 1;
    quotaRequestIDMapRef.current = Object.fromEntries(Object.entries(quotaRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    toolModeRequestIDMapRef.current = Object.fromEntries(Object.entries(toolModeRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    mcpBindingRequestIDMapRef.current = Object.fromEntries(Object.entries(mcpBindingRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    promptBindingRequestIDMapRef.current = Object.fromEntries(Object.entries(promptBindingRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    skillBindingRequestIDMapRef.current = Object.fromEntries(Object.entries(skillBindingRequestIDMapRef.current).map(([key, value]) => [key, value + 1]));
    settingsRequestIDRef.current += 1;
  }, []);
  useEffect(() => {
    if (!connected || !routeSessionQueryPending) return;
    const requestID = sessionQueryRequestIDRef.current + 1;
    sessionQueryRequestIDRef.current = requestID;
    let disposed = false;
    sessionReadBusyRef.current = true;
    sessionRetryQueryRef.current = sessionAppliedQuery;
    setSessionReadState({ phase: "searching" });
    void api.sessions(sessionAppliedQuery).then((result) => {
      if (disposed || requestID !== sessionQueryRequestIDRef.current) return;
      setSessionList(result.items); setSelectedSessionIDSet(new Set()); setSessionNextCursor(result.nextCursor);
      setHasSessionResults(true);
      setSessionReadState({ phase: "idle" });
    }).catch((error: unknown) => { if (!disposed && requestID === sessionQueryRequestIDRef.current) setSessionReadState({ phase: "failed", kind: "search", message: errorMessage(error) }); })
      .finally(() => { if (!disposed && requestID === sessionQueryRequestIDRef.current) { sessionReadBusyRef.current = false; setRouteSessionQueryPending(false); } });
    return () => { disposed = true; };
  }, [connected, routeSessionQueryPending, sessionAppliedQuery]);
  useEffect(() => {
    // 页面切换后把键盘焦点移到主内容，避免屏幕阅读器仍停留在侧栏导航。
    const frameID = window.requestAnimationFrame(() => mainContentRef.current?.focus({ preventScroll: false }));
    return () => window.cancelAnimationFrame(frameID);
  }, [page]);
  useEffect(() => {
    document.title = `${pageLabel} · Agent Dock`;
    return () => { document.title = "Agent Dock"; };
  }, [pageLabel]);
  useEffect(() => {
    if (!connected) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    const pollRuntime = async () => {
      try {
        const status = await api.runtime();
        if (!disposed) { setRuntime(status); setRuntimeReadError(""); }
      } catch (error) {
        if (!disposed) setRuntimeReadError(errorMessage(error));
      } finally {
        if (!disposed) timer = setTimeout(() => { void pollRuntime(); }, 1000);
      }
    };
    timer = setTimeout(() => { void pollRuntime(); }, 1000);
    return () => { disposed = true; clearTimeout(timer); };
  }, [connected]);
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void api.guardWindowClose(
      () => !closeGuardRef.current.allowClose && (closeGuardRef.current.connected || closeGuardRef.current.dirty || closeGuardRef.current.busy || closeGuardRef.current.routingListening),
      () => {
        if (closeGuardRef.current.busy) { setNotice("操作正在提交，请等待结果后关闭。"); return; }
        const closeAfterPrepare = () => {
          setConfirm(undefined);
          setClosePreparationFailure(undefined);
          setBusy(true);
          void api.prepareClose().then((status) => {
            setRuntime(status);
            closeGuardRef.current.allowClose = true;
            return api.closeWindow();
          }).catch((error: unknown) => {
            closeGuardRef.current.allowClose = false;
            const message = errorMessage(error);
            setNotice(`退出前恢复失败：${message}`);
            setClosePreparationFailure({ message, startedAt: performance.now() });
          }).finally(() => setBusy(false));
        };
        closePreparationRetryRef.current = closeAfterPrepare;
        if (closeGuardRef.current.routingListening && closeGuardRef.current.dirty) {
          setConfirm({ title: "关闭应用", description: "本地路由将在退出前恢复内部直连并排空日志；当前还有未保存的修改，继续关闭会丢弃这些修改。", action: closeAfterPrepare });
          return;
        }
        if (closeGuardRef.current.routingListening || !closeGuardRef.current.dirty) {
          closeAfterPrepare();
          return;
        }
        setConfirm({ title: "关闭应用", description: "有未保存的修改，关闭会丢弃这些修改；退出前仍会执行直连恢复和路由日志排空。", action: closeAfterPrepare });
      },
    ).then((cleanup) => { if (disposed) cleanup(); else unlisten = cleanup; }).catch((error: unknown) => setNotice(errorMessage(error)));
    const beforeUnload = (event: BeforeUnloadEvent) => { if (!closeGuardRef.current.allowClose && (closeGuardRef.current.dirty || closeGuardRef.current.busy || closeGuardRef.current.routingListening)) { event.preventDefault(); event.returnValue = ""; } };
    window.addEventListener("beforeunload", beforeUnload);
    return () => { disposed = true; unlisten?.(); window.removeEventListener("beforeunload", beforeUnload); };
  }, []);
  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const applyTheme = () => {
      const theme = settings?.theme ?? "system";
      document.documentElement.classList.toggle("dark", theme === "dark" || (theme === "system" && media.matches));
    };
    applyTheme(); media.addEventListener("change", applyTheme);
    return () => media.removeEventListener("change", applyTheme);
  }, [settings?.theme]);
  useEffect(() => {
    if (!api.isDesktop()) return;
    let disposed = false;
    const receive = async (urlList: string[]) => {
      const url = urlList.find((value) => value.startsWith("agent-dock://"));
      if (!url || disposed) return;
      if (!connected) {
        navigate("overview", { action: "deep-link", deepLinkURL: url });
        return;
      }
      try {
        const preview = await api.deepLinkPreview(url);
        if (!disposed) {
          const pageMap: Partial<Record<string, PageKey>> = {
            provider: "providers", mcp: "mcp", prompt: "prompts", project: "projects",
            session: "sessions", settings: "settings",
          };
          const resourceId = preview.resourceId ?? "";
          const targetPage = preview.action === "open" && preview.resource ? pageMap[preview.resource] : "overview";
          navigate(targetPage ?? "overview", { action: "deep-link", deepLinkURL: url, deepLinkPreview: preview, resource: preview.resource ?? undefined, resourceId });
          /* 目标路由会消费 navigation state；不在当前工作区继续写入即将卸载的状态。 */
          if (preview.action === "open" && preview.resource && targetPage) return;
          setDeepLinkURL(url);
          setDeepLinkPreview(preview);
        }
      } catch (error) {
        if (!disposed) {
          navigate("overview", { action: "deep-link", deepLinkURL: url });
          setNotice(errorMessage(error));
        }
      }
    };
    let unlisten: (() => void) | undefined;
    void Promise.all([api.deepLinkCurrent(), api.onDeepLink((urlList) => { void receive(urlList); })])
      .then(([urlList, cleanup]) => {
        if (disposed) cleanup();
        else {
          unlisten = cleanup;
          if (urlList) void receive(urlList);
        }
      })
      .catch((error: unknown) => { if (!disposed) setNotice(errorMessage(error)); });
    return () => { disposed = true; unlisten?.(); };
  }, [connected]);
  useEffect(() => {
    const operationID = snapshotOperationStatus?.operationId;
    if (!operationID || isTerminalSnapshotOperation(snapshotOperationStatus.status)) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      try {
        const status = await api.operationStatus(operationID);
        if (disposed) return;
        setSnapshotOperationStatus(status);
        if (!isTerminalSnapshotOperation(status.status)) timer = setTimeout(() => { void poll(); }, 1000);
      } catch (error) {
        if (!disposed) {
          setNotice(`快照操作状态暂时无法读取：${errorMessage(error)}`);
          timer = setTimeout(() => { void poll(); }, 2000);
        }
      }
    };
    timer = setTimeout(() => { void poll(); }, 1000);
    return () => { disposed = true; if (timer) clearTimeout(timer); };
  }, [snapshotOperationStatus?.operationId]);
  useEffect(() => {
    const result = projectPreflight?.result;
    const operationID = result?.operationId;
    if (!operationID || result.status === "preview" || (projectOperationStatus && projectOperationStatus.operationId !== operationID) || (projectOperationStatus && isTerminalSnapshotOperation(projectOperationStatus.status))) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      try {
        const status = await api.operationStatus(operationID);
        if (disposed) return;
        setProjectOperationStatus(status);
        if (!isTerminalSnapshotOperation(status.status)) timer = setTimeout(() => { void poll(); }, 1000);
      } catch (error) {
        if (!disposed) {
          setNotice(`项目应用状态暂时无法读取：${errorMessage(error)}`);
          timer = setTimeout(() => { void poll(); }, 2000);
        }
      }
    };
    timer = setTimeout(() => { void poll(); }, 1000);
    return () => { disposed = true; if (timer) clearTimeout(timer); };
  }, [projectPreflight?.result, projectOperationStatus]);

  const providerDisplayList = useMemo(() => {
    const itemList = providerReadErrorKind === "search" && providerReadError
      ? [...providerList]
      : providerList.filter((item) => [item.providerId, item.name, item.nameZh ?? "", item.baseUrl, ...item.models].join(" ").toLowerCase().includes(query.toLowerCase()));
    if (sort === "name") itemList.sort((left, right) => left.name.localeCompare(right.name));
    return itemList;
  }, [providerList, providerReadError, providerReadErrorKind, query, sort]);

  const discardDraft = () => {
    // 导航阻断器在状态批量刷新前同步运行，先更新标志可避免同一次确认重复弹窗。
    closeGuardRef.current.dirty = false;
    setProjectResolutionDirty(false);
    setDirty(false); setRoutingQueueDirty(false); setRoutingAliasDirty(false); setToolConfigDirty(false);
    setRoutingDraftVersion((version) => version + 1); setSnapshotResolutionList([]);
  };
  const leave = (action: () => void) => {
    if (busy) { setNotice("请等待当前操作完成。"); return; }
    if (!dirty) { action(); return; }
    setConfirm({ title: "丢弃未保存修改", description: "当前修改尚未保存，继续会丢弃草稿。", action: () => { if (closeGuardRef.current.busy) return; setConfirm(undefined); discardDraft(); action(); } });
  };
  const navigate = (key: PageKey, state?: RouteNavigationState) => { if (location.pathname === pagePathMap[key] && !state) return; leave(() => { setToolConfig(undefined); setToolConfigDirty(false); routerNavigate(pagePathMap[key], state ? { state } : undefined); }); };
  const exportProviders = async () => {
    setBusy(true);
    try {
      const snapshot = await api.exportProviders();
      const blob = new Blob([JSON.stringify(snapshot, null, 2)], { type: "application/json" });
      downloadBlob(blob, "agent-dock-providers.json");
      setNotice(`已导出 ${snapshot.providers.length} 个 Provider 快照；快照不含凭据。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const importProviders = async () => {
    const text = await new Promise<string | null>((resolve) => {
      const input = document.createElement("input");
      input.type = "file"; input.accept = ".json,application/json";
      input.onchange = () => { const file = input.files?.[0]; if (!file) { resolve(null); return; } void file.text().then(resolve).catch(() => resolve(null)); };
      input.click();
    });
    if (!text?.trim()) return;
    setBusy(true);
    try {
      const snapshot = JSON.parse(text) as ProviderExport;
      if (snapshot.format !== "agent-dock-provider-snapshot" || snapshot.version !== 1 || !Array.isArray(snapshot.providers)) throw new Error("Provider 快照格式无效");
      const result = await api.importProviders({ operationId: crypto.randomUUID(), snapshot, confirm: true });
      const page = await api.providers();
      setProviderList(page.items); setNextCursor(page.nextCursor); setProviderReadError(""); setProviderReadErrorKind("");
      setNotice(`已导入 ${result.importedList.length} 个 Provider，跳过 ${result.skippedCount} 个重复项。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const openProviderPresets = async () => {
    setBusy(true);
    try {
      setProviderPresetList(await api.providerPresets());
      setProviderPresetOpen(true);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const applyProviderPreset = async (preset: ProviderPreset): Promise<string | undefined> => {
    setBusy(true);
    try {
      const saved = await api.applyProviderPreset({ operationId: crypto.randomUUID(), presetId: preset.presetId, confirm: true });
      setProviderList((items) => [...items, saved]); setProviderReadError(""); setProviderReadErrorKind("");
      setProviderPresetOpen(false);
      setNotice(`${saved.name} 预设已保存；请在凭据面板中重新关联认证信息。`);
    } catch (error) { return errorMessage(error); }
    finally { setBusy(false); }
  };
  const deleteProvider = (item: Provider) => setConfirm({ title: `删除 ${item.name}`, description: "删除连接及其模型配置。工具、路由或项目仍在引用时，后端会阻止删除。", action: () => {
    setConfirm(undefined);
    const requestID = providerPageRequestIDRef.current + 1;
    providerPageRequestIDRef.current = requestID;
    setBusy(true);
    const operationID = crypto.randomUUID();
    void (async () => {
      try {
        await api.deleteProvider({ operationId: operationID, providerId: item.providerId, expectedRevision: item.revision, confirm: true });
        if (requestID !== providerPageRequestIDRef.current) return;
        setProviderList((itemList) => itemList.filter((old) => old.providerId !== item.providerId));
        const status = await api.operationStatus(operationID);
        if (requestID !== providerPageRequestIDRef.current) return;
        setNotice(status.cleanupStatus === "failed" ? "Provider 已删除，旧凭据待清理；下次启动将重试清理。" : "Provider 已删除。");
      } catch (error) {
        if (requestID === providerPageRequestIDRef.current) setNotice(`${errorMessage(error)}（操作 ID：${operationID}）`);
      }
      finally { if (requestID === providerPageRequestIDRef.current) setBusy(false); }
    })();
  } });
  const testProviderConnection = async (item: Provider) => {
    setBusy(true);
    try {
      const credentialStatus = item.authType === "custom_header" ? await api.credentialStatus(item.providerId) : undefined;
      const slot = credentialStatus?.slotList.find((candidate) => candidate.readable)?.slot ?? null;
      const result = await api.testProviderConnection({ providerId: item.providerId, expectedRevision: item.revision, timeoutSeconds: 15, credentialSlot: slot });
      setNotice(result.status === "reachable" ? `${item.name} 可访问（${result.statusCode ?? "无状态码"}，${result.latencyMs ?? "?"} ms）。` : `${item.name} 连接失败：${result.errorCode ?? "未知错误"}。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const loadMoreProviders = async () => {
    if (!nextCursor) return;
    const requestID = providerPageRequestIDRef.current + 1;
    providerPageRequestIDRef.current = requestID;
    setProviderReadError(""); setProviderReadErrorKind("");
    setBusy(true);
    try {
      const result = await api.providers(query || undefined, nextCursor);
      if (requestID !== providerPageRequestIDRef.current) return;
      setProviderList((itemList) => {
        const providerIDSet = new Set(itemList.map((item) => item.providerId.toLowerCase()));
        return [...itemList, ...result.items.filter((item) => !providerIDSet.has(item.providerId.toLowerCase()))];
      });
      setNextCursor(result.nextCursor); setProviderReadError(""); setProviderReadErrorKind("");
    } catch (error) {
      if (requestID === providerPageRequestIDRef.current) { const message = errorMessage(error); setProviderReadError(message); setProviderReadErrorKind("page"); setNotice(message); }
    } finally {
      if (requestID === providerPageRequestIDRef.current) setBusy(false);
    }
  };
  const searchProviders = async (nextQuery: string) => {
    setQuery(nextQuery);
    setProviderReadError(""); setProviderReadErrorKind("");
    const requestID = providerPageRequestIDRef.current + 1;
    providerPageRequestIDRef.current = requestID;
    if (!connected) return;
    try {
      const result = await api.providers(nextQuery || undefined);
      if (requestID !== providerPageRequestIDRef.current) return;
      setProviderList(result.items); setNextCursor(result.nextCursor); setProviderReadError(""); setProviderReadErrorKind("");
    } catch (error) {
      if (requestID === providerPageRequestIDRef.current) { const message = errorMessage(error); setProviderReadError(message); setProviderReadErrorKind("search"); setNotice(`Provider 搜索失败：${message}`); }
    }
  };
  const switchProvider = async (provider: Provider, toolId: ToolId) => {
    setBusy(true);
    try {
      const result = await api.providerSwitch(provider.providerId, toolId);
      const binding = await api.toolBinding(toolId);
      setToolBindingMap((items) => ({ ...items, [toolId]: binding }));
      setNotice(`${provider.name} 已切换为 ${toolId} 的当前 Provider（${result.status}）。`);
    } catch (error) {
      setNotice(`Provider 切换失败：${errorMessage(error)}`);
    } finally {
      setBusy(false);
    }
  };
  const readToolConfiguration = async (toolId: ToolId) => {
    setBusy(true);
    try {
      setToolConfig(await api.toolReadConfig(toolId));
    } catch (error) {
      setNotice(errorMessage(error));
    } finally {
      setBusy(false);
    }
  };
  const reorder = async (item: Provider, offset: number) => {
    const itemList = [...providerList].sort((left, right) => left.sortOrder - right.sortOrder);
    const index = itemList.findIndex((candidate) => candidate.providerId === item.providerId);
    const target = index + offset;
    if (target < 0 || target >= itemList.length) return;
    const [moved] = itemList.splice(index, 1);
    itemList.splice(target, 0, moved);
    setBusy(true);
    try { setProviderList(await api.reorderProviders(itemList.map((candidate) => ({ providerId: candidate.providerId, expectedRevision: candidate.revision })))); setNotice("顺序已保存。"); }
    catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const exportMcps = async () => {
    setBusy(true);
    try {
      const snapshot = await api.exportMcps();
      const blob = new Blob([JSON.stringify(snapshot, null, 2)], { type: "application/json" });
      downloadBlob(blob, "agent-dock-mcp.json");
      setNotice(`已导出 ${snapshot.mcpList.length} 个 MCP 快照；快照不含凭据值。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const importMcps = async () => {
    const text = await new Promise<string | null>((resolve) => {
      const input = document.createElement("input"); input.type = "file"; input.accept = ".json,application/json";
      input.onchange = () => { const file = input.files?.[0]; if (!file) { resolve(null); return; } void file.text().then(resolve).catch(() => resolve(null)); };
      input.click();
    });
    if (!text?.trim()) return;
    setBusy(true);
    try {
      const snapshot = JSON.parse(text) as McpExport;
      if (snapshot.format !== "agent-dock-mcp-snapshot" || snapshot.version !== 1 || !Array.isArray(snapshot.mcpList)) throw new Error("MCP 快照格式无效");
      const result = await api.importMcps({ operationId: crypto.randomUUID(), snapshot, confirm: true });
      const page = await api.mcps(); setMcpList(page.items); setMcpNextCursor(page.nextCursor); setMcpReadError(""); setMcpReadErrorKind("");
      setNotice(`已导入 ${result.importedList.length} 个 MCP，跳过 ${result.skippedCount} 个重复项。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const setMcpBindingsEnabled = async (item: Mcp, enabled: boolean) => {
    const bindingList = item.bindingList
      .filter((binding) => binding.enabled !== enabled)
      .map((binding) => ({ toolId: binding.toolId, expectedRevision: binding.revision }));
    if (!bindingList.length) {
      setNotice(`${item.name} 的工具绑定已经全部${enabled ? "启用" : "禁用"}。`);
      return;
    }
    const requestID = (mcpBindingRequestIDMapRef.current[item.mcpId] ?? 0) + 1;
    mcpBindingRequestIDMapRef.current[item.mcpId] = requestID;
    const pageRequestID = mcpPageRequestIDRef.current + 1;
    mcpPageRequestIDRef.current = pageRequestID;
    setBusy(true);
    try {
      const current = await api.setMcpBindingsEnabled({ operationId: crypto.randomUUID(), mcpId: item.mcpId, bindingList, enabled, confirm: true });
      if (requestID !== mcpBindingRequestIDMapRef.current[item.mcpId] || pageRequestID !== mcpPageRequestIDRef.current) return;
      setMcpList((items) => items.map((candidate) => candidate.mcpId === current.mcpId ? current : candidate));
      setNotice(`${current.name} 已${enabled ? "批量启用" : "批量禁用"}工具绑定。`);
    } catch (error) {
      if (requestID === mcpBindingRequestIDMapRef.current[item.mcpId] && pageRequestID === mcpPageRequestIDRef.current) setNotice(errorMessage(error));
    }
    finally {
      if (requestID === mcpBindingRequestIDMapRef.current[item.mcpId]) setBusy(false);
    }
  };
  const loadMoreMcps = async () => {
    if (!mcpNextCursor) return;
    const requestID = mcpPageRequestIDRef.current + 1;
    mcpPageRequestIDRef.current = requestID;
    setMcpReadError(""); setMcpReadErrorKind("");
    setBusy(true);
    try {
      const result = await api.mcps(mcpQuery || undefined, mcpNextCursor);
      if (requestID !== mcpPageRequestIDRef.current) return;
      setMcpList((items) => {
        const mcpIDSet = new Set(items.map((item) => item.mcpId.toLowerCase()));
        return [...items, ...result.items.filter((item) => !mcpIDSet.has(item.mcpId.toLowerCase()))];
      });
      setMcpNextCursor(result.nextCursor); setMcpReadError(""); setMcpReadErrorKind("");
    } catch (error) {
      if (requestID === mcpPageRequestIDRef.current) { const message = errorMessage(error); setMcpReadError(message); setMcpReadErrorKind("page"); setNotice(message); }
    } finally {
      if (requestID === mcpPageRequestIDRef.current) setBusy(false);
    }
  };
  const searchMcps = async (nextQuery: string) => {
    setMcpQuery(nextQuery);
    setMcpReadError(""); setMcpReadErrorKind("");
    const requestID = mcpPageRequestIDRef.current + 1;
    mcpPageRequestIDRef.current = requestID;
    if (!connected) return;
    try {
      const result = await api.mcps(nextQuery || undefined);
      if (requestID !== mcpPageRequestIDRef.current) return;
      setMcpList(result.items); setMcpNextCursor(result.nextCursor); setMcpReadError(""); setMcpReadErrorKind("");
    } catch (error) {
      if (requestID === mcpPageRequestIDRef.current) { const message = errorMessage(error); setMcpReadError(message); setMcpReadErrorKind("search"); setNotice(`MCP 搜索失败：${message}`); }
    }
  };
  const syncMcpBinding = (item: Mcp, toolId: Mcp["bindingList"][number]["toolId"]) => {
    leave(() => routerNavigate(pagePathMap.mcpSync + "?" + new URLSearchParams({ mcpId: item.mcpId, toolId })));
  };
  const deleteMcp = (item: Mcp) => setConfirm({ title: `删除 ${item.name}`, description: "删除 MCP 及其工具启用关系；工具原生文件不会被修改。", action: () => {
    setConfirm(undefined);
    const requestID = mcpPageRequestIDRef.current + 1;
    mcpPageRequestIDRef.current = requestID;
    setBusy(true);
    void api.deleteMcp(item.mcpId, item.revision)
      .then(() => {
        if (requestID !== mcpPageRequestIDRef.current) return;
        setMcpList((items) => items.filter((old) => old.mcpId !== item.mcpId)); setNotice("MCP 已删除。");
      })
      .catch((error: unknown) => { if (requestID === mcpPageRequestIDRef.current) setNotice(errorMessage(error)); })
      .finally(() => { if (requestID === mcpPageRequestIDRef.current) setBusy(false); });
  } });
  const setPromptBindingsEnabled = async (item: Prompt, enabled: boolean) => {
    const bindingList = item.bindingList
      .filter((binding) => binding.enabled !== enabled)
      .map((binding) => ({ toolId: binding.toolId, targetPath: binding.targetPath, expectedRevision: binding.revision }));
    if (!bindingList.length) {
      setNotice(`${item.name} 的工具绑定已经全部${enabled ? "启用" : "禁用"}。`);
      return;
    }
    const requestID = (promptBindingRequestIDMapRef.current[item.promptId] ?? 0) + 1;
    promptBindingRequestIDMapRef.current[item.promptId] = requestID;
    const pageRequestID = promptPageRequestIDRef.current + 1;
    promptPageRequestIDRef.current = pageRequestID;
    setBusy(true);
    try {
      const current = await api.setPromptBindingsEnabled({ operationId: crypto.randomUUID(), promptId: item.promptId, bindingList, enabled, confirm: true });
      if (requestID !== promptBindingRequestIDMapRef.current[item.promptId] || pageRequestID !== promptPageRequestIDRef.current) return;
      setPromptList((items) => items.map((candidate) => candidate.promptId === current.promptId ? current : candidate));
      setNotice(`${current.name} 已${enabled ? "批量启用" : "批量禁用"}工具绑定。`);
    } catch (error) {
      if (requestID === promptBindingRequestIDMapRef.current[item.promptId] && pageRequestID === promptPageRequestIDRef.current) setNotice(errorMessage(error));
    }
    finally {
      if (requestID === promptBindingRequestIDMapRef.current[item.promptId]) setBusy(false);
    }
  };
  const setToolMode = async (toolId: ToolId, binding: ToolBinding, mode: ToolMode) => {
    if (mode === binding.mode) return;
    const requestID = (toolModeRequestIDMapRef.current[toolId] ?? 0) + 1;
    toolModeRequestIDMapRef.current[toolId] = requestID;
    setBusy(true);
    const operationID = crypto.randomUUID();
    try {
      const result = await api.toolSetMode({
        operationId: operationID,
        toolId,
        expectedRevision: binding.revision,
        expectedFileHashes: [],
        intent: { kind: "set_mode", mode },
        confirm: true,
      });
      const refreshedBinding = await api.toolBinding(toolId);
      if (requestID !== toolModeRequestIDMapRef.current[toolId]) return;
      setToolBindingMap((items) => ({ ...items, [toolId]: refreshedBinding }));
      setNotice(`内部模式已提交（${result.status}）；原生工具文件仍待契约核实。`);
    } catch (error) {
      if (requestID === toolModeRequestIDMapRef.current[toolId]) setNotice(`${errorMessage(error)}${errorOperationID(error) ? `（操作 ID：${errorOperationID(error)}）` : ""}`);
    }
    finally { if (requestID === toolModeRequestIDMapRef.current[toolId]) setBusy(false); }
  };
  const exportPrompts = async () => {
    setBusy(true);
    try {
      const snapshot = await api.exportPrompts();
      const blob = new Blob([JSON.stringify(snapshot, null, 2)], { type: "application/json" });
      downloadBlob(blob, "agent-dock-prompts.json");
      setNotice(`已导出 ${snapshot.promptList.length} 个 Prompt 快照；正文不含凭据。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const importPrompts = async () => {
    const text = await new Promise<string | null>((resolve) => {
      const input = document.createElement("input"); input.type = "file"; input.accept = ".json,application/json";
      input.onchange = () => { const file = input.files?.[0]; if (!file) { resolve(null); return; } void file.text().then(resolve).catch(() => resolve(null)); };
      input.click();
    });
    if (!text?.trim()) return;
    setBusy(true);
    try {
      const snapshot = JSON.parse(text) as PromptExport;
      if (snapshot.format !== "agent-dock-prompt-snapshot" || snapshot.version !== 1 || !Array.isArray(snapshot.promptList)) throw new Error("Prompt 快照格式无效");
      const result = await api.importPrompts({ operationId: crypto.randomUUID(), snapshot, confirm: true });
      const page = await api.prompts(); setPromptList(page.items); setPromptNextCursor(page.nextCursor); setPromptReadError(""); setPromptReadErrorKind("");
      setNotice(`已导入 ${result.importedList.length} 个 Prompt，跳过 ${result.skippedCount} 个重复项。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const loadMorePrompts = async () => {
    if (!promptNextCursor) return;
    const requestID = promptPageRequestIDRef.current + 1;
    promptPageRequestIDRef.current = requestID;
    setPromptReadError(""); setPromptReadErrorKind("");
    setBusy(true);
    try {
      const result = await api.prompts(promptQuery || undefined, promptNextCursor);
      if (requestID !== promptPageRequestIDRef.current) return;
      setPromptList((items) => {
        const promptIDSet = new Set(items.map((item) => item.promptId.toLowerCase()));
        return [...items, ...result.items.filter((item) => !promptIDSet.has(item.promptId.toLowerCase()))];
      });
      setPromptNextCursor(result.nextCursor); setPromptReadError(""); setPromptReadErrorKind("");
    } catch (error) {
      if (requestID === promptPageRequestIDRef.current) { const message = errorMessage(error); setPromptReadError(message); setPromptReadErrorKind("page"); setNotice(message); }
    } finally {
      if (requestID === promptPageRequestIDRef.current) setBusy(false);
    }
  };
  const searchPrompts = async (nextQuery: string) => {
    setPromptQuery(nextQuery);
    setPromptReadError(""); setPromptReadErrorKind("");
    const requestID = promptPageRequestIDRef.current + 1;
    promptPageRequestIDRef.current = requestID;
    if (!connected) return;
    try {
      const result = await api.prompts(nextQuery || undefined);
      if (requestID !== promptPageRequestIDRef.current) return;
      setPromptList(result.items); setPromptNextCursor(result.nextCursor); setPromptReadError(""); setPromptReadErrorKind("");
    } catch (error) {
      if (requestID === promptPageRequestIDRef.current) { const message = errorMessage(error); setPromptReadError(message); setPromptReadErrorKind("search"); setNotice(`Prompt 搜索失败：${message}`); }
    }
  };
  const searchSkills = async (nextQuery: string) => {
    setSkillQuery(nextQuery);
    setSkillReadError(""); setSkillReadErrorKind("");
    const requestID = skillPageRequestIDRef.current + 1;
    skillPageRequestIDRef.current = requestID;
    if (!connected) return;
    try {
      const result = await api.skills(nextQuery || undefined);
      if (requestID !== skillPageRequestIDRef.current) return;
      setSkillList(result.items); setSkillNextCursor(result.nextCursor ?? null); setSkillReadError(""); setSkillReadErrorKind("");
    } catch (error) {
      if (requestID === skillPageRequestIDRef.current) { const message = errorMessage(error); setSkillReadError(message); setSkillReadErrorKind("search"); setNotice(`Skill 搜索失败：${message}`); }
    }
  };
  const searchProjects = async (nextQuery: string) => {
    setProjectQuery(nextQuery);
    setProjectReadError(""); setProjectReadErrorKind("");
    const requestID = projectPageRequestIDRef.current + 1;
    projectPageRequestIDRef.current = requestID;
    if (!connected) return;
    try {
      const result = await api.projects(nextQuery || undefined);
      if (requestID !== projectPageRequestIDRef.current) return;
      setProjectList(result.items); setProjectNextCursor(result.nextCursor ?? null); setProjectReadError(""); setProjectReadErrorKind("");
    } catch (error) {
      if (requestID === projectPageRequestIDRef.current) { const message = errorMessage(error); setProjectReadError(message); setProjectReadErrorKind("search"); setNotice(`项目搜索失败：${message}`); }
    }
  };
  const loadMoreSkills = async () => {
    if (!skillNextCursor) return;
    const requestID = skillPageRequestIDRef.current + 1;
    skillPageRequestIDRef.current = requestID;
    setSkillReadError(""); setSkillReadErrorKind("");
    setBusy(true);
    try {
      const result = await api.skills(skillQuery || undefined, skillNextCursor);
      if (requestID !== skillPageRequestIDRef.current) return;
      setSkillList((items) => {
        const skillIDSet = new Set(items.map((item) => item.skillId.toLowerCase()));
        return [...items, ...result.items.filter((item) => !skillIDSet.has(item.skillId.toLowerCase()))];
      });
      setSkillNextCursor(result.nextCursor ?? null); setSkillReadError(""); setSkillReadErrorKind("");
    } catch (error) {
      if (requestID === skillPageRequestIDRef.current) { const message = errorMessage(error); setSkillReadError(message); setSkillReadErrorKind("page"); setNotice(`Skill 分页读取失败：${message}`); }
    } finally {
      if (requestID === skillPageRequestIDRef.current) setBusy(false);
    }
  };
  const loadMoreProjects = async () => {
    if (!projectNextCursor) return;
    const requestID = projectPageRequestIDRef.current + 1;
    projectPageRequestIDRef.current = requestID;
    setProjectReadError(""); setProjectReadErrorKind("");
    setBusy(true);
    try {
      const result = await api.projects(projectQuery || undefined, projectNextCursor);
      if (requestID !== projectPageRequestIDRef.current) return;
      setProjectList((items) => {
        const projectIDSet = new Set(items.map((item) => item.projectId.toLowerCase()));
        return [...items, ...result.items.filter((item) => !projectIDSet.has(item.projectId.toLowerCase()))];
      });
      setProjectNextCursor(result.nextCursor ?? null); setProjectReadError(""); setProjectReadErrorKind("");
    } catch (error) {
      if (requestID === projectPageRequestIDRef.current) { const message = errorMessage(error); setProjectReadError(message); setProjectReadErrorKind("page"); setNotice(`项目分页读取失败：${message}`); }
    } finally {
      if (requestID === projectPageRequestIDRef.current) setBusy(false);
    }
  };
  const scanSkills = async () => {
    setBusy(true);
    try {
      const result = await api.scanSkills();
      const page = await api.skills();
      setSkillList(page.items); setSkillNextCursor(page.nextCursor ?? null); setSkillReadError(""); setSkillReadErrorKind("");
      setSkillScanIssues(result.issueList);
      setNotice(`已扫描本地 Skills：发现 ${result.discoveredCount} 个，更新 ${result.updatedCount} 个，${result.issueList.length ? `发现 ${result.issueList.length} 个问题` : "未发现结构问题"}。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const refreshSkillsAfterChange = async () => {
    const requestID = ++skillPageRequestIDRef.current;
    try {
      const skillPage = await api.skills(skillQuery || undefined);
      if (requestID !== skillPageRequestIDRef.current) return;
      setSkillList(skillPage.items); setSkillNextCursor(skillPage.nextCursor ?? null); setSkillReadError(""); setSkillReadErrorKind("");
    } catch (error) {
      if (requestID === skillPageRequestIDRef.current) setNotice(`操作已完成，列表刷新失败：${errorMessage(error)}`);
    }
  };
  const searchRemoteSkills = async (page = 1) => {
    const query = remoteSkillQuery.trim();
    if (!query) { setNotice("请输入 GitHub Skill 搜索关键词。"); return; }
    const requestID = ++remoteSkillRequestIDRef.current;
    setBusy(true);
    setRemoteSkillError("");
    try {
      const result = await api.searchSkillsRemote(query, page, remoteSkillSource);
      if (requestID !== remoteSkillRequestIDRef.current) return;
      setRemoteSkillError("");
      setRemoteSkillFailedPage(null);
      setRemoteSkillResult((current) => {
        if (page === 1 || !current || current.query !== result.query || current.source !== result.source) return result;
        const existingIDSet = new Set(current.candidateList.map((candidate) => candidate.repositoryId));
        return { ...result, candidateList: [...current.candidateList, ...result.candidateList.filter((candidate) => !existingIDSet.has(candidate.repositoryId))] };
      });
      setRemoteSkillPage(page);
    } catch (error) {
      if (requestID === remoteSkillRequestIDRef.current) {
        const message = `${remoteSkillSource === "skills_sh" ? "skills.sh" : "GitHub"} 搜索失败：${errorMessage(error)}`;
        setRemoteSkillError(message);
        setRemoteSkillFailedPage(page);
        setNotice(message);
      }
    } finally {
      if (requestID === remoteSkillRequestIDRef.current) setBusy(false);
    }
  };
  const clearRemoteSkills = () => { remoteSkillRequestIDRef.current += 1; setRemoteSkillResult(undefined); setRemoteSkillError(""); setRemoteSkillFailedPage(null); setRemoteSkillPage(1); };
  const changeRemoteSkillSource = (source: "github" | "skills_sh") => { remoteSkillRequestIDRef.current += 1; setRemoteSkillSource(source); setRemoteSkillResult(undefined); setRemoteSkillError(""); setRemoteSkillFailedPage(null); setRemoteSkillPage(1); };
  const setSkillBindingsEnabled = async (item: Skill, enabled: boolean) => {
    const bindingList = item.bindingList
      .filter((binding) => binding.enabled !== enabled)
      .map((binding) => ({ toolId: binding.toolId, targetPath: binding.targetPath, expectedRevision: binding.revision }));
    if (!bindingList.length) {
      setNotice(`${item.name} 的工具绑定已经全部${enabled ? "启用" : "禁用"}。`);
      return;
    }
    const requestID = (skillBindingRequestIDMapRef.current[item.skillId] ?? 0) + 1;
    skillBindingRequestIDMapRef.current[item.skillId] = requestID;
    const pageRequestID = skillPageRequestIDRef.current + 1;
    skillPageRequestIDRef.current = pageRequestID;
    setBusy(true);
    try {
      const current = await api.setSkillBindingsEnabled({ operationId: crypto.randomUUID(), skillId: item.skillId, bindingList, enabled, confirm: true });
      if (requestID !== skillBindingRequestIDMapRef.current[item.skillId] || pageRequestID !== skillPageRequestIDRef.current) return;
      setSkillList((items) => items.map((candidate) => candidate.skillId === current.skillId ? current : candidate));
      setNotice(`${current.name} 已${enabled ? "批量启用" : "批量禁用"}工具绑定。`);
    } catch (error) {
      if (requestID === skillBindingRequestIDMapRef.current[item.skillId] && pageRequestID === skillPageRequestIDRef.current) setNotice(errorMessage(error));
    }
    finally {
      if (requestID === skillBindingRequestIDMapRef.current[item.skillId]) setBusy(false);
    }
  };
  const toggleSkillBinding = async (item: Skill, binding: Skill["bindingList"][number]) => {
    const requestID = (skillBindingRequestIDMapRef.current[item.skillId] ?? 0) + 1;
    skillBindingRequestIDMapRef.current[item.skillId] = requestID;
    const pageRequestID = skillPageRequestIDRef.current + 1;
    skillPageRequestIDRef.current = pageRequestID;
    setBusy(true);
    try {
      const saved = await api.setSkillEnabled({ operationId: crypto.randomUUID(), skillId: item.skillId, toolId: binding.toolId, targetPath: binding.targetPath, expectedRevision: binding.revision, enabled: !binding.enabled, confirm: true });
      if (requestID !== skillBindingRequestIDMapRef.current[item.skillId] || pageRequestID !== skillPageRequestIDRef.current) return;
      setSkillList((items) => items.map((candidate) => candidate.skillId === saved.skillId ? saved : candidate));
    } catch (error) {
      if (requestID === skillBindingRequestIDMapRef.current[item.skillId] && pageRequestID === skillPageRequestIDRef.current) setNotice(errorMessage(error));
    }
    finally {
      if (requestID === skillBindingRequestIDMapRef.current[item.skillId]) setBusy(false);
    }
  };
  const deletePrompt = (item: Prompt) => setConfirm({ title: `删除 ${item.name}`, description: "删除 Prompt 正文和工具绑定；工具原生文件不会被修改。", action: () => {
    setConfirm(undefined);
    const requestID = promptPageRequestIDRef.current + 1;
    promptPageRequestIDRef.current = requestID;
    setBusy(true);
    void api.deletePrompt(item.promptId, item.revision)
      .then(() => {
        if (requestID !== promptPageRequestIDRef.current) return;
        setPromptList((items) => items.filter((old) => old.promptId !== item.promptId)); setNotice("Prompt 已删除。");
      })
      .catch((error: unknown) => { if (requestID === promptPageRequestIDRef.current) setNotice(errorMessage(error)); })
      .finally(() => { if (requestID === promptPageRequestIDRef.current) setBusy(false); });
  } });
  const refreshSessionFiles = async () => {
    if (sessionFileBusyRef.current || !connected) return;
    const requestID = sessionFileRequestIDRef.current + 1;
    sessionFileRequestIDRef.current = requestID;
    sessionFileBusyRef.current = true;
    setSessionFileReadState({ phase: "loading" });
    try {
      const report = await api.sessionDiscoveryReport();
      if (requestID !== sessionFileRequestIDRef.current) return;
      setSessionFileList(report.fileList);
      setHasSessionFileResults(true);
      setSessionFileReadState({ phase: "idle", failureList: report.failureList });
    } catch (error) {
      if (requestID === sessionFileRequestIDRef.current) setSessionFileReadState({ phase: "failed", message: errorMessage(error) });
    } finally {
      if (requestID === sessionFileRequestIDRef.current) sessionFileBusyRef.current = false;
    }
  };
  const searchSessions = async (query: Partial<SessionQuery>) => {
    if (sessionReadBusyRef.current) return;
    const requestID = sessionQueryRequestIDRef.current + 1;
    sessionQueryRequestIDRef.current = requestID;
    sessionReadBusyRef.current = true;
    sessionRetryQueryRef.current = query;
    // 显式重试也同步表单，避免用户修改草稿后误认重试的是新条件。
    setSessionFilterQuery({ ...query });
    setSessionReadState({ phase: "searching" });
    try {
      const result = await api.sessions(query);
      if (requestID !== sessionQueryRequestIDRef.current) return;
      setSessionList(result.items);
      setSessionNextCursor(result.nextCursor);
      setSessionAppliedQuery(query);
      setSelectedSessionIDSet(new Set());
      setHasSessionResults(true);
      setSessionReadState({ phase: "idle" });
    } catch (error) {
      if (requestID === sessionQueryRequestIDRef.current) setSessionReadState({ phase: "failed", kind: "search", message: errorMessage(error) });
    } finally {
      if (requestID === sessionQueryRequestIDRef.current) sessionReadBusyRef.current = false;
    }
  };
  const loadMoreSessions = async () => {
    if (!sessionNextCursor || sessionReadBusyRef.current || (sessionReadState.phase === "failed" && sessionReadState.kind === "search")) return;
    const requestID = sessionQueryRequestIDRef.current + 1;
    sessionQueryRequestIDRef.current = requestID;
    sessionReadBusyRef.current = true;
    setSessionReadState({ phase: "loading_more" });
    try {
      const result = await api.sessions({ ...sessionAppliedQuery, cursor: sessionNextCursor });
      if (requestID !== sessionQueryRequestIDRef.current) return;
      setSessionList((itemList) => [...new Map([...itemList, ...result.items].map((item) => [item.sessionId, item])).values()]);
      setSessionNextCursor(result.nextCursor);
      setSessionReadState({ phase: "idle" });
    } catch (error) {
      if (requestID === sessionQueryRequestIDRef.current) setSessionReadState({ phase: "failed", kind: "more", message: errorMessage(error) });
    } finally {
      if (requestID === sessionQueryRequestIDRef.current) sessionReadBusyRef.current = false;
    }
  };
  const deleteSelectedSessions = () => {
    const sessionIDList = [...selectedSessionIDSet];
    if (!sessionIDList.length) return;
    if (sessionIDList.length > 200) { setNotice("单次最多删除 200 个会话索引，请调整选择。"); return; }
    leave(() => routerNavigate(sessionDeleteSelectionPath(sessionIDList)));
  };
  const exportProjects = async () => {
    setBusy(true);
    try {
      const snapshot = await api.exportProjects();
      const blob = new Blob([JSON.stringify(snapshot, null, 2)], { type: "application/json" });
      downloadBlob(blob, "agent-dock-projects.json");
      setNotice(`已导出 ${snapshot.projectList.length} 个项目快照。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const importProjects = async () => {
    const text = await new Promise<string | null>((resolve) => {
      const input = document.createElement("input"); input.type = "file"; input.accept = ".json,application/json";
      input.onchange = () => { const file = input.files?.[0]; if (!file) { resolve(null); return; } void file.text().then(resolve).catch(() => resolve(null)); };
      input.click();
    });
    if (!text?.trim()) return;
    setBusy(true);
    try {
      const snapshot = JSON.parse(text) as ProjectExport;
      if (snapshot.format !== "agent-dock-project-snapshot" || ![1, 2, 3].includes(snapshot.version) || !Array.isArray(snapshot.projectList)) throw new Error("项目快照格式无效");
      const result = await api.importProjects({ operationId: crypto.randomUUID(), snapshot, confirm: true });
      const page = await api.projects(); setProjectList(page.items); setProjectNextCursor(page.nextCursor ?? null); setProjectReadError(""); setProjectReadErrorKind("");
      setNotice(`已导入 ${result.importedList.length} 个项目，跳过 ${result.skippedCount} 个重复项。`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const previewProjectApply = async (item: Project) => {
    if (busy || projectApplySubmittingRef.current) return;
    if (!Number.isSafeInteger(item.revision) || item.revision < 0) { setNotice("项目版本无效，请刷新项目列表后重新预检。"); return; }
    const requestID = ++projectOperationRequestIDRef.current;
    setBusy(true);
    try {
      const operationID = crypto.randomUUID();
      const result = await api.applyProject({ operationId: operationID, projectId: item.projectId, snapshotId: item.snapshotId, expectedProjectRevision: item.revision, conflictPolicy: "preview_only", confirm: true });
      if (requestID !== projectOperationRequestIDRef.current) return;
      if (result.operationId !== operationID || result.projectId !== item.projectId || result.snapshotId !== item.snapshotId || result.status !== "preview") throw new Error("项目预检回执归属无效，请重新预检。");
      projectApplyRequestRef.current = undefined; setProjectApplyError("");
      setProjectPreflight({ project: item, result }); setProjectOperationStatus(undefined);
      const conflictCount = result.conflictList.length + result.toolConflictList.length;
      setNotice(conflictCount ? `${item.name} 预检发现 ${conflictCount} 个资源或工具版本冲突。` : `${item.name} 预检通过；原生工具投影仍需契约核实。`);
    } catch (error) { if (requestID === projectOperationRequestIDRef.current) setNotice(errorMessage(error)); }
    finally { if (requestID === projectOperationRequestIDRef.current) setBusy(false); }
  };
  const createDatabaseBackup = async () => {
    const requestID = backupOperationRequestIDRef.current + 1;
    backupOperationRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const backup = await api.createBackup();
      if (requestID !== backupOperationRequestIDRef.current) return;
      setBackupList((items) => [backup, ...items]); setBackupStorageUsage(await api.backupStorageUsage()); setNotice("数据库一致性恢复点已创建。");
    }
    catch (error) { if (requestID === backupOperationRequestIDRef.current) setNotice(errorMessage(error)); }
    finally { if (requestID === backupOperationRequestIDRef.current) setBusy(false); }
  };
  const cleanupDatabaseBackups = async () => {
    const requestID = backupOperationRequestIDRef.current + 1;
    backupOperationRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const request = { operationId: crypto.randomUUID(), confirm: true };
      const [databaseResult, toolResult] = await Promise.all([api.cleanupBackups(request), api.cleanupToolBackups(request)]);
      const [page, storageUsage, pendingOperations] = await Promise.all([api.backups(), api.backupStorageUsage(), api.backupPendingOperations()]);
      if (requestID !== backupOperationRequestIDRef.current) return;
      setBackupList(page.items); setBackupStorageUsage(storageUsage); setBackupPendingOperationList(pendingOperations);
      setNotice(`已清理 ${databaseResult.removedCount} 个数据库恢复点和 ${toolResult.removedCount} 个工具恢复点，保留 ${databaseResult.protectedCount + toolResult.protectedCount} 个受保护项。`);
    }
    catch (error) { if (requestID === backupOperationRequestIDRef.current) setNotice(errorMessage(error)); }
    finally { if (requestID === backupOperationRequestIDRef.current) setBusy(false); }
  };
  const refreshBackupOperations = async () => {
    if (!api.isDesktop()) { setNotice("请通过 Tauri 桌面程序打开，以读取实际本地数据。"); return; }
    const requestID = backupOperationRequestIDRef.current + 1;
    backupOperationRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const pendingOperations = await api.backupPendingOperations();
      if (requestID !== backupOperationRequestIDRef.current) return;
      setBackupPendingOperationList(pendingOperations);
      setNotice("待处理备份操作状态已更新。");
    } catch (error) {
      if (requestID !== backupOperationRequestIDRef.current) return;
      setNotice(`待处理备份操作读取失败：${errorMessage(error)}`);
    } finally {
      if (requestID === backupOperationRequestIDRef.current) setBusy(false);
    }
  };
  const refreshToolPendingOperations = async () => {
    if (!api.isDesktop()) { setNotice("请通过 Tauri 桌面程序打开，以读取实际本地数据。"); return; }
    const requestID = toolPendingRequestIDRef.current + 1;
    toolPendingRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const pendingOperations = await api.toolPendingOperations();
      if (requestID !== toolPendingRequestIDRef.current) return;
      setToolPendingOperationList(pendingOperations);
      setNotice("待恢复工具配置状态已更新。");
    } catch (error) {
      if (requestID !== toolPendingRequestIDRef.current) return;
      setNotice(`待恢复工具配置读取失败：${errorMessage(error)}`);
    } finally {
      if (requestID === toolPendingRequestIDRef.current) setBusy(false);
    }
  };
  const saveSettings = async (patch: Omit<SettingsView, "revision">) => {
    if (!settings) return;
    const requestID = settingsRequestIDRef.current + 1;
    settingsRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const saved = await api.saveSettings({ operationId: crypto.randomUUID(), expectedRevision: settings.revision, patch, confirm: true });
      if (requestID !== settingsRequestIDRef.current) return;
      setSettings(saved); setSettingsReadError("");
      const status = await api.runtime();
      if (requestID !== settingsRequestIDRef.current) return;
      setRuntime(status); setDirty(false); setNotice("设置已保存，备份策略将在桌面后台执行。");
    } catch (error) {
      if (requestID === settingsRequestIDRef.current) setNotice(errorMessage(error));
    } finally {
      if (requestID === settingsRequestIDRef.current) setBusy(false);
    }
  };
  const saveRouting = async (patch: Omit<RoutingConfig, "toolId" | "revision">) => {
    if (!routingConfig) return;
    const requestID = routingOperationRequestIDRef.current + 1;
    routingOperationRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const saved = await api.saveRoutingConfig({ operationId: crypto.randomUUID(), toolId: routingTool, expectedRevision: routingConfig.revision, patch, confirm: true });
      if (requestID !== routingOperationRequestIDRef.current) return;
      setRoutingConfig(saved); setDirty(false); setNotice("路由策略已保存到本地数据库。");
    }
    catch (error) { if (requestID === routingOperationRequestIDRef.current) setNotice(errorMessage(error)); }
    finally { if (requestID === routingOperationRequestIDRef.current) setBusy(false); }
  };
  const toggleRouting = async () => {
    if (!routingConfig) return;
    const requestID = routingOperationRequestIDRef.current + 1;
    routingOperationRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const request = { operationId: crypto.randomUUID(), toolId: routingTool, expectedRevision: routingConfig.revision, action: runtime?.listening ? "stop" as const : "start" as const, confirm: true };
      if (runtime?.listening) await api.routingStop(request); else await api.routingStart(request);
      const status = await api.runtime();
      if (requestID !== routingOperationRequestIDRef.current) return;
      setRuntime(status); setNotice(status.listening ? status.activeTools.length ? `本地回环路由已监听，已启用工具：${status.activeTools.join("、")}。` : "本地回环路由已监听，当前没有已启用的工具路径。" : "本地回环路由已停止。");
    } catch (error) { if (requestID === routingOperationRequestIDRef.current) setNotice(errorMessage(error)); }
    finally { if (requestID === routingOperationRequestIDRef.current) setBusy(false); }
  };
  const filterUsage = async () => {
    const requestID = usageQueryRequestIDRef.current + 1;
    usageQueryRequestIDRef.current = requestID;
    setUsageQueryError("");
    const fromUtc = usageFromDate ? Date.parse(`${usageFromDate}T00:00:00Z`) : null;
    const toUtc = usageToDate ? Date.parse(`${usageToDate}T23:59:59.999Z`) : null;
    if (fromUtc !== null && toUtc !== null && fromUtc > toUtc) {
      setUsageValidation("开始日期不能晚于结束日期。");
      return;
    }
    setUsageValidation("");
    setUsageDetailError("");
    const query: Partial<UsageQuery> = {
      tool: usageTool || null, providerId: usageProviderID || null, modelId: usageModelID.trim() || null, dataSource: usageDataSource || null,
      fromUtc,
      toUtc,
    };
    setBusy(true);
    try {
      const [summary, trend, details] = await Promise.all([api.usageSummary(query), api.usageTrend(query), api.usageDetails(query)]);
      if (requestID !== usageQueryRequestIDRef.current) return;
      setUsageSummary(summary); setUsageTrend(trend); setUsageDetailList(details.items); setUsageDetailNextCursor(details.nextCursor ?? null); setUsageDetailError("");
      setUsageAppliedQuery(query); setUsageQueryError("");
      setUsageFilterLabel([usageTool || "全部工具", usageDataSource === "routing" ? "本地路由" : usageDataSource === "claude_session" ? "Claude 会话" : usageDataSource === "codex_session" ? "Codex 会话" : usageDataSource === "gemini_session" ? "Gemini 会话" : "全部来源", providerList.find((provider) => provider.providerId === usageProviderID)?.name || "全部 Provider", usageModelID.trim() || "全部模型", `${usageFromDate || "不限开始"} ～ ${usageToDate || "不限结束"}（UTC）`].join(" · "));
    } catch (error) { if (requestID === usageQueryRequestIDRef.current) { const message = errorMessage(error); setUsageQueryError(message); setNotice(message); } }
    finally { if (requestID === usageQueryRequestIDRef.current) setBusy(false); }
  };
  const loadMoreUsage = async () => {
    if (!usageDetailNextCursor) return;
    const requestID = usageQueryRequestIDRef.current + 1;
    usageQueryRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const result = await api.usageDetails({ ...usageAppliedQuery, cursor: usageDetailNextCursor });
      if (requestID !== usageQueryRequestIDRef.current) return;
      setUsageDetailList((items) => {
        const attemptIDSet = new Set(items.map((item) => item.attemptId.toLowerCase()));
        return [...items, ...result.items.filter((item) => !attemptIDSet.has(item.attemptId.toLowerCase()))];
      });
      setUsageDetailNextCursor(result.nextCursor ?? null); setUsageDetailError("");
    } catch (error) {
      if (requestID === usageQueryRequestIDRef.current) { const message = errorMessage(error); setUsageDetailError(message); setNotice(message); }
    } finally {
      if (requestID === usageQueryRequestIDRef.current) setBusy(false);
    }
  };
  const previewProjectResolutions = async (resolutionList: import("/src/api").ProjectConflictResolution[]) => {
    if (busy || projectApplySubmittingRef.current || projectApplyRequestRef.current || !projectPreflight || projectPreflight.result.status !== "preview") return;
    if (!Number.isSafeInteger(projectPreflight.project.revision) || projectPreflight.project.revision < 0) { setProjectApplyError("项目版本无效，请刷新列表后重新预检。"); return; }
    const currentStateHash = projectPreflight.result.configurationDiff?.currentStateHash;
    if (!currentStateHash || !/^[a-f0-9]{64}$/.test(currentStateHash)) { setProjectApplyError("预检摘要无效，请重新预检。"); return; }
    projectApplySubmittingRef.current = true;
    const requestID = ++projectOperationRequestIDRef.current;
    const request = { operationId: crypto.randomUUID(), projectId: projectPreflight.project.projectId, snapshotId: projectPreflight.project.snapshotId, expectedProjectRevision: projectPreflight.project.revision, expectedCurrentStateHash: currentStateHash, resolutionList, conflictPolicy: "preview_only", confirm: true } satisfies import("/src/api").ProjectApplyRequest;
    setBusy(true); setProjectApplyError("");
    try {
      const result = await api.applyProject(request);
      if (requestID !== projectOperationRequestIDRef.current) return;
      if (result.operationId !== request.operationId || result.projectId !== request.projectId || result.snapshotId !== request.snapshotId || result.status !== "preview" || !result.resolutionsReviewed || result.configurationDiff?.currentStateHash !== currentStateHash || JSON.stringify(result.resolutionList) !== JSON.stringify(resolutionList)) throw new Error("冲突处理预检回执不匹配，请重新预览处理结果。");
      setProjectPreflight((current) => current ? { ...current, result } : current);
      setNotice("冲突处理预检完成，请核对处理后差异再确认。");
    } catch (error) { if (requestID === projectOperationRequestIDRef.current) setProjectApplyError(errorMessage(error)); }
    finally { projectApplySubmittingRef.current = false; if (requestID === projectOperationRequestIDRef.current) setBusy(false); }
  };
  const applyProjectSnapshot = async () => {
    if (busy || projectApplySubmittingRef.current || !projectPreflight || projectPreflight.result.status !== "preview") return;
    const hasConflicts = projectPreflight.result.conflictList.length > 0 || projectPreflight.result.toolConflictList.length > 0;
    if (hasConflicts && (!projectPreflight.result.resolutionsReviewed || !projectPreflight.result.resolutionList?.length)) return;
    if (!Number.isSafeInteger(projectPreflight.project.revision) || projectPreflight.project.revision < 0) { setProjectApplyError("项目版本无效，请刷新项目列表后重新预检。"); return; }
    const currentStateHash = projectPreflight.result.configurationDiff?.currentStateHash;
    if (!currentStateHash || !/^[a-f0-9]{64}$/.test(currentStateHash)) { setProjectApplyError("预检未包含有效配置差异，请关闭后重新预检。"); return; }
    projectApplySubmittingRef.current = true;
    // 决议与完整观察在确认期间冻结，新增冲突整批拒绝；重试继续使用原请求。
    const request = projectApplyRequestRef.current ?? {
      operationId: crypto.randomUUID(), projectId: projectPreflight.project.projectId,
      snapshotId: projectPreflight.project.snapshotId, expectedProjectRevision: projectPreflight.project.revision,
      expectedCurrentStateHash: currentStateHash,
      resolutionList: hasConflicts ? projectPreflight.result.resolutionList : undefined,
      conflictPolicy: hasConflicts ? "ask_each" : "replace_local", confirm: true,
    } satisfies import("/src/api").ProjectApplyRequest;
    projectApplyRequestRef.current = request;
    const requestID = projectOperationRequestIDRef.current + 1;
    projectOperationRequestIDRef.current = requestID;
    setBusy(true); setProjectApplyError("");
    try {
      const result = await api.applyProject(request);
      if (requestID !== projectOperationRequestIDRef.current) return;
      if (result.operationId !== request.operationId || result.projectId !== request.projectId || result.snapshotId !== request.snapshotId || !["committed", "committed_pending_native_projection"].includes(result.status)) throw new Error("项目应用回执归属或状态无效；结果尚未确认，请重试原操作。");
      setProjectPreflight((current) => current ? { ...current, result } : current);
      try {
        const status = await api.operationStatus(result.operationId);
        if (requestID === projectOperationRequestIDRef.current) setProjectOperationStatus(status);
      } catch { if (requestID === projectOperationRequestIDRef.current) setProjectOperationStatus(undefined); }
      setNotice(result.nativeProjectionPending ? "项目内部绑定已切换；原生工具文件投影仍待版本契约核实。" : "项目配置已应用。" );
    } catch (error) { if (requestID === projectOperationRequestIDRef.current) { const message = errorMessage(error); setProjectApplyError(message); setNotice(message); } }
    finally { projectApplySubmittingRef.current = false; if (requestID === projectOperationRequestIDRef.current) setBusy(false); }
  };
  const syncSkillBinding = (item: Skill, binding: Skill["bindingList"][number]) => {
    const query = new URLSearchParams({ skillId: item.skillId, toolId: binding.toolId, targetPath: binding.targetPath });
    leave(() => routerNavigate(`${pagePathMap.skillSync}?${query}`));
  };
  const refreshProjectOperation = async () => {
    const operationID = projectPreflight?.result.operationId;
    if (!operationID) return;
    const requestID = projectOperationRequestIDRef.current + 1;
    projectOperationRequestIDRef.current = requestID;
    setBusy(true);
    try {
      const status = await api.operationStatus(operationID);
      if (requestID !== projectOperationRequestIDRef.current) return;
      setProjectOperationStatus(status); setNotice("项目应用操作状态已刷新。");
    } catch (error) { if (requestID === projectOperationRequestIDRef.current) setNotice(errorMessage(error)); }
    finally { if (requestID === projectOperationRequestIDRef.current) setBusy(false); }
  };
  const rollbackProjectSnapshot = async () => {
    const operationID = projectPreflight?.result.operationId;
    if (!operationID) return;
    setBusy(true);
    try {
      const result = await api.rollbackProjectApply(operationID);
      setNotice(`项目内部绑定已回滚：工具 ${result.restoredToolCount} 个、资源 ${result.restoredResourceCount} 个。原生工具文件仍未写入。`);
      setProjectPreflight(undefined); setProjectOperationStatus(undefined); await refresh();
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const refreshPendingProjectApplies = async (announce = true) => {
    const requestID = pendingProjectApplyRequestIDRef.current + 1;
    pendingProjectApplyRequestIDRef.current = requestID;
    try {
      const pendingList = await api.pendingProjectApplies();
      if (requestID !== pendingProjectApplyRequestIDRef.current) return;
      setProjectPendingApplyList(pendingList);
      if (announce) setNotice(pendingList.length ? `发现 ${pendingList.length} 个待处理项目应用。` : "当前没有待处理项目应用。");
    } catch (error) {
      if (requestID === pendingProjectApplyRequestIDRef.current) { setProjectPendingApplyList([]); setNotice(`待处理项目应用读取失败：${errorMessage(error)}`); }
    }
  };
  const rollbackPendingProjectApply = async (item: ProjectPendingApplyView) => {
    setBusy(true);
    try {
      const result = await api.rollbackProjectApply(item.operation.operationId);
      setNotice(`项目「${item.projectName}」已回滚内部绑定：工具 ${result.restoredToolCount} 个、资源 ${result.restoredResourceCount} 个。原生工具文件仍未写入。`);
      await refreshPendingProjectApplies(false);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const previewDeepLink = async () => {
    if (!deepLinkURL.trim()) { setNotice("请粘贴 agent-dock 深度链接。"); return; }
    setBusy(true);
    try { setDeepLinkPreview(await api.deepLinkPreview(deepLinkURL.trim())); }
    catch (error) { setDeepLinkPreview(undefined); setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const importDeepLink = async () => {
    if (!deepLinkPreview?.operationId || deepLinkPreview.action !== "import") return;
    setBusy(true);
    try {
      await api.deepLinkImport(deepLinkPreview.operationId, deepLinkURL.trim());
      setDeepLinkPreview(undefined); setDeepLinkURL(""); await refresh();
      setNotice("深度链接内容已确认并导入。重复使用同一 nonce 会被拒绝。");
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const exportConfigSnapshot = async () => {
    setSnapshotAction("export");
    setBusy(true);
    try {
      const snapshot = await api.exportSnapshot();
      downloadBlob(
        new Blob([base64ToArrayBuffer(snapshot.archiveBase64)], { type: "application/zip" }),
        `agent-dock-${new Date().toISOString().slice(0, 10)}.adsn.zip`,
      );
      setNotice("配置快照已导出。快照不包含凭据正文、密钥链引用或设备绝对路径。");
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); setSnapshotAction(undefined); }
  };
  const previewConfigSnapshot = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) return;
    setSnapshotImportDraft(undefined); setSnapshotImportPreview(undefined); setSnapshotResolutionList([]); setSnapshotOperationStatus(undefined);
    setSnapshotImportFileName(file.name);
    if (file.size > 16 * 1024 * 1024) { setNotice("配置快照不能超过 16 MiB。"); return; }
    setSnapshotAction("preview");
    setBusy(true);
    try {
      const archiveBuffer = await file.arrayBuffer();
      const archiveBytes = new Uint8Array(archiveBuffer);
      const digest = await crypto.subtle.digest("SHA-256", archiveBuffer);
      const archiveSha256 = [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
      const archiveBase64 = bytesToBase64(archiveBytes);
      const operationId = crypto.randomUUID();
      const result = await api.importSnapshot({ operationId, archiveBase64, archiveSha256, conflictPolicy: "preview_only", previewOnly: true, confirm: true });
      setSnapshotImportDraft({ archiveBase64, archiveSha256 });
      setSnapshotImportPreview(result.preview);
      setSnapshotOperationStatus(undefined);
      setNotice(result.preview.conflictList.length ? `快照预览发现 ${result.preview.conflictList.length} 个冲突，请逐项选择保留或替换后再导入。` : "快照预览通过，可以确认导入。");
    } catch (error) { setSnapshotImportDraft(undefined); setSnapshotImportPreview(undefined); setSnapshotImportFileName(""); setNotice(errorMessage(error)); }
    finally { setBusy(false); setSnapshotAction(undefined); }
  };
  const refreshSnapshotOperation = async () => {
    const operationID = snapshotOperationStatus?.operationId ?? snapshotImportPreview?.operationId;
    if (!operationID) return;
    setBusy(true);
    try {
      const status = await api.operationStatus(operationID);
      setSnapshotOperationStatus(status);
      setNotice(status.status === "recovery_required" ? "快照导入需要恢复处理，请核对进度后重试。" : `快照操作状态：${snapshotOperationStatusLabel(status)}`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const cancelSnapshotOperation = async () => {
    const operationID = snapshotOperationStatus?.operationId ?? snapshotImportPreview?.operationId;
    if (!operationID || !snapshotOperationStatus?.cancellable || snapshotOperationStatus.cancelRequested) return;
    setBusy(true);
    try {
      const status = await api.cancelOperation(operationID);
      setSnapshotOperationStatus(status);
      setNotice(status.cancelRequested ? "已请求取消快照操作，正在等待安全边界完成。" : `快照操作当前不可取消：${snapshotOperationStatusLabel(status)}`);
    } catch (error) { setNotice(errorMessage(error)); }
    finally { setBusy(false); }
  };
  const importConfigSnapshot = async () => {
    if (!snapshotImportDraft || !snapshotImportPreview || snapshotResolutionList.length !== snapshotImportPreview.conflictList.length || busy) return;
    setSnapshotAction("import");
    setBusy(true);
    try {
      const result = await api.importSnapshot({ operationId: snapshotImportPreview.operationId, ...snapshotImportDraft, conflictPolicy: "ask_each", resolutionList: snapshotImportPreview.conflictList.map((conflict) => snapshotResolutionList.find((item) => item.resourceKind === conflict.resourceKind && item.identity === conflict.identity)).filter((item): item is SnapshotResolution => Boolean(item)), previewOnly: false, confirm: true });
      setSnapshotOperationStatus(undefined); setSnapshotImportDraft(undefined); setSnapshotImportPreview(undefined); setSnapshotResolutionList([]); setSnapshotImportFileName(""); await refresh();
      setNotice(`配置快照已导入：Provider ${result.importedProviderCount}、MCP ${result.importedMcpCount}、Prompt ${result.importedPromptCount}、项目 ${result.importedProjectCount}；替换 ${result.replacedCount ?? 0} 项，冲突保留本地 ${result.skippedConflictCount} 项。`);
    } catch (error) {
      const operationID = errorOperationID(error) ?? snapshotImportPreview.operationId;
      try { setSnapshotOperationStatus(await api.operationStatus(operationID)); }
      catch { setNotice(`${errorMessage(error)}（操作记录暂时无法读取：${operationID}）`); return; }
      setNotice(`${errorMessage(error)} 已保留父操作进度，可重新查询或复用同一操作 ID 重试。`);
    }
    finally { setBusy(false); setSnapshotAction(undefined); }
  };
  const restoreDatabase = (candidate: DatabaseRecoveryCandidate) => {
    if (candidate.status !== "valid" || !candidate.contentHash) return;
    setConfirm({
      title: "恢复数据库",
      description: `将使用 ${candidate.relativePath} 替换当前不可用的主数据库。当前主数据库会保留在隔离目录；恢复发布后必须完全退出并重新启动 Agent Dock。`,
      action: () => {
        setConfirm(undefined);
        setBusy(true);
        void api.databaseRestore({ operationId: crypto.randomUUID(), backupId: candidate.backupId, target: "primary_database", confirm: true })
          .then((result) => {
            setDatabaseRecoveryPublished(true);
            setNotice(`数据库恢复点已发布（${result.candidateHash.slice(0, 12)}…），请完全退出并重新启动 Agent Dock。原数据库已保留在隔离目录。`);
          })
          .catch((error: unknown) => setNotice(errorMessage(error)))
          .finally(() => setBusy(false));
      },
    });
  };

  const checkCliVersions = (executable?: CliExecutable, candidatePathID?: string) => {
    const requestID = cliRequestIDRef.current + 1;
    cliRequestIDRef.current = requestID;
    setBusy(true);
    void api.cliCheckUpdate({ executable, candidatePathId: candidatePathID })
      .then((page) => { if (requestID === cliRequestIDRef.current) setCliPage(page); })
      .catch((error: unknown) => { if (requestID === cliRequestIDRef.current) setNotice(errorMessage(error)); })
      .finally(() => { if (requestID === cliRequestIDRef.current) setBusy(false); });
  };

  return <div className="flex min-h-screen flex-col bg-background text-foreground sm:flex-row">
    <a href="#main-content" onClick={(event) => { event.preventDefault(); mainContentRef.current?.focus(); }} className="sr-only z-50 rounded-lg bg-primary px-4 py-3 text-primary-foreground focus:not-sr-only focus:fixed focus:left-4 focus:top-4">跳到主内容</a>
    <AppSidebar page={page} connected={connected} pendingProjectApplyCount={projectPendingApplyList.length} onNavigate={navigate} />
    <main ref={mainContentRef} id="main-content" tabIndex={-1} aria-labelledby="page-heading" aria-busy={busy || (page === "sessions" && (sessionFileReadState.phase === "loading" || ["loading", "searching", "loading_more"].includes(sessionReadState.phase)))} className="min-w-0 flex-1 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring">
      <header className="sticky top-0 z-20 flex min-h-20 items-center justify-between border-b bg-card/95 px-4 shadow-sm backdrop-blur sm:px-8"><div><p className="text-xs text-muted-foreground">工作区 <span aria-hidden="true">/</span> {pageLabel}</p><h1 id="page-heading" className="mt-1 text-xl font-semibold tracking-tight">{pageLabel}</h1></div><div className="flex items-center gap-2"><span role="status" aria-live="polite" className="hidden items-center gap-2 rounded-full border bg-background px-3 py-1.5 text-xs text-muted-foreground sm:flex"><span aria-hidden="true" className={`size-1.5 rounded-full ${runtime?.listening ? "bg-emerald-500" : connected ? "bg-primary" : "bg-amber-500"}`} />{runtime?.listening ? "路由监听中" : connected ? "本地已连接" : "等待连接"}</span><Button variant="outline" disabled={busy || dirty} onClick={() => void refresh()} aria-label={busy ? "正在刷新实际状态" : "刷新实际状态"}><RefreshCw className={busy ? "animate-spin" : ""} size={16} aria-hidden="true" /><span className="hidden sm:inline">刷新</span></Button></div></header>
      <p className="sr-only" role="status" aria-live="polite">{busy ? "正在处理当前操作，请稍候。" : ""}</p>
      {notice && <Alert aria-live="polite" className="mx-4 mt-5 w-auto sm:mx-8"><CircleAlert size={17} aria-hidden="true" className="text-primary" /><AlertDescription className="flex items-start justify-between gap-3"><span className="min-w-0 break-all leading-6">{notice}</span><Button variant="ghost" className="-mr-2 -mt-1 size-11 shrink-0 px-0" aria-label="关闭提示" onClick={() => setNotice("")}><X size={15} aria-hidden="true" /></Button></AlertDescription></Alert>}
      {runtime?.logCollectionIncomplete && <Alert variant="destructive" className="mx-4 mt-5 w-auto sm:mx-8"><AlertTitle>路由统计不完整</AlertTitle><AlertDescription>存在采集缺口或曾异常中断，不能视为完整账单。{runtime.logWriteFailures > 0 && `本次运行有 ${runtime.logWriteFailures} 次采集或健康状态写入失败。`}</AlertDescription></Alert>}
      {runtime?.restoreIntentPending && !runtime.listening && <Alert className="mx-4 mt-3 w-auto border-amber-500/60 bg-amber-500/5 sm:mx-8"><AlertTitle>路由恢复意图待处理</AlertTitle><AlertDescription>检测到上次路由接管的恢复意图，但当前回环服务未监听；请检查端口或恢复错误后重试。</AlertDescription></Alert>}
      {runtime?.restoreError && <Alert variant="destructive" className="mx-4 mt-3 w-auto sm:mx-8"><AlertTitle>路由恢复失败</AlertTitle><AlertDescription className="break-words">{runtime.restoreError}</AlertDescription></Alert>}
      {settingsReadError && <Alert variant="destructive" className="mx-4 mt-3 w-auto sm:mx-8"><AlertTitle>设置读取失败</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span className="break-words">{settingsReadError} {settings ? "已保留上一次成功设置。" : "当前没有可用设置。"}</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={() => void refresh()}>重试读取</Button></AlertDescription></Alert>}
      {runtimeReadError && <Alert variant="destructive" className="mx-4 mt-3 w-auto sm:mx-8"><AlertTitle>运行状态暂不可用</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span className="break-words">{runtimeReadError} {runtime ? "已保留上一次成功状态。" : "当前没有可用状态。"}</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={() => void refresh()}>重试读取</Button></AlertDescription></Alert>}
      {routingReadError && <Alert variant="destructive" className="mx-4 mt-3 w-auto sm:mx-8"><AlertTitle>路由配置读取失败</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span className="break-words">{routingReadError} {routingConfig ? "已保留上一次成功配置。" : "当前没有可用配置。"}</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={() => void refresh()}>重试读取</Button></AlertDescription></Alert>}
      {backupReadError && <Alert variant="destructive" className="mx-4 mt-3 w-auto sm:mx-8"><AlertTitle>备份数据读取失败</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span className="break-words">{backupReadError} 已保留各项上一次成功结果。</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={() => void refresh()}>重试读取</Button></AlertDescription></Alert>}
      {pendingReadError && <Alert variant="destructive" className="mx-4 mt-3 w-auto sm:mx-8"><AlertTitle>待处理操作读取失败</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span className="break-words">{pendingReadError} 已保留各项上一次成功结果。</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={() => void refresh()}>重试读取</Button></AlertDescription></Alert>}
      {(runtime?.logQueuePending ?? 0) > 0 && <p role="status" className="mx-4 mt-3 w-auto text-sm text-muted-foreground sm:mx-8">有 {runtime?.logQueuePending} 项路由记录等待提交。</p>}
      {connected && projectPendingApplyList.length > 0 && <Alert className="mx-4 mt-5 w-auto border-amber-500/60 bg-amber-500/5 sm:mx-8"><CircleAlert size={17} className="text-amber-700" aria-hidden="true" /><AlertTitle>有 {projectPendingApplyList.length} 个项目应用等待处理</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span>内部绑定已提交，原生工具文件仍未投影。</span><Button variant="outline" className="min-h-9 border-amber-700/40" onClick={() => navigate("projects")}>查看并处理</Button></AlertDescription></Alert>}
      {!connected && databaseRecoveryCandidateList.length > 0 && <section className="mx-4 mt-5 w-auto rounded-xl border border-amber-500/60 bg-amber-500/5 p-5 sm:mx-8" aria-labelledby="database-recovery-heading"><div className="flex flex-wrap items-start justify-between gap-3"><div><h2 id="database-recovery-heading" className="font-semibold">数据库恢复</h2><p className="mt-1 text-sm leading-6 text-muted-foreground">业务数据库当前无法打开。候选文件已在固定恢复点目录中独立校验；恢复会保留当前数据库并要求重启。</p></div><span className="rounded-full bg-amber-500/15 px-3 py-1 text-xs font-medium text-amber-800">需要重启</span></div>{databaseRecoveryPublished && <p role="status" className="mt-3 text-sm">恢复文件已发布。请完全退出并重新启动 Agent Dock 后继续使用。</p>}<div className="mt-4 space-y-2">{databaseRecoveryCandidateList.map((candidate) => <div key={candidate.backupId} className="flex flex-wrap items-center justify-between gap-3 rounded-lg border bg-card p-3 text-sm"><div className="min-w-0"><p className="font-medium">{candidate.relativePath}</p><p className="mt-1 text-xs text-muted-foreground">{candidate.status === "valid" ? `已通过完整性校验 · ${(candidate.fileSize / 1024).toFixed(1)} KiB` : candidate.reason || "候选不可用"}</p>{candidate.contentHash && <p className="mt-1 truncate font-mono text-[10px] text-muted-foreground" title={candidate.contentHash}>SHA-256：{candidate.contentHash}</p>}</div><Button disabled={busy || databaseRecoveryPublished || candidate.status !== "valid"} onClick={() => restoreDatabase(candidate)}>{databaseRecoveryPublished ? "已发布" : "恢复并重启"}</Button></div>)}</div></section>}
      <div className="mx-auto max-w-7xl p-4 sm:p-8">
        <RouteErrorBoundary routeKey={page}><Suspense fallback={<div className="rounded-xl border bg-card px-6 py-14 text-center text-sm text-muted-foreground" role="status" aria-live="polite">正在加载当前页面…</div>}>
        {page === "settings" && !settings ? <RouteUnavailableCard title="设置数据暂不可用" description="请通过 Tauri 桌面程序打开并刷新，以读取固定 config 目录中的实际设置。" /> : page === "routing" && !routingConfig ? <RouteUnavailableCard title="路由配置暂不可用" description="请通过 Tauri 桌面程序打开并刷新，以读取本地回环路由的实际配置。" /> : <>
        <RoutePage path={pagePathMap.overview}><OverviewPage connected={connected} busy={busy} providerCount={providerList.length} hasMoreProviders={Boolean(nextCursor)} detectedToolCount={toolList.filter((tool) => tool.detected).length} runtime={runtime} deepLinkURL={deepLinkURL} deepLinkPreview={deepLinkPreview} onCreateProvider={() => leave(() => routerNavigate(providerCreatePath))} onDeepLinkURLChange={(value) => { setDeepLinkURL(value); setDeepLinkPreview(undefined); }} onPreviewDeepLink={() => void previewDeepLink()} onImportDeepLink={() => void importDeepLink()} onClearDeepLinkPreview={() => setDeepLinkPreview(undefined)} /></RoutePage>
         <RoutePage path={pagePathMap.providers}><ProvidersPage connected={connected} allowLocalProvider={settings?.allowLocalProvider ?? false} busy={busy} providerList={providerList} providerDisplayList={providerDisplayList} quotaMap={quotaMap} nextCursor={nextCursor} providerReadError={providerReadError} providerReadErrorKind={providerReadErrorKind} query={query} sort={sort} draggedProviderID={draggedProviderID} switchToolList={toolList.filter((tool) => { const mode = toolBindingMap[tool.toolId]?.mode; return mode === "routing" || mode === "aggregation"; }).map((tool) => ({ toolId: tool.toolId, label: tool.toolId.replace(/_/g, " ") }))} onQueryChange={(value) => void searchProviders(value)} onSortChange={setSort} onDraggedProviderIDChange={setDraggedProviderID} onExport={() => void exportProviders()} onImport={() => void importProviders()} onOpenPresets={() => void openProviderPresets()} onCreate={() => leave(() => routerNavigate(providerCreatePath))} onView={(provider) => leave(() => routerNavigate(providerDetailPath(provider.providerId)))} onEdit={(provider) => leave(() => routerNavigate(providerEditPath(provider.providerId)))} onProbeProtocol={(provider) => leave(() => routerNavigate(`${pagePathMap.providerProbe}?providerId=${encodeURIComponent(provider.providerId)}`))} onTestConnection={(provider) => void testProviderConnection(provider)} onCredentials={setCredentialProvider} onSwitch={(provider, toolId) => void switchProvider(provider, toolId)} onDirectSwitch={(provider) => leave(() => routerNavigate(providerDirectPath(undefined, provider.providerId)))} onDelete={deleteProvider} onReorder={(provider, offset) => void reorder(provider, offset)} onRefreshQuota={(provider) => leave(() => routerNavigate(`${pagePathMap.providerQuota}?providerId=${encodeURIComponent(provider.providerId)}`))} onLoadMore={() => void loadMoreProviders()} onRetryRead={() => void (providerReadErrorKind === "page" ? loadMoreProviders() : searchProviders(query))} /></RoutePage>
        {isProviderRecordRoute && <ProviderRecordPage mode={providerRecordMode} providerID={routeProviderID} connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("providers")} onEdit={(providerID) => leave(() => routerNavigate(providerEditPath(providerID)))} onSaved={(provider) => {
          discardDraft();
          closeGuardRef.current.busy = false;
          setBusy(false);
          routerNavigate(providerDetailPath(provider.providerId), { replace: true, state: { notice: "Provider 已保存到本地数据库。" } });
        }} />}
        <RoutePage path={pagePathMap.providerQuota}><ProviderQuotaPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("providers")} onLeave={leave} onQuotaChange={(quota) => { quotaRequestIDMapRef.current[quota.providerId] = (quotaRequestIDMapRef.current[quota.providerId] ?? 0) + 1; setQuotaMap(current => ({ ...current, [quota.providerId]: quota })); }} /></RoutePage>
        <RoutePage path={pagePathMap.providerProbe}><ProviderProbePage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("providers")} onLeave={leave} /></RoutePage>
        <RoutePage path={pagePathMap.providerDirect}><ProviderDirectPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("providers")} onLeave={leave} /></RoutePage>
        <RoutePage path={pagePathMap.tools}><ToolsPage toolList={toolList} toolBindingMap={toolBindingMap} toolPendingOperationList={toolPendingOperationList} busy={busy} connected={connected} toolReadError={toolReadError} onRefreshPending={() => void refreshToolPendingOperations()} onRefreshTools={() => void refresh()} onRetryRead={() => void refresh()} onRecoverPending={(item) => { if (["prompt_tool_sync", "prompt_native_import"].includes(item.operationType)) { leave(() => routerNavigate(pagePathMap.promptSync + "?" + new URLSearchParams({ toolId: item.toolId, operationId: item.operation.operationId }))); return; } if (item.operationType === "mcp_tool_batch_sync") { leave(() => routerNavigate(pagePathMap.mcpSync + "?" + new URLSearchParams({ mode: "batch", toolId: item.toolId, operationId: item.operation.operationId }))); return; } if (item.operationType === "mcp_tool_sync") { leave(() => routerNavigate(pagePathMap.mcpSync + "?" + new URLSearchParams({ mcpId: item.operation.ownerId ?? "", toolId: item.toolId, operationId: item.operation.operationId }))); return; } if (item.operationType === "routing_takeover" || item.operationType === "routing_restore") { leave(() => routerNavigate(`${pagePathMap.routingRecovery}?operationId=${encodeURIComponent(item.operation.operationId)}`)); return; } setConfirm({ title: `回滚 ${item.toolId.replace(/_/g, " ")} 配置`, description: "将使用已核验的加密操作恢复点恢复原文件；外部修改或恢复点不可用时会停止并保留现场。", action: () => { setConfirm(undefined); setBusy(true); void api.toolRecoverPending(item.operation.operationId).then(() => refresh()).catch((error: unknown) => setNotice(`${errorMessage(error)}（操作 ID：${item.operation.operationId}）`)).finally(() => setBusy(false)); } }); }} onSetMode={(toolId, binding, mode) => void setToolMode(toolId, binding, mode)} onReadConfiguration={(toolId) => void readToolConfiguration(toolId)} onDirectSwitch={(toolId) => leave(() => routerNavigate(providerDirectPath(toolId)))} /></RoutePage>
         <RoutePage path={pagePathMap.mcp}><McpPage mcpList={mcpList} query={mcpQuery} nextCursor={mcpNextCursor} mcpReadError={mcpReadError} mcpReadErrorKind={mcpReadErrorKind} connected={connected} busy={busy} onQueryChange={(value) => void searchMcps(value)} onExport={() => void exportMcps()} onImport={() => void importMcps()} onNativeImport={() => navigate("mcpImport")} onBatchSync={() => leave(() => routerNavigate(pagePathMap.mcpSync + "?mode=batch&toolId=claude_code"))} onCreate={() => leave(() => routerNavigate(mcpCreatePath))} onEdit={(mcp) => leave(() => routerNavigate(mcpEditPath(mcp.mcpId)))} onCredentials={setCredentialMcp} onSetEnabled={(item, enabled) => void setMcpBindingsEnabled(item, enabled)} onSync={syncMcpBinding} onDelete={deleteMcp} onLoadMore={() => void loadMoreMcps()} onRetryRead={() => void (mcpReadErrorKind === "page" ? loadMoreMcps() : searchMcps(mcpQuery))} /></RoutePage>
        {isMcpEditorRoute && <McpEditorPage mcpID={routeMcpID} connected={connected} busy={busy} toolOptionList={promptToolOptionList} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("mcp")} onSaved={() => {
          discardDraft();
          closeGuardRef.current.busy = false;
          setBusy(false);
          routerNavigate(pagePathMap.mcp, { replace: true, state: { notice: "MCP 已保存到本地数据库；工具文件需另行同步。" } });
        }} />}
         <RoutePage path={pagePathMap.mcpSync}><McpToolSyncPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("mcp")} /></RoutePage>
         <RoutePage path={pagePathMap.mcpImport}><McpNativeImportPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("mcp")} onImported={() => void refresh()} /></RoutePage>
         <RoutePage path={pagePathMap.promptImport}><PromptNativeImportPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("prompts")} onImported={() => void searchPrompts(promptQuery)} onRecovery={(id, toolID) => leave(() => routerNavigate(pagePathMap.promptSync + "?" + new URLSearchParams({ toolId: toolID, operationId: id })))} /></RoutePage>
         <RoutePage path={pagePathMap.promptSource}><PromptSourcePage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("prompts")} onSync={(toolID) => leave(() => routerNavigate(pagePathMap.promptSync + "?" + new URLSearchParams({ toolId: toolID })))} /></RoutePage>
         <RoutePage path={pagePathMap.promptSync}><PromptToolSyncPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("prompts")} /></RoutePage>
        <RoutePage path={pagePathMap.hermesMemory}><HermesMemoryPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => routerNavigate(pagePathMap.prompts)} onLeave={leave} onOpenRecovery={() => routerNavigate(pagePathMap.tools)} /></RoutePage>
         <RoutePage path={pagePathMap.prompts}><PromptsPage connected={connected} busy={busy} promptList={promptList} promptQuery={promptQuery} promptNextCursor={promptNextCursor} promptReadError={promptReadError} promptReadErrorKind={promptReadErrorKind} onQueryChange={(value) => void searchPrompts(value)} onExport={() => void exportPrompts()} onImport={() => void importPrompts()} onSync={() => navigate("promptSync")} onNativeImport={() => navigate("promptImport")} onSource={() => navigate("promptSource")} onCreate={() => leave(() => routerNavigate(promptCreatePath))} onEdit={(prompt) => leave(() => routerNavigate(promptEditPath(prompt.promptId)))} onEnableBindings={(item, enabled) => void setPromptBindingsEnabled(item, enabled)} onDelete={deletePrompt} onLoadMore={() => void loadMorePrompts()} onRetryRead={() => void (promptReadErrorKind === "page" ? loadMorePrompts() : searchPrompts(promptQuery))} /></RoutePage>
        {isPromptEditorRoute && <PromptEditorPage promptID={routePromptID} connected={connected} busy={busy} toolOptionList={promptToolOptionList} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("prompts")} onSaved={() => {
          discardDraft();
          closeGuardRef.current.busy = false;
          setBusy(false);
          routerNavigate(pagePathMap.prompts, { replace: true, state: { notice: "Prompt 已保存到本地数据库；工具文件需另行同步。" } });
        }} />}
         <RoutePage path={skillUpdatePath}><div className="max-w-5xl space-y-5"><div className="flex flex-wrap items-center justify-between gap-3"><h2 className="text-2xl font-semibold">Skills 版本检查与批量更新</h2><div className="flex flex-wrap gap-2">{location.search && <Button variant="outline" disabled={busy} onClick={() => leave(() => routerNavigate(skillUpdatePath))}>新建批次</Button>}<Button variant="outline" disabled={busy} onClick={() => navigate("skills")}>返回 Skills</Button></div></div><SkillUpdatePanel connected={connected} busy={busy} skillList={skillList} hasMore={Boolean(skillNextCursor)} onLoadMore={() => void loadMoreSkills()} onBusyChange={setBusy} onDirty={setDirty} onUpdated={() => void refreshSkillsAfterChange()} /><SkillUpdateHistory connected={connected} busy={busy} onOpenTask={(operationID) => leave(() => routerNavigate(skillUpdatePath + "?" + new URLSearchParams({ operationId: operationID })))} /></div></RoutePage>
         <RoutePage path={pagePathMap.skillSync}><SkillToolSyncPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("skills")} /></RoutePage>
        {isSkillBindingEditorRoute && routeSkillID && <SkillBindingEditorPage skillID={routeSkillID} mode={location.pathname.endsWith("/edit") ? "edit" : "create"} search={location.search} connected={connected} busy={busy} toolOptionList={promptToolOptionList} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("skills")} onSaved={() => {
          discardDraft();
          closeGuardRef.current.busy = false;
          setBusy(false);
          routerNavigate(pagePathMap.skills, { replace: true, state: { notice: "Skill 工具绑定已保存到本地数据库；工具文件需另行同步。" } });
        }} />}
         <RoutePage path={skillZipInstallPath}><SkillZipInstaller connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onClose={() => navigate("skills")} onInstalled={(result) => {
          discardDraft();
          closeGuardRef.current.busy = false;
          setBusy(false);
          routerNavigate(pagePathMap.skills, { replace: true, state: { notice: `ZIP Skill 安装完成，共发布 ${result.fileCount} 个文件。` } });
        }} /></RoutePage>
         <RoutePage path={skillSourceInstallPath}><SkillSourcePage connected={connected} busy={busy} onDirty={setDirty} onBack={() => navigate("skills")} onContinue={(view, repositoryPath) => {
           discardDraft();
           const query = new URLSearchParams({ repositoryId: crypto.randomUUID(), repositoryUrl: view.repositoryUrl, branch: view.branch, expectedTreeSha: view.treeSha, repositoryPath });
           routerNavigate(`${skillGithubInstallPath}?${query}`);
         }} /></RoutePage>
         <RoutePage path={skillGithubInstallPath}><SkillGithubInstaller connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onClose={() => navigate("skills")} onInstalled={(result) => {
           discardDraft();
           closeGuardRef.current.busy = false;
           setBusy(false);
           routerNavigate(pagePathMap.skills, { replace: true, state: { notice: `GitHub Skill 安装完成，共发布 ${result.fileCount} 个文件。` } });
         }} /></RoutePage>
         <RoutePage path={pagePathMap.skills}><SkillsPage onOpenUpdates={(operationID) => leave(() => routerNavigate(skillUpdatePath + (operationID ? "?" + new URLSearchParams({ operationId: operationID }) : "")))} connected={connected} busy={busy} skillList={skillList} skillNextCursor={skillNextCursor} skillQuery={skillQuery} skillReadError={skillReadError} skillReadErrorKind={skillReadErrorKind} skillScanIssues={skillScanIssues} remoteSkillQuery={remoteSkillQuery} remoteSkillSource={remoteSkillSource} remoteSkillPage={remoteSkillPage} remoteSkillResult={remoteSkillResult} remoteSkillError={remoteSkillError} onScan={() => void scanSkills()} onOpenZip={() => leave(() => routerNavigate(skillZipInstallPath))} onSkillQueryChange={(value) => void searchSkills(value)} onLoadMore={() => void loadMoreSkills()} onRemoteSkillQueryChange={setRemoteSkillQuery} onRemoteSkillSourceChange={changeRemoteSkillSource} onSearchRemoteSkills={() => void searchRemoteSkills(1)} onLoadMoreRemoteSkills={() => void searchRemoteSkills(remoteSkillPage + 1)} onRetryRemoteSkills={() => void searchRemoteSkills(remoteSkillFailedPage ?? 1)} onClearRemote={clearRemoteSkills} onInstallCandidate={(candidate) => leave(() => { if (remoteSkillResult?.source === "skills_sh") { const query = new URLSearchParams({ candidateId: candidate.repositoryId }); routerNavigate(`${skillSourceInstallPath}?${query}`); return; } const params = new URLSearchParams({ repositoryId: crypto.randomUUID(), repositoryUrl: candidate.repositoryUrl, branch: candidate.defaultBranch }); routerNavigate(`${skillGithubInstallPath}?${params}`); })} onEditBinding={({ skill, binding }) => leave(() => routerNavigate(binding ? skillBindingEditPath(skill.skillId, binding.toolId, binding.targetPath) : skillBindingCreatePath(skill.skillId)))} onToggleBinding={(item, binding) => void toggleSkillBinding(item, binding)} onSyncBinding={(item, binding) => void syncSkillBinding(item, binding)} onSetAllEnabled={(item, enabled) => void setSkillBindingsEnabled(item, enabled)} onBusyChange={setBusy} onSkillRecovered={() => void refreshSkillsAfterChange()} onRetryRead={() => void (skillReadErrorKind === "page" ? loadMoreSkills() : searchSkills(skillQuery))} /></RoutePage>
         <RoutePage path={pagePathMap.projects}><ProjectsPage connected={connected} busy={busy} projectList={projectList} projectNextCursor={projectNextCursor} projectQuery={projectQuery} projectReadError={projectReadError} projectReadErrorKind={projectReadErrorKind} nativeRefreshVersion={projectNativeRefreshVersion} onRecoverNative={(pending) => setProjectNativeTarget({ kind: "recovery", pending })} projectPendingApplyList={projectPendingApplyList} onQueryChange={(value) => void searchProjects(value)} onLoadMore={() => void loadMoreProjects()} onRetryRead={() => void (projectReadErrorKind === "page" ? loadMoreProjects() : searchProjects(projectQuery))} onExport={() => void exportProjects()} onImport={() => void importProjects()} onCreate={() => leave(() => routerNavigate(projectCreatePath))} onRefreshPending={() => { setBusy(true); void refreshPendingProjectApplies().finally(() => setBusy(false)); }} onRequestRollback={(item) => setConfirm({ title: `回滚项目「${item.projectName}」`, description: "这会恢复 Agent Dock 数据库中的工具、Provider 和资源绑定状态；原生工具文件不会被修改。", action: () => { setConfirm(undefined); void rollbackPendingProjectApply(item); } })} onPreviewApply={(item) => void previewProjectApply(item)} onEdit={(item) => leave(() => routerNavigate(projectEditPath(item.projectId)))} /></RoutePage>
         {isProjectEditorRoute && <ProjectEditorPage projectID={routeProjectID} connected={connected} busy={busy} toolOptionList={promptToolOptionList} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("projects")} onSaved={() => {
           discardDraft();
           closeGuardRef.current.busy = false;
           setBusy(false);
           routerNavigate(pagePathMap.projects, { replace: true, state: { notice: "项目快照已保存到本地数据库。" } });
         }} />}
        <RoutePage path={[pagePathMap.routing, routingAggregationPath]}>{routingConfig && <RoutingPage allowLocalProvider={settings?.allowLocalProvider ?? false} routingTool={routingTool} routingConfig={routingConfig} runtime={runtime} binding={toolBindingMap[routingTool]} providerList={providerList} busy={busy} connected={connected} dirty={dirty} formDirty={formDirty} routingQueueDirty={routingQueueDirty} routingAliasDirty={routingAliasDirty} routingDraftVersion={routingDraftVersion} RoutingForm={RoutingForm} onSelectTool={(toolID) => leave(() => { const requestID = ++routingConfigRequestIDRef.current; routingOperationRequestIDRef.current += 1; setBusy(true); void (async () => { try { const config = await api.routingConfig(toolID); if (requestID !== routingConfigRequestIDRef.current) return; setRoutingTool(toolID); setRoutingConfig(config); setRoutingReadError(""); } catch (error) { if (requestID === routingConfigRequestIDRef.current) { const message = errorMessage(error); setRoutingReadError(message); setNotice(message); } } finally { if (requestID === routingConfigRequestIDRef.current) setBusy(false); } })(); })} onToggleRouting={() => void toggleRouting()} onOpenRecovery={() => navigate("routingRecovery")} onFormDirty={setDirty} onSaveRouting={saveRouting} onBusyChange={setBusy} onQueueDirty={setRoutingQueueDirty} onAliasDirty={setRoutingAliasDirty} onRoutingConfigChange={setRoutingConfig} onNotice={setNotice} />}</RoutePage>
        <RoutePage path={pagePathMap.routingRecovery}><RoutingRecoveryPage connected={connected} busy={busy} onBusyChange={setBusy} onBack={() => navigate("routing")} onRuntimeChange={setRuntime} onPendingChange={setToolPendingOperationList} /></RoutePage>
        <RoutePage path={cliBatchPath}><CliBatchPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onBack={() => navigate("cli")} /></RoutePage>
        {isCliTaskRoute && <CliTaskPage connected={connected} busy={busy} operationID={routeCliOperationID ?? ""} onBusyChange={setBusy} onBack={() => navigate("cli")} />}
        <RoutePage path={pagePathMap.cli}><CliPageView connected={connected} busy={busy} cliPage={cliPage} cliReadError={cliReadError} onBusyChange={setBusy} onCheckVersions={checkCliVersions} onRetryRead={() => void refresh()} onOpenTask={(operationID) => routerNavigate(cliTaskPath(operationID))} onOpenBatch={() => routerNavigate(cliBatchPath)} /></RoutePage>
        <RoutePage path={pagePathMap.sync}><SyncPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onNotice={setNotice} onLeave={leave} /></RoutePage>
        <RoutePage path={pagePathMap.snapshotPreview}><PortablePreviewPage connected={connected} busy={busy} onBusyChange={setBusy} /></RoutePage>
        <RoutePage path={pagePathMap.snapshotExport}><PortableExportPage connected={connected} busy={busy} onBusyChange={setBusy} /></RoutePage>
        <RoutePage path={pagePathMap.snapshotImport}><PortableImportPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} /></RoutePage>
        <RoutePage path={pagePathMap.snapshotPull}><PortableImportPage mode="pull" connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} /></RoutePage>
        <RoutePage path={pagePathMap.syncRun}><PortableImportPage mode="bidirectional" connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} /></RoutePage>
        <RoutePage path={pagePathMap.snapshotUpload}><RemoteUploadPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} /></RoutePage>
        <RoutePage path={pagePathMap.syncArchives}><SyncArchivesPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} /></RoutePage>
        <RoutePage path={pagePathMap.syncIncoming}><SyncIncomingPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} /></RoutePage>
        <RoutePage path={sessionDeletePath}><SessionDeletePage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("sessions")} /></RoutePage><RoutePage path="/sessions/index"><SessionIndexPage connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("sessions")} /></RoutePage><RoutePage path={pagePathMap.sessions}>
          <SessionsPage toolList={toolList} busy={busy} connected={connected} sessionFileList={sessionFileList} sessionFileReadState={sessionFileReadState} hasSessionFileResults={hasSessionFileResults} sessionList={sessionList} sessionNextCursor={sessionNextCursor} sessionReadState={sessionReadState} hasSessionResults={hasSessionResults} sessionFilterQuery={sessionFilterQuery} onRetrySearch={() => void searchSessions(sessionRetryQueryRef.current)} selectedSessionIDSet={selectedSessionIDSet} onRefreshSessionFiles={() => void refreshSessionFiles()} onIndexSessionFile={(filePath, toolId) => leave(() => routerNavigate(sessionIndexSourcePath(filePath, toolId)))} onSearch={(query) => void searchSessions(query)} onSelectionChange={setSelectedSessionIDSet} onDeleteSelected={deleteSelectedSessions} onLoadMore={() => void loadMoreSessions()} onViewSession={(sessionID) => routerNavigate(sessionDetailPath(sessionID))} />
         </RoutePage>        {isUsageRequestRoute && <UsageRequestPage connected={connected} busy={busy} onBack={() => leave(() => routerNavigate(location.search === "?from=routing" ? pagePathMap.routing : pagePathMap.usage))} />}<RoutePage path={pricingImportPath}><PricingImporter connected={connected} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("usage")} /></RoutePage><RoutePage path={pricingEditorPath}><PricingEditor connected={connected} providerList={providerList} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onLeave={leave} onBack={() => navigate("usage")} /></RoutePage><RoutePage path={pagePathMap.usage}><UsagePage busy={busy} connected={connected} toolList={toolList} providerList={providerList} usageTool={usageTool} usageDataSource={usageDataSource} usageProviderID={usageProviderID} usageModelID={usageModelID} usageFromDate={usageFromDate} usageToDate={usageToDate} usageValidation={usageValidation} usageFilterLabel={usageFilterLabel} usageSummary={usageSummary} usageTrend={usageTrend} usageDetailList={usageDetailList} usageDetailNextCursor={usageDetailNextCursor} usageQueryError={usageQueryError} usageDetailError={usageDetailError} onPricingImport={() => leave(() => routerNavigate(pricingImportPath))} onPricingOpen={() => leave(() => routerNavigate(pricingEditorPath))} onUsageToolChange={(value) => setUsageTool(toolList.find((item) => item.toolId === value)?.toolId ?? "")} onUsageDataSourceChange={(value) => { if (value === "" || value === "routing" || value === "claude_session" || value === "codex_session" || value === "gemini_session") setUsageDataSource(value); }} onUsageProviderChange={setUsageProviderID} onUsageModelChange={setUsageModelID} onUsageFromDateChange={setUsageFromDate} onUsageToDateChange={setUsageToDate} onUsageValidationChange={setUsageValidation} onFilter={() => void filterUsage()} onLoadMore={() => void loadMoreUsage()} /></RoutePage>
        <RoutePage path={pagePathMap.settings}>{settings && <SettingsPage settings={settings} connected={connected} busy={busy} paths={paths} wslDiscovery={wslDiscovery} wslPathPreview={wslPathPreview} backupList={backupList} backupPendingOperationList={backupPendingOperationList} backupStorageUsage={backupStorageUsage} snapshotAction={snapshotAction} snapshotInputRef={snapshotInputRef} snapshotImportFileName={snapshotImportFileName} snapshotOperationStatus={snapshotOperationStatus} snapshotImportDraft={snapshotImportDraft} snapshotImportPreview={snapshotImportPreview} snapshotResolutionList={snapshotResolutionList} onSnapshotResolutionChange={setSnapshotResolutionList} SettingsForm={SettingsForm} onDirty={setDirty} onExportSnapshot={() => void exportConfigSnapshot()} onSelectFile={() => snapshotInputRef.current?.click()} onPreviewFile={(event) => void previewConfigSnapshot(event)} onRefreshOperation={() => void refreshSnapshotOperation()} onCancelOperation={() => void cancelSnapshotOperation()} onImportSnapshot={() => void importConfigSnapshot()} onClearPreview={() => { setSnapshotResolutionList([]); setSnapshotImportDraft(undefined); setSnapshotImportPreview(undefined); setSnapshotImportFileName(""); setSnapshotOperationStatus(undefined); }} onPreviewWslPath={(distributionId, linuxPath) => { setBusy(true); void api.wslPreviewPath({ distributionId, linuxPath }).then(setWslPathPreview).catch((error: unknown) => setNotice(errorMessage(error))).finally(() => setBusy(false)); }} onCreateBackup={() => void createDatabaseBackup()} onCleanupBackups={() => void cleanupDatabaseBackups()} onRefreshBackupOperations={() => void refreshBackupOperations()} onSave={saveSettings} />}</RoutePage>
        </>}
        </Suspense></RouteErrorBoundary>
      </div>
    </main>
    {providerPresetOpen && <ProviderPresetDialog presetList={providerPresetList} busy={busy} onApply={(preset) => applyProviderPreset(preset)} onClose={() => setProviderPresetOpen(false)} />}
    {projectNativeTarget && <ProjectNativePublicationDialog target={projectNativeTarget} onBusyChange={setBusy} onChanged={(result) => { setProjectNativeRefreshVersion((version) => version + 1); if (result) setProjectPreflight((current) => current ? { ...current, result } : current); }} onClose={() => { if (!closeGuardRef.current.busy) setProjectNativeTarget(undefined); }} />}
    {projectPreflight && !projectNativeTarget && <ProjectPreflightDialog name={projectPreflight.project.name} result={projectPreflight.result} operationStatus={projectOperationStatus} applyError={projectApplyError} pendingOperationID={projectApplyError ? projectApplyRequestRef.current?.operationId : undefined} busy={busy} onApply={() => void applyProjectSnapshot()} onPreviewNative={() => {
      const currentStateHash = projectPreflight.result.configurationDiff?.currentStateHash;
      if (busy || projectApplySubmittingRef.current || projectApplyRequestRef.current || !currentStateHash) return;
      const hasConflicts = projectPreflight.result.conflictList.length > 0 || projectPreflight.result.toolConflictList.length > 0;
      if (hasConflicts && !projectPreflight.result.resolutionsReviewed) return;
      setProjectNativeTarget({ kind: "apply", name: projectPreflight.project.name, request: {
        operationId: crypto.randomUUID(), projectId: projectPreflight.project.projectId, snapshotId: projectPreflight.project.snapshotId,
        expectedProjectRevision: projectPreflight.project.revision, expectedCurrentStateHash: currentStateHash,
        resolutionList: hasConflicts ? projectPreflight.result.resolutionList : undefined,
        conflictPolicy: hasConflicts ? "ask_each" : "replace_local", confirm: true,
      } });
    }} onPreviewResolutions={(resolutionList) => void previewProjectResolutions(resolutionList)} onResolutionDirtyChange={setProjectResolutionDirty} onRefreshOperation={() => void refreshProjectOperation()} onRollback={() => setConfirm({ title: "回滚项目内部绑定", description: "这会恢复 Agent Dock 数据库中的工具、Provider 和资源绑定状态；原生工具文件不会被修改。", action: () => { setConfirm(undefined); void rollbackProjectSnapshot(); } })} onClose={() => { if (busy || projectApplySubmittingRef.current) return; leave(() => { projectOperationRequestIDRef.current += 1; setProjectPreflight(undefined); setProjectOperationStatus(undefined); setProjectResolutionDirty(false); }); }} />}
    {credentialProvider && <CredentialEditor provider={credentialProvider} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onClose={() => leave(() => setCredentialProvider(undefined))} onSaved={(saved) => { setProviderList((itemList) => itemList.map((item) => item.providerId === saved.providerId ? saved : item)); }} />}
    {credentialMcp && <McpCredentialEditor mcp={credentialMcp} busy={busy} onBusyChange={setBusy} onDirty={setDirty} onClose={() => leave(() => setCredentialMcp(undefined))} onSaved={(saved) => { setMcpList((itemList) => itemList.map((item) => item.mcpId === saved.mcpId ? saved : item)); setCredentialMcp(saved); }} />}

    {toolConfig && <ToolConfigDialog config={toolConfig} onDirty={setToolConfigDirty} onClose={() => { setToolConfig(undefined); setToolConfigDirty(false); }} onSaved={() => { setToolConfig(undefined); setToolConfigDirty(false); void refresh(); }} />}
    <RouteErrorBoundary routeKey={routeSessionID ?? "session-viewer"}><Suspense fallback={routeSessionID ? <div role="status" aria-live="polite" className="fixed inset-0 z-50 grid place-items-center bg-background/80 p-6 text-sm text-muted-foreground">正在加载会话详情…</div> : null}>{routeSessionID && <SessionViewer sessionID={routeSessionID} onClose={() => routerNavigate(pagePathMap.sessions)} onNotice={setNotice} deleteDisabled={!connected || busy} onDelete={() => leave(() => routerNavigate(sessionDeleteSelectionPath([routeSessionID])))} />}</Suspense></RouteErrorBoundary>
    {closePreparationFailure && <Dialog title="退出前恢复失败" closeDisabled={busy} onClose={() => setClosePreparationFailure(undefined)}><Alert variant="destructive" role="alert"><AlertTitle>退出前恢复未完成</AlertTitle><AlertDescription className="break-words">{closePreparationFailure.message}</AlertDescription></Alert><p className="mt-3 text-sm leading-6 text-muted-foreground">Agent Dock 会继续保持本地路由运行。强制退出会保留待恢复状态，但工具配置可能仍指向本机路由；请先重试恢复。{closeWaitSeconds > 0 ? ` ${closeWaitSeconds} 秒后可选择强制退出。` : "现在可以选择强制退出。"}</p><div className="mt-6 flex flex-wrap justify-end gap-2"><Button variant="outline" disabled={busy} onClick={() => setClosePreparationFailure(undefined)}>返回应用</Button><Button disabled={busy} onClick={() => closePreparationRetryRef.current?.()}>{busy ? "正在恢复…" : "重试恢复并退出"}</Button><Button variant="destructive" disabled={busy || closeWaitSeconds > 0} onClick={() => {
      if (!closePreparationFailure || closeWaitSeconds > 0) return;
      closeGuardRef.current.allowClose = true;
      void api.closeWindow().then(() => setClosePreparationFailure(undefined)).catch((error: unknown) => {
        closeGuardRef.current.allowClose = false;
        setNotice(`强制退出失败：${errorMessage(error)}`);
      });
    }}>{closeWaitSeconds > 0 ? `等待 ${closeWaitSeconds} 秒` : "强制退出"}</Button></div></Dialog>}
    {confirm && <Dialog title={confirm.title} onClose={() => setConfirm(undefined)}><p className="text-sm leading-6 text-muted-foreground">{confirm.description}</p><div className="mt-6 flex justify-end gap-2"><Button variant="outline" onClick={() => setConfirm(undefined)}>取消</Button><Button variant="destructive" onClick={confirm.action}>确认</Button></div></Dialog>}
    <DialogPrimitiveRoot open={navigationBlocker.state === "blocked" && !busy} onOpenChange={(open) => { if (!open && navigationBlocker.state === "blocked") navigationBlocker.reset(); }}><DialogContent className="[&_:focus-visible]:outline-2 [&_:focus-visible]:outline-solid [&_:focus-visible]:outline-offset-2 [&_:focus-visible]:outline-ring"><DialogHeader><DialogTitle>离开当前页面</DialogTitle><DialogDescription>当前修改尚未保存。继续离开会丢弃草稿；取消后可继续编辑。</DialogDescription></DialogHeader><DialogFooter><Button variant="outline" autoFocus onClick={() => { if (navigationBlocker.state === "blocked") navigationBlocker.reset(); }}>继续编辑</Button><Button variant="destructive" disabled={busy} onClick={() => { if (navigationBlocker.state === "blocked" && !closeGuardRef.current.busy) { discardDraft(); navigationBlocker.proceed(); } }}>丢弃并离开</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}

function RouteUnavailableCard({ title, description }: { title: string; description: string }) {
  return <Card role="status" aria-live="polite" className="shadow-sm"><CardHeader><CardTitle>{title}</CardTitle><CardDescription>{description}</CardDescription></CardHeader><CardContent><p className="text-sm text-muted-foreground">当前页面不会使用模拟数据。连接桌面程序后点击右上角“刷新”即可重新读取。</p></CardContent></Card>;
}

function ProviderPresetDialog({ presetList, busy, onApply, onClose }: { presetList: ProviderPreset[]; busy: boolean; onApply: (preset: ProviderPreset) => Promise<string | undefined>; onClose: () => void }) {
  const [query, setQuery] = useState("");
  const [failure, setFailure] = useState("");
  const filteredList = presetList.filter((preset) => `${preset.name} ${preset.nameZh} ${preset.baseUrl}`.toLowerCase().includes(query.toLowerCase()));
  return <Dialog title="内置 Provider 预设" onClose={onClose}><p className="text-sm leading-6 text-muted-foreground">预设只填入非敏感连接模板，不会写入 API Key，也不会声明外部版本或路由兼容性已经核实。</p>{failure && <Alert variant="destructive" className="mt-4"><AlertTitle>预设添加失败</AlertTitle><AlertDescription className="break-words">{failure}</AlertDescription></Alert>}<label htmlFor="provider-preset-search" className="mt-4 block text-sm">搜索预设<Input id="provider-preset-search" className="mt-1" placeholder="搜索名称或域名" value={query} disabled={busy} onChange={(event) => setQuery(event.target.value)} /></label><div className="mt-4 max-h-96 space-y-2 overflow-y-auto">{filteredList.map((preset) => <div key={preset.presetId} className="rounded-md border p-3"><div className="flex items-start justify-between gap-3"><div><p className="font-medium">{preset.name}<span className="ml-2 text-xs text-muted-foreground">{preset.nameZh}</span></p><p className="mt-1 break-all text-xs text-muted-foreground">{preset.baseUrl}</p><p className="mt-1 text-xs text-muted-foreground">{protocolMap[preset.protocol]} · {preset.models.join(", ")}</p></div><Button variant="outline" disabled={busy} onClick={() => { setFailure(""); void onApply(preset).then((message) => { if (message) setFailure(message); }); }}>添加</Button></div><p className="mt-2 text-xs text-muted-foreground">{preset.note}</p></div>)}{!filteredList.length && <p className="py-8 text-center text-sm text-muted-foreground">没有匹配的预设。</p>}</div><div className="mt-5 flex justify-end"><Button variant="outline" disabled={busy} onClick={onClose}>关闭</Button></div></Dialog>;
}

function ToolConfigDialog({ config, onDirty, onClose, onSaved }: { config: ToolConfigReadView; onDirty: (dirty: boolean) => void; onClose: () => void; onSaved: () => void }) {
  const initialDraftMap = useMemo<Record<string, string>>(() => Object.fromEntries(config.managedValueList.filter((item) => !item.redacted).map((item) => [item.keyPath.join("\u001f"), editableConfigValue(item.value)])), [config]);
  const [draftMap, setDraftMap] = useState<Record<string, string>>(initialDraftMap);
  const [preview, setPreview] = useState<ToolConfigPreviewView>();
  const [previewBusy, setPreviewBusy] = useState(false);
  const [previewError, setPreviewError] = useState("");
  const [saveBusy, setSaveBusy] = useState(false);
  const [saveError, setSaveError] = useState("");
  const [mode, setMode] = useState<ToolMode>("direct");
  const [closeRequested, setCloseRequested] = useState(false);
  const isDirty = JSON.stringify(initialDraftMap) !== JSON.stringify(draftMap);
  useEffect(() => { onDirty(isDirty); return () => onDirty(false); }, [isDirty, onDirty]);
  const requestClose = () => {
    if (previewBusy || saveBusy) return;
    if (isDirty) {
      setCloseRequested(true);
      return;
    }
    onClose();
  };
  const previewConfig = async () => {
    if (previewBusy || saveBusy) return;
    setPreviewBusy(true); setPreviewError(""); setSaveError(""); setPreview(undefined);
    try {
      const result = await api.toolPreviewConfig({
        toolId: config.toolId,
        expectedConfigHash: config.configHash,
        expectedCliRevision: config.cliRevision,
        patchList: config.managedValueList.filter((item) => !item.redacted).map((item) => {
          const draftValue = draftMap[item.keyPath.join("\u001f")];
          return { keyPath: item.keyPath, value: !item.present && draftValue === "" ? null : draftValue ?? null };
        }),
      });
      setPreview(result);
    } catch (error) {
      setPreviewError(errorMessage(error));
    } finally {
      setPreviewBusy(false);
    }
  };
  const publishConfig = async () => {
    if (previewBusy || saveBusy || config.readOnly || !isDirty || !preview || preview.readOnly) return;
    setSaveBusy(true); setSaveError("");
    try {
      await api.toolPublishConfig({
        operationId: crypto.randomUUID(),
        toolId: config.toolId,
        mode,
        expectedConfigHash: config.configHash,
        expectedCliRevision: preview.cliRevision,
        patchList: config.managedValueList.filter((item) => !item.redacted).map((item) => {
          const draftValue = draftMap[item.keyPath.join("\u001f")];
          return { keyPath: item.keyPath, value: !item.present && draftValue === "" ? null : draftValue ?? null };
        }),
        confirm: true,
      });
      onSaved();
    } catch (error) {
      setSaveError(errorMessage(error));
    } finally {
      setSaveBusy(false);
    }
  };
  return <Dialog title={`${config.toolId.replace(/_/g, " ")} · 受管配置详情`} closeDisabled={previewBusy || saveBusy} onClose={requestClose}>
    <fieldset disabled={previewBusy || saveBusy} className="space-y-3 text-xs [&_button]:min-h-11 [&_input]:min-h-11">
      <p className="rounded-md border bg-muted/30 p-3 text-foreground">{config.readOnly ? "当前为只读快照，工具版本或受管字段尚未核实，不能写入工具原生配置。" : "当前契约允许发布受管字段；发布前会再次校验文件哈希并保留加密恢复点。"}</p>
      <Label htmlFor="tool-config-mode" className="block">发布模式<Select value={mode} onValueChange={(value) => { if (value === "direct" || value === "routing" || value === "aggregation") setMode(value); }}><SelectTrigger id="tool-config-mode" className="mt-1 min-h-9"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="direct">直连</SelectItem><SelectItem value="routing">路由</SelectItem><SelectItem value="aggregation">聚合</SelectItem></SelectContent></Select></Label>
      <dl className="space-y-2">
        <div><dt className="text-muted-foreground">路径标识</dt><dd className="mt-1 break-all font-mono">{config.pathId}</dd></div>
        <div><dt className="text-muted-foreground">格式</dt><dd className="mt-1">{config.format}</dd></div>
        {config.cliRevision != null && <div><dt className="text-muted-foreground">Agent Dock 受管选用</dt><dd className="mt-1">修订 {config.cliRevision} · 选用变化后需重新读取</dd></div>}
        <div><dt className="text-muted-foreground">配置哈希</dt><dd className="mt-1 break-all font-mono">{config.configHash}</dd></div>
      </dl>
      {config.readOnlyReason && <p className="leading-5 text-muted-foreground">{config.readOnlyReason}</p>}
      <div>
        <h3 className="mb-2 font-medium">受管字段</h3>
        {config.managedValueList.length ? <div className="space-y-2">{config.managedValueList.map((item) => { const fieldKey = item.keyPath.join("\u001f"); const fieldID = `tool-config-${fieldKey}`; return <div key={fieldKey} className="rounded-md border p-3"><p className="break-all font-mono">{item.keyPath.join(".")}</p>{item.redacted ? <p className="mt-1 text-muted-foreground">已脱敏，不能从通用预览入口编辑</p> : <Label htmlFor={fieldID} className="mt-2 block"><span className="sr-only">{item.keyPath.join(".")} 预览值</span><Input id={fieldID} className="min-h-9 font-mono text-xs" value={draftMap[fieldKey] ?? ""} onChange={(event) => { setDraftMap((draft) => ({ ...draft, [fieldKey]: event.target.value })); setPreview(undefined); }} placeholder={item.present ? "当前值" : "未设置"} /></Label>}</div>; })}</div> : <p className="text-muted-foreground">当前契约没有声明可读取的受管字段。</p>}
      </div>
      {config.managedValueList.length > 0 && <div className="rounded-md border bg-muted/30 p-3"><div className="flex flex-wrap items-center justify-between gap-3"><div><p className="font-medium">差异预览与发布</p><p className="mt-1 text-muted-foreground">先基于当前 SHA-256 生成内存差异；写入会再次校验哈希并使用加密恢复点。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-9" disabled={previewBusy} onClick={() => void previewConfig()}>{previewBusy ? "生成中…" : "生成差异"}</Button><Button className="min-h-9" disabled={config.readOnly || saveBusy || !isDirty || !preview || preview.readOnly || !preview.diffList.some((item) => item.changed)} onClick={() => void publishConfig()}>{saveBusy ? "发布中…" : "发布受管字段"}</Button></div></div>{previewError && <Alert variant="destructive" className="mt-3"><AlertTitle>差异预览失败</AlertTitle><AlertDescription className="break-words">{previewError}</AlertDescription></Alert>}{saveError && <Alert variant="destructive" className="mt-3"><AlertTitle>配置发布失败</AlertTitle><AlertDescription className="break-words">{saveError}</AlertDescription></Alert>}{preview && <div className="mt-3 space-y-2">{preview.diffList.filter((item) => item.changed).map((item) => <div key={item.keyPath.join(".")} className="rounded border bg-card p-2"><p className="font-mono">{item.keyPath.join(".")}</p><p className="mt-1 break-all text-muted-foreground">{item.redacted ? "已脱敏" : `原值：${item.before ?? "（未设置）"}`}</p><p className="mt-1 break-all">{item.redacted ? "新值：已脱敏" : `新值：${item.after ?? "（未设置）"}`}</p></div>)}{!preview.diffList.some((item) => item.changed) && <p className="text-muted-foreground">没有受管字段变化。</p>}</div>}</div>}
      {preview?.readOnly && <p role="status" className="rounded-md border bg-muted/30 p-3 leading-5">{preview.readOnlyReason ?? "当前版本无法核实，请重新读取配置后再发布。"}</p>}
    </fieldset>
    {closeRequested && <div className="mt-4 rounded-md border border-amber-500/60 bg-amber-500/10 p-3 text-sm" role="alertdialog" aria-label="确认丢弃工具配置草稿"><p className="font-medium">有未保存的差异预览草稿</p><p className="mt-1 text-xs leading-5 text-muted-foreground">关闭后当前字段编辑和差异预览会被丢弃。</p><div className="mt-3 flex justify-end gap-2"><Button variant="outline" onClick={() => setCloseRequested(false)}>继续编辑</Button><Button variant="destructive" onClick={() => { setCloseRequested(false); onClose(); }}>丢弃并关闭</Button></div></div>}
    <div className="mt-5 flex justify-end"><Button variant="outline" onClick={requestClose}>关闭</Button></div>
  </Dialog>;
}

function editableConfigValue(value?: string | null): string {
  if (!value) return "";
  try {
    const parsed: unknown = JSON.parse(value);
    return typeof parsed === "string" ? parsed : value;
  } catch {
    return value;
  }
}

function RoutingForm({ config, busy, onDirty, onSave }: { config: RoutingConfig; busy: boolean; onDirty: (dirty: boolean) => void; onSave: (patch: Omit<RoutingConfig, "toolId" | "revision">) => void }) {
  const initial = useMemo(() => ({ maxAttempts: config.maxAttempts, firstByteTimeoutSeconds: config.firstByteTimeoutSeconds, idleTimeoutSeconds: config.idleTimeoutSeconds, logicalTimeoutSeconds: config.logicalTimeoutSeconds, failoverEnabled: config.failoverEnabled, circuitFailureThreshold: config.circuitFailureThreshold, circuitSuccessThreshold: config.circuitSuccessThreshold, circuitOpenSeconds: config.circuitOpenSeconds, halfOpenMaxProbes: config.halfOpenMaxProbes, pricingModelSource: config.pricingModelSource }), [config]);
  const [draft, setDraft] = useState(initial);
  const isDirty = JSON.stringify(initial) !== JSON.stringify(draft);
  useEffect(() => { onDirty(isDirty); }, [isDirty, onDirty]);
  const updateNumber = (key: keyof typeof draft, value: string) => setDraft((old) => ({ ...old, [key]: Number(value) }));
  return <form aria-describedby="routing-form-note" className="max-w-3xl rounded-lg border bg-card p-6" onSubmit={(event) => { event.preventDefault(); onSave(draft); }}><fieldset disabled={busy} className="grid gap-4 md:grid-cols-2"><label htmlFor="routing-max-attempts" className="text-sm">最大尝试次数<Input id="routing-max-attempts" type="number" min={1} max={3} value={draft.maxAttempts} onChange={(event) => updateNumber("maxAttempts", event.target.value)} /></label><label htmlFor="routing-first-byte-timeout" className="text-sm">首字节超时（秒）<Input id="routing-first-byte-timeout" type="number" min={1} max={3600} value={draft.firstByteTimeoutSeconds} onChange={(event) => updateNumber("firstByteTimeoutSeconds", event.target.value)} /></label><label htmlFor="routing-idle-timeout" className="text-sm">空闲超时（秒）<Input id="routing-idle-timeout" type="number" min={1} max={3600} value={draft.idleTimeoutSeconds} onChange={(event) => updateNumber("idleTimeoutSeconds", event.target.value)} /></label><label htmlFor="routing-logical-timeout" className="text-sm">逻辑请求超时（秒）<Input id="routing-logical-timeout" type="number" min={1} max={86400} value={draft.logicalTimeoutSeconds} onChange={(event) => updateNumber("logicalTimeoutSeconds", event.target.value)} /></label><label htmlFor="routing-circuit-failure-threshold" className="text-sm">熔断失败阈值<Input id="routing-circuit-failure-threshold" type="number" min={1} max={100} value={draft.circuitFailureThreshold} onChange={(event) => updateNumber("circuitFailureThreshold", event.target.value)} /></label><label htmlFor="routing-circuit-success-threshold" className="text-sm">熔断恢复阈值<Input id="routing-circuit-success-threshold" type="number" min={1} max={100} value={draft.circuitSuccessThreshold} onChange={(event) => updateNumber("circuitSuccessThreshold", event.target.value)} /></label><label htmlFor="routing-circuit-open-seconds" className="text-sm">熔断冷却（秒）<Input id="routing-circuit-open-seconds" type="number" min={1} max={86400} value={draft.circuitOpenSeconds} onChange={(event) => updateNumber("circuitOpenSeconds", event.target.value)} /></label><label htmlFor="routing-half-open-probes" className="text-sm">半开探针数（固定 1）<Input id="routing-half-open-probes" type="number" min={1} max={1} value={draft.halfOpenMaxProbes} onChange={(event) => updateNumber("halfOpenMaxProbes", event.target.value)} /></label><label htmlFor="routing-failover-enabled" className="flex min-h-11 items-center gap-2 text-sm"><Checkbox id="routing-failover-enabled" checked={draft.failoverEnabled} onCheckedChange={(checked) => setDraft({ ...draft, failoverEnabled: checked === true })} />启用故障转移</label><label htmlFor="routing-pricing-model" className="text-sm">计价模型<Select value={draft.pricingModelSource} onValueChange={(value) => { if (value === "request" || value === "response") setDraft({ ...draft, pricingModelSource: value }); }}><SelectTrigger id="routing-pricing-model" className="mt-1 min-h-11 w-full bg-card"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="request">请求模型</SelectItem><SelectItem value="response">响应模型</SelectItem></SelectContent></Select></label></fieldset><p id="routing-form-note" className="mt-4 text-xs text-muted-foreground">服务端会校验首字节 ≤ 空闲 ≤ 逻辑请求超时。熔断按真实请求探测恢复；工具接管、多协议转换和自动重试仍受兼容性门禁约束。</p><Button type="submit" className="mt-5" disabled={busy || !isDirty}><Check size={16} />保存策略</Button></form>;
}

function SettingsForm({ settings, paths, wslDiscovery, wslPathPreview, backupList, backupStorageUsage, busy, onDirty, onPreviewWslPath, onCreateBackup, onCleanupBackups, onSave }: { settings: SettingsView; paths?: PathsView; wslDiscovery?: WslDiscoveryView; wslPathPreview?: WslPathPreviewView; backupList: import("/src/api").BackupView[]; backupStorageUsage?: import("/src/api").BackupStorageUsage; busy: boolean; onDirty: (dirty: boolean) => void; onPreviewWslPath: (distributionId: string, linuxPath: string) => void; onCreateBackup: () => void; onCleanupBackups: () => void; onSave: (patch: Omit<SettingsView, "revision">) => Promise<void> }) {
  const [draft, setDraft] = useState(settings);
  const [openError, setOpenError] = useState("");
  const [wslDistributionID, setWslDistributionID] = useState(wslDiscovery?.distributionList[0]?.distributionId ?? "");
  const [wslLinuxPath, setWslLinuxPath] = useState("/home");
  const isDirty = JSON.stringify(settings) !== JSON.stringify(draft);
  useEffect(() => { onDirty(isDirty); }, [isDirty, onDirty]);
  useEffect(() => {
    const distributionList = wslDiscovery?.distributionList ?? [];
    setWslDistributionID((current) => distributionList.some((item) => item.distributionId === current) ? current : distributionList[0]?.distributionId ?? "");
  }, [wslDiscovery?.distributionList]);
  return <div className="max-w-2xl space-y-6"><Card><CardHeader><CardTitle>基础设置</CardTitle><CardDescription>保存界面主题、语言、回环监听端口和自动备份策略。</CardDescription></CardHeader><CardContent><form onSubmit={(event) => { event.preventDefault(); const { revision: _revision, ...patch } = draft; void onSave(patch); }}><fieldset disabled={busy} className="space-y-4"><legend className="sr-only">基础设置字段</legend>
    <label htmlFor="settings-theme" className="grid gap-2 text-sm sm:grid-cols-[8rem_1fr] sm:items-center">主题<Select value={draft.theme} onValueChange={(value) => { if (value === "system" || value === "light" || value === "dark") setDraft({ ...draft, theme: value }); }}><SelectTrigger id="settings-theme" className="w-full bg-card"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="system">跟随系统</SelectItem><SelectItem value="light">浅色</SelectItem><SelectItem value="dark">深色</SelectItem></SelectContent></Select></label>
    <label htmlFor="settings-language" className="grid gap-2 text-sm sm:grid-cols-[8rem_1fr] sm:items-center">语言<Select value={draft.language} onValueChange={(value) => { if (value === "zh-CN" || value === "en") setDraft({ ...draft, language: value }); }}><SelectTrigger id="settings-language" className="w-full bg-card"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="zh-CN">简体中文</SelectItem><SelectItem value="en">English（界面翻译尚未完成）</SelectItem></SelectContent></Select></label>
    <label htmlFor="settings-port" className="grid gap-2 text-sm sm:grid-cols-[8rem_1fr] sm:items-center">回环监听端口<Input id="settings-port" type="number" min={1024} max={65535} required className="max-w-40" value={draft.listenPort} onChange={(event) => setDraft({ ...draft, listenPort: Number(event.target.value) })} /></label>
    <label htmlFor="settings-backup-policy" className="grid gap-2 text-sm sm:grid-cols-[8rem_1fr] sm:items-center">备份策略<Select value={draft.backupPolicy} onValueChange={(value) => { if (value === "on_change" || value === "daily" || value === "manual") setDraft({ ...draft, backupPolicy: value }); }}><SelectTrigger id="settings-backup-policy" className="w-full bg-card"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="on_change">配置变更时</SelectItem><SelectItem value="daily">每天</SelectItem><SelectItem value="manual">手动</SelectItem></SelectContent></Select></label>
    <div className="rounded-md border bg-muted/30 p-4"><label htmlFor="settings-local-provider" className="flex min-h-11 cursor-pointer items-center gap-3 text-sm font-medium"><Checkbox id="settings-local-provider" checked={draft.allowLocalProvider ?? false} aria-describedby="settings-local-provider-help" onCheckedChange={(checked) => setDraft({ ...draft, allowLocalProvider: checked === true })} />允许本机／私网 Provider</label><p id="settings-local-provider-help" className="mt-1 text-sm leading-6 text-muted-foreground">仅对 “本地”分类生效。开启后，连接测试和路由可访问本机及私网服务，并将凭据发送给所配服务。云元数据和链路本地地址始终拒绝；关闭后阻止新的连接尝试。</p></div>
    <p id="settings-runtime-note" className="text-xs text-muted-foreground">路由监听状态和自动备份调度由桌面后台读取并执行。</p>
  </fieldset><Button type="submit" className="mt-5" disabled={busy || !isDirty}>{busy ? "保存中…" : "保存设置"}</Button></form></CardContent></Card>
  {paths && <Card><CardHeader><CardTitle>固定数据目录</CardTitle><CardDescription>所有应用数据固定保存在程序目录下的 config 目录。</CardDescription></CardHeader><CardContent><div className="mb-4 flex flex-wrap gap-2">{([ ["config", "配置"], ["backups", "备份"], ["logs", "日志"], ["skills", "Skills"], ["sessions", "会话"] ] as const).map(([directory, label]) => <Button key={directory} variant="outline" onClick={() => { void api.openDirectory(directory).catch((error: unknown) => setOpenError(errorMessage(error))); }}>打开{label}目录</Button>)}</div>{openError && <Alert variant="destructive" className="mb-3"><AlertTitle>目录暂时无法打开</AlertTitle><AlertDescription className="break-words">{openError}</AlertDescription></Alert>}<dl className="space-y-3 text-xs">{Object.entries(paths).map(([key, value]) => <div key={key}><dt className="text-muted-foreground">{key}</dt><dd className="mt-1 break-all font-mono">{value}</dd></div>)}</dl></CardContent></Card>}
  {wslDiscovery && <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><div><CardTitle>WSL 配置发现</CardTitle><CardDescription>仅列出 Windows 当前可见的 WSL 发行版，不读取或写入发行版内文件。</CardDescription></div><Badge variant={wslDiscovery.status === "discovered" ? "default" : wslDiscovery.status === "no_distribution" ? "secondary" : "outline"}>{wslDiscovery.status === "discovered" ? `已发现 ${wslDiscovery.distributionList.length} 个发行版` : wslDiscovery.status === "no_distribution" ? "未发现发行版" : wslDiscovery.status === "unsupported_platform" ? "当前平台不适用" : "暂不可用"}</Badge></div></CardHeader><CardContent><p className="text-sm text-muted-foreground">{wslDiscovery.readOnlyReason}</p>{wslDiscovery.distributionList.length > 0 && <div className="mt-3 grid gap-2 sm:grid-cols-2" role="list" aria-label="已发现的 WSL 发行版">{wslDiscovery.distributionList.map((distribution) => <Card key={distribution.distributionId} size="sm" role="listitem"><CardContent className="px-3 py-2 text-sm font-medium">{distribution.distributionId}</CardContent></Card>)}</div>}<div className="mt-4 rounded-md border bg-muted/30 p-3"><p className="text-sm font-medium">预览 Linux 路径转换</p><p className="mt-1 text-xs text-muted-foreground">仅调用 WSL 的 `wslpath -w`，用于核对路径映射；不会启动工具或发布配置。</p><div className="mt-3 grid gap-2 sm:grid-cols-[1fr_1fr_auto]"><Select value={wslDistributionID} disabled={busy || !wslDiscovery.distributionList.length} onValueChange={setWslDistributionID}><SelectTrigger aria-label="WSL 发行版" className="min-h-11 bg-card"><SelectValue placeholder="选择发行版" /></SelectTrigger><SelectContent>{wslDiscovery.distributionList.map((distribution) => <SelectItem key={distribution.distributionId} value={distribution.distributionId}>{distribution.distributionId}</SelectItem>)}</SelectContent></Select><Input aria-label="Linux 路径" value={wslLinuxPath} disabled={busy || !wslDiscovery.distributionList.length} onChange={(event) => setWslLinuxPath(event.target.value)} placeholder="例如 /home/user/.codex/config.toml" /><Button variant="outline" disabled={busy || !wslDistributionID || !wslLinuxPath} onClick={() => onPreviewWslPath(wslDistributionID, wslLinuxPath)}>预览转换</Button></div>{wslPathPreview && <Card size="sm" className="mt-3" role="status" aria-live="polite"><CardContent className="px-3 py-2 text-xs"><div className="flex flex-wrap items-center gap-2"><Badge variant={wslPathPreview.status === "resolved" ? "default" : "outline"}>{wslPathPreview.status === "resolved" ? "已解析" : "未解析"}</Badge><span className="font-mono">{wslPathPreview.linuxPath}</span></div>{wslPathPreview.windowsPath && <p className="mt-2 break-all font-mono">Windows 路径：{wslPathPreview.windowsPath}</p>}<p className="mt-2 text-muted-foreground">{wslPathPreview.readOnlyReason}</p></CardContent></Card>}</div><p className="mt-3 text-xs text-muted-foreground">配置路径状态：{wslDiscovery.configPathStatus}。待 D13 核实路径转换、权限和执行归属后才会开放 WSL 配置读写。</p></CardContent></Card>}
  <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><div><CardTitle>恢复点与备份占用</CardTitle><CardDescription>占用统计扫描固定备份目录中的普通文件，不跟随符号链接；清理会保留 pending 或快照引用。</CardDescription></div><div className="flex gap-2"><Button variant="outline" disabled={busy} onClick={onCleanupBackups}>清理旧恢复点</Button><Button disabled={busy} onClick={onCreateBackup}>立即备份</Button></div></div></CardHeader><CardContent><p className="text-sm">当前占用：{backupStorageUsage ? formatBackupBytes(backupStorageUsage.totalBytes) : "读取中"} · {backupStorageUsage?.fileCount ?? 0} 个文件</p>{Boolean(backupStorageUsage?.issueCount) && <p role="status" className="mt-1 text-xs text-destructive">扫描不完整：{backupStorageUsage?.issueCount} 个目录项无法核实，显示容量可能偏低。</p>}<h3 className="mt-5 text-sm font-medium">数据库恢复点</h3>{backupList.length ? <Table className="mt-2 text-left text-xs"><TableCaption className="sr-only">数据库恢复点列表</TableCaption><TableHeader><TableRow><TableHead className="px-3 py-2">创建时间</TableHead><TableHead className="px-3 py-2">大小</TableHead><TableHead className="px-3 py-2">内容哈希</TableHead></TableRow></TableHeader><TableBody>{backupList.slice(0, 10).map((backup) => <TableRow key={backup.backupId}><TableCell className="whitespace-nowrap px-3 py-2">{formatUTC(backup.createdAt)}</TableCell><TableCell className="whitespace-nowrap px-3 py-2">{(backup.fileSize / 1024).toFixed(1)} KiB</TableCell><TableCell className="break-all px-3 py-2 font-mono text-muted-foreground">{backup.contentHash}</TableCell></TableRow>)}</TableBody></Table> : <p className="mt-2 text-sm text-muted-foreground">尚无数据库恢复点。</p>}</CardContent></Card>
  </div>;
}

function formatBackupBytes(byteCount: number): string {
  if (byteCount < 1024 * 1024) return `${(byteCount / 1024).toFixed(1)} KiB`;
  if (byteCount < 1024 * 1024 * 1024) return `${(byteCount / (1024 * 1024)).toFixed(1)} MiB`;
  return `${(byteCount / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
}

function bytesToBase64(byteArray: Uint8Array): string {
  let binary = "";
  const chunkSize = 0x8000;
  for (let offset = 0; offset < byteArray.length; offset += chunkSize) {
    binary += String.fromCharCode(...byteArray.subarray(offset, Math.min(offset + chunkSize, byteArray.length)));
  }
  return btoa(binary);
}

function base64ToUint8Array(value: string): Uint8Array {
  const binary = atob(value);
  const byteArray = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) byteArray[index] = binary.charCodeAt(index);
  return byteArray;
}

function base64ToArrayBuffer(value: string): ArrayBuffer {
  const byteArray = base64ToUint8Array(value);
  return byteArray.buffer.slice(byteArray.byteOffset, byteArray.byteOffset + byteArray.byteLength) as ArrayBuffer;
}


