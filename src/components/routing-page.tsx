import type { ComponentType } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import type { Provider, RoutingConfig, RuntimeStatusView, ToolBinding, ToolId } from "../api";
import { routingAggregationPath } from "../routes";
import { RoutingAliasEditor } from "./routing-alias-editor";
import { RoutingAggregationEditor } from "./routing-aggregation-editor";
import { RoutingDetails } from "./routing-details";
import { RoutingQueueEditor } from "./routing-queue-editor";
import { RoutingTokenPanel } from "./routing-token-panel";
import { RoutingNativePanel } from "./routing-native-panel";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent } from "./ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

export type RoutingFormProps = {
  config: RoutingConfig;
  busy: boolean;
  onDirty: (dirty: boolean) => void;
  onSave: (patch: Omit<RoutingConfig, "toolId" | "revision">) => void;
};

type RoutingPageProps = {
  routingTool: ToolId;
  routingConfig: RoutingConfig;
  runtime?: RuntimeStatusView;
  binding?: ToolBinding;
  providerList: Provider[];
  busy: boolean;
  connected: boolean;
  allowLocalProvider: boolean;
  dirty: boolean;
  formDirty: boolean;
  routingQueueDirty: boolean;
  routingAliasDirty: boolean;
  routingDraftVersion: number;
  RoutingForm: ComponentType<RoutingFormProps>;
  onSelectTool: (toolID: ToolId) => void;
  onToggleRouting: () => void;
  onOpenRecovery: () => void;
  onFormDirty: (dirty: boolean) => void;
  onSaveRouting: (patch: Omit<RoutingConfig, "toolId" | "revision">) => void;
  onBusyChange: (busy: boolean) => void;
  onQueueDirty: (dirty: boolean) => void;
  onAliasDirty: (dirty: boolean) => void;
  onRoutingConfigChange: (config: RoutingConfig) => void;
  onNotice: (message: string) => void;
  onNativeChanged: () => Promise<void>;
};

export function RoutingPage({ routingTool, routingConfig, runtime, binding, providerList, busy, connected, allowLocalProvider, dirty, formDirty, routingQueueDirty, routingAliasDirty, routingDraftVersion, RoutingForm, onSelectTool, onToggleRouting, onOpenRecovery, onFormDirty, onSaveRouting, onBusyChange, onQueueDirty, onAliasDirty, onRoutingConfigChange, onNotice, onNativeChanged }: RoutingPageProps) {
  const location = useLocation();
  const navigate = useNavigate();
  const isAggregationRoute = location.pathname === routingAggregationPath;
  const routingDescription = runtime?.listening
    ? runtime.activeTools.length
      ? `回环服务正在监听，已启用工具：${runtime.activeTools.join("、")}。`
      : "回环服务正在监听，当前没有已启用的工具路径。"
    : "回环服务未监听。";
  return <>
    <div className="mb-5"><h2 className="text-2xl font-semibold">本地路由策略</h2><p className="mt-1 text-sm text-muted-foreground">{routingDescription}请求仅会进入已核实且已启用的工具路径；其他路径会返回稳定的不支持或未授权状态。</p></div>
    <Card size="sm" className="mb-5"><CardContent className="flex flex-wrap items-center gap-3"><label htmlFor="routing-tool-select" className="text-sm">工具<Select value={routingTool} disabled={busy} onValueChange={(value) => { if (value === "codex" || value === "claude_code" || value === "gemini_cli" || value === "grok_build") onSelectTool(value); }}><SelectTrigger id="routing-tool-select" className="ml-2 min-h-11"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="codex">Codex</SelectItem><SelectItem value="claude_code">Claude Code</SelectItem><SelectItem value="gemini_cli">Gemini CLI</SelectItem><SelectItem value="grok_build">Grok Build</SelectItem></SelectContent></Select></label><Badge variant="outline">revision {routingConfig.revision}</Badge><Button variant={runtime?.listening ? "destructive" : "default"} disabled={busy || dirty || !connected} onClick={onToggleRouting}>{runtime?.listening ? "停止监听" : "启动监听"}</Button><Badge variant={runtime?.listening ? "default" : "secondary"}>{runtime?.listening ? `127.0.0.1:${runtime.port}` : "未监听"}</Badge><Button variant="outline" disabled={busy || dirty || !connected || !(routingTool === "codex" || routingTool === "claude_code")} onClick={() => navigate(routingAggregationPath)}>管理聚合成员</Button></CardContent></Card>
    <p role="status" className="mb-5 text-sm text-muted-foreground">{allowLocalProvider ? "本机／私网许可已开启，仅 “本地”分类的 Provider 可用；凭据会发送给所配服务。" : "本机／私网 Provider 连接已关闭，可在设置中显式开启；仅 “本地”分类适用。"}该许可不授予路由资格。</p>
    {(binding?.nativeProjectionPending || binding?.restartRequired) && <Card className="mb-5 border-amber-500/40 bg-amber-500/5"><CardContent className="space-y-2 py-4 text-sm"><div className="font-medium">内部路由状态与原生工具状态尚未完全一致</div>{binding.nativeProjectionPending && <p className="text-muted-foreground">Agent Dock 内部模式已提交，原生工具配置仍待按已核实契约投影；当前不会把内部状态显示为原生已生效。</p>}{binding.restartRequired && <p className="text-muted-foreground">该工具契约要求重启后生效。请在原生配置投影完成后重启工具，再回到工具配置页确认实际状态。</p>}</CardContent></Card>}
    <RoutingTokenPanel key={`token-${routingTool}`} toolID={routingTool} connected={connected} busy={busy || dirty} onBusyChange={onBusyChange} onNotice={onNotice} />
    {routingTool === "codex" && <RoutingNativePanel providerList={providerList} binding={binding} connected={connected} busy={busy || dirty} listening={runtime?.listening ?? false} onBusyChange={onBusyChange} onChanged={onNativeChanged} onNotice={onNotice} />}
    <Card className="mb-5"><CardContent className="flex flex-wrap items-center justify-between gap-3"><p className="text-sm text-muted-foreground">接管或直连恢复曾中断时，查看原操作并确认回滚方向。</p><Button variant="outline" disabled={busy || !connected} onClick={onOpenRecovery}>查看路由恢复</Button></CardContent></Card>
    {isAggregationRoute ? <>
      <RoutingAggregationEditor key={`aggregation-${routingTool}-${routingDraftVersion}`} toolId={routingTool} providerList={providerList} busy={busy || formDirty || routingAliasDirty} onBusyChange={onBusyChange} onDirty={onQueueDirty} onNotice={onNotice} />
      {(routingTool === "claude_code" || routingTool === "codex") && <RoutingAliasEditor key={`aggregation-aliases-${routingTool}-${routingDraftVersion}`} toolId={routingTool} providerList={providerList} busy={busy || routingQueueDirty} onBusyChange={onBusyChange} onDirty={onAliasDirty} onNotice={onNotice} />}
    </> : <>
      <RoutingForm key={`form-${routingTool}-${routingConfig.revision}-${routingDraftVersion}`} config={routingConfig} busy={busy || routingQueueDirty || routingAliasDirty} onDirty={onFormDirty} onSave={onSaveRouting} />
      <RoutingQueueEditor key={`queue-${routingTool}-${routingConfig.revision}-${routingDraftVersion}`} config={routingConfig} busy={busy || formDirty || routingAliasDirty} onBusyChange={onBusyChange} onDirty={onQueueDirty} onSaved={onRoutingConfigChange} onNotice={onNotice} />
    </>}
    <RoutingDetails key={routingTool} config={routingConfig} providerList={providerList} busy={busy || dirty} onBusyChange={onBusyChange} onNotice={onNotice} />
  </>;
}
