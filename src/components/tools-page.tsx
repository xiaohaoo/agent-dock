import type { ToolBinding, ToolDetection, ToolId, ToolMode, ToolPendingOperationView } from "../api";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "./ui/card";
import { Label } from "./ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Progress } from "./ui/progress";

type ToolsPageProps = {
  toolList: ToolDetection[];
  toolBindingMap: Record<string, ToolBinding>;
  toolPendingOperationList: ToolPendingOperationView[];
  busy: boolean;
  connected: boolean;
  toolReadError: string;
  onRefreshPending: () => void;
  onRefreshTools: () => void;
  onRetryRead: () => void;
  onRecoverPending: (item: ToolPendingOperationView) => void;
  onSetMode: (toolId: ToolId, binding: ToolBinding, mode: ToolMode) => void;
  onReadConfiguration: (toolId: ToolId) => void;
  onDirectSwitch: (toolId: ToolId) => void;
};

function operationStatusLabel(status: ToolPendingOperationView["operation"]): string {
  const phaseLabelMap: Record<string, string> = { preparing: "准备中", committing: "提交中", waiting_user: "等待处理", completed: "已完成", failed: "失败", recovery_required: "需要恢复" };
  return phaseLabelMap[status.phase ?? status.status] ?? status.status;
}

function detectionStatus(tool: ToolDetection): { label: string; variant: "default" | "secondary" | "destructive" | "outline" } {
  if (tool.capabilityState === "invalid") return { label: "配置不可读", variant: "destructive" };
  if (tool.detected) return { label: "已发现配置", variant: "default" };
  if (tool.pathId) return { label: "配置不存在", variant: "secondary" };
  return { label: "路径待核实", variant: "outline" };
}

export function ToolsPage({ toolList, toolBindingMap, toolPendingOperationList, busy, connected, toolReadError, onRefreshPending, onRefreshTools, onRetryRead, onRecoverPending, onSetMode, onReadConfiguration, onDirectSwitch }: ToolsPageProps) {
  return <>
    <h2 className="text-2xl font-semibold">工具配置发现</h2>
    <p className="mt-2 text-sm text-muted-foreground">只检查有来源依据的路径。未核实版本不会开放原生文件写入；内部模式切换会明确标记原生投影待处理。</p>
    {toolReadError && <Alert variant="destructive" className="mt-4"><AlertTitle>工具发现读取失败</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span>{toolReadError} {toolList.length ? "已保留上一次成功发现结果。" : "当前没有可用的发现结果。"}</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={onRetryRead}>重试发现</Button></AlertDescription></Alert>}
    {toolPendingOperationList.length > 0 && <section className="mt-5" role="region" aria-labelledby="pending-tool-operations-heading"><Alert variant="destructive" className="border-amber-500/50 bg-amber-500/5 text-amber-900 dark:text-amber-100"><AlertDescription><div className="flex flex-wrap items-center justify-between gap-3"><span><strong id="pending-tool-operations-heading">有配置发布需要恢复</strong><span className="ml-2">应用启动时发现未完成的原生配置发布，恢复依据已保留。</span></span><div className="flex items-center gap-2"><Badge variant="secondary">{toolPendingOperationList.length} 项</Badge><Button variant="outline" className="min-h-9" disabled={busy} onClick={onRefreshPending}>重新查询</Button></div></div></AlertDescription></Alert><div className="mt-3 space-y-2">{toolPendingOperationList.map((item) => <div key={item.operation.operationId} className="rounded-md border border-amber-500/40 bg-card px-3 py-3 text-xs"><div className="flex flex-wrap items-center justify-between gap-2"><strong>{item.toolId.replace(/_/g, " ")} · {item.operationType}</strong><Badge variant={item.operation.status === "recovery_required" ? "destructive" : "outline"}>{operationStatusLabel(item.operation)}</Badge></div><p className="mt-2 break-all font-mono text-[11px] text-muted-foreground">操作 ID：{item.operation.operationId}</p><p className="mt-1 text-muted-foreground">恢复状态：{item.operation.recoveryState === "required" ? "需要恢复" : "待处理"} · 文件数：{item.operation.files.length}</p><Progress className="mt-2 max-w-md" aria-label={`配置操作 ${item.operation.operationId} 进度`} value={item.operation.progressTotal && item.operation.progressTotal > 0 ? Math.min(100, Math.max(0, item.operation.progressCurrent / item.operation.progressTotal * 100)) : undefined} /><Button variant="destructive" className="mt-3 min-h-9" disabled={busy || item.operation.status !== "recovery_required"} onClick={() => onRecoverPending(item)}>{item.operationType === "routing_takeover" || item.operationType === "routing_restore" ? "查看路由恢复" : ["mcp_tool_sync", "mcp_tool_batch_sync"].includes(item.operationType) ? "查看 MCP 恢复" : ["prompt_tool_sync", "prompt_native_import"].includes(item.operationType) ? "查看 Prompt 恢复" : "确认回滚"}</Button></div>)}</div></section>}
    {toolList.length ? <div className="mt-6 grid gap-4 md:grid-cols-2 lg:grid-cols-3">{toolList.map((tool) => { const binding = toolBindingMap[tool.toolId]; const versionLabel = tool.version ? `版本：${tool.version}${tool.versionSource === "path_unique_candidate" ? "（PATH 唯一候选）" : ""}` : "版本：未知"; const status = detectionStatus(tool); return <Card key={tool.toolId} size="sm"><CardHeader className="pb-0"><div className="flex items-start justify-between gap-3"><CardTitle>{tool.toolId.replace(/_/g, " ")}</CardTitle><Badge variant={status.variant}>{status.label}</Badge></div><p className="mt-2 text-xs text-muted-foreground">{tool.readOnlyReason}</p></CardHeader><CardContent>{binding && <div className="mt-3 rounded-md border bg-muted/30 p-3 text-xs"><div className="flex flex-wrap items-center justify-between gap-2"><span>当前模式：{binding.mode === "direct" ? "直连" : binding.mode === "routing" ? "路由" : "聚合"}</span><Badge variant={binding.nativeProjectionPending ? "secondary" : "outline"}>{binding.nativeProjectionPending ? "待投影" : binding.runtimeStatus}</Badge></div>{binding.restartRequired && <Alert className="mt-2 border-amber-500/50 bg-amber-500/5"><AlertDescription>需要重启工具后才会生效。</AlertDescription></Alert>}{binding.nativeProjectionPending && <Alert className="mt-2 border-amber-500/50 bg-amber-500/5"><AlertDescription>内部模式已提交，原生工具配置待投影。</AlertDescription></Alert>}<Label htmlFor={`tool-mode-${tool.toolId}`} className="mt-3 block text-foreground">Agent Dock 内部模式<Select value={binding.mode} disabled={busy} onValueChange={(value) => { if (value === "direct" || value === "routing" || value === "aggregation") onSetMode(tool.toolId, binding, value); }}><SelectTrigger id={`tool-mode-${tool.toolId}`} className="mt-2 min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="direct">直连</SelectItem><SelectItem value="routing">路由</SelectItem><SelectItem value="aggregation">聚合</SelectItem></SelectContent></Select><span className="mt-1 block text-xs font-normal text-muted-foreground">仅更新内部绑定；原生配置投影仍需已核实版本契约。</span></Label></div>}<p className="mt-3 text-xs text-muted-foreground">{versionLabel} · 契约 v{tool.contractVersion} · {tool.capabilityState}</p>{tool.configHash && <p className="mt-1 truncate font-mono text-[10px] text-muted-foreground" title={tool.configHash}>SHA-256: {tool.configHash}</p>}<Button className="mt-4" variant="outline" disabled={busy || !connected || !tool.detected} onClick={() => onReadConfiguration(tool.toolId)}>读取受管配置</Button><Button className="ml-2 mt-4" variant="outline" disabled={busy || !connected} onClick={() => onDirectSwitch(tool.toolId)}>切换直连</Button></CardContent></Card>; })}</div> : <Card className="mt-6 border-dashed"><CardContent className="flex flex-col items-center gap-3 py-12 text-center"><Badge variant="outline">暂无工具发现结果</Badge><p className="max-w-md text-sm text-muted-foreground">当前还没有读取到工具路径。刷新会重新执行只读发现，不会创建或改写任何工具配置文件。</p><Button variant="outline" disabled={busy || !connected} onClick={onRefreshTools}>重新发现工具</Button></CardContent></Card>}
  </>;
}
