import { ArrowDown, ArrowUp, Plus, Search } from "lucide-react";
import type { Provider, QuotaView, ToolId } from "../api";
import { formatUTC } from "../lib/time";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

const protocolLabelMap: Record<Provider["protocol"], string> = {
  anthropic_messages: "Anthropic Messages",
  openai_chat: "OpenAI Chat Completions",
  openai_responses: "OpenAI Responses",
  gemini_native: "Gemini Native",
};

type ProvidersPageProps = {
  connected: boolean;
  allowLocalProvider: boolean;
  busy: boolean;
  providerList: Provider[];
  providerDisplayList: Provider[];
  quotaMap: Record<string, QuotaView>;
  nextCursor?: string | null;
  providerReadError: string;
  providerReadErrorKind: "search" | "page" | "";
  query: string;
  sort: string;
  draggedProviderID?: string;
  onQueryChange: (value: string) => void;
  onSortChange: (value: string) => void;
  onDraggedProviderIDChange: (providerID?: string) => void;
  onExport: () => void;
  onImport: () => void;
  onOpenPresets: () => void;
  onCreate: () => void;
  onView: (provider: Provider) => void;
  onEdit: (provider: Provider) => void;
  onTestConnection: (provider: Provider) => void;
  onProbeProtocol: (provider: Provider) => void;
  onCredentials: (provider: Provider) => void;
  onDelete: (provider: Provider) => void;
  onReorder: (provider: Provider, offset: number) => void;
  onRefreshQuota: (provider: Provider) => void;
  switchToolList: Array<{ toolId: ToolId; label: string }>;
  onSwitch: (provider: Provider, toolId: ToolId) => void;
  onDirectSwitch: (provider: Provider) => void;
  onLoadMore: () => void;
  onRetryRead: () => void;
};

function formatQuotaSummary(quota?: QuotaView): string {
  if (!quota) return "额度：未读取";
  if (quota.status !== "available") {
    const statusLabel = quota.status === "authentication_required" ? "需要认证" : quota.status === "unavailable" ? "暂不可用" : "未知";
  return `额度：${statusLabel}`;
  }
  const resetLabel = quota.resetAt == null ? "" : ` · 重置 ${formatUTC(quota.resetAt)}`;
  const collectedLabel = quota.collectedAt == null ? "" : ` · 采集于 ${formatUTC(quota.collectedAt)}`;
  const sourceLabel = quota.source ? ` · 来源 ${quota.source}` : "";
  return `${quota.isStale ? "过期余额" : "余额"}：${quota.remaining ?? "未知"}${resetLabel}${collectedLabel}${sourceLabel}`;
}

function quotaStatusLabel(quota?: QuotaView): string {
  if (!quota) return "余额未读取";
  if (quota.isStale) return quota.quotaKind === "api_key_allowance" ? "额度已过期" : "余额已过期";
  if (quota.status === "available" && quota.quotaKind === "api_key_allowance") return "额度已读取";
  if (quota.status === "available" && quota.isBalanceSufficient === false) return "余额不足";
  return ({
    unknown: "额度未知",
    available: "余额已读取",
    unavailable: "额度暂不可用",
    authentication_required: "需要认证",
  } as const)[quota.status];
}

function quotaStatusVariant(
  quota?: QuotaView,
): "default" | "secondary" | "destructive" | "outline" {
  if (!quota || quota.status === "unknown") return "outline";
  if (quota.status === "available") return quota.isStale || quota.isBalanceSufficient === false ? "secondary" : "default";
  if (quota.status === "authentication_required") return "secondary";
  return "destructive";
}

export function ProvidersPage({
  connected,
  allowLocalProvider,
  busy,
  providerList,
  providerDisplayList,
  quotaMap,
  nextCursor,
  query,
  sort,
  draggedProviderID,
  onQueryChange,
  onSortChange,
  onDraggedProviderIDChange,
  onExport,
  onImport,
  onOpenPresets,
  onCreate,
  onView,
  onEdit,
  onTestConnection,
  onProbeProtocol,
  onCredentials,
  onDelete,
  onReorder,
  onRefreshQuota,
  switchToolList,
  onSwitch,
  onDirectSwitch,
  onLoadMore,
  providerReadError,
  providerReadErrorKind,
  onRetryRead,
}: ProvidersPageProps) {
  const canReorder = !busy && !nextCursor && !query && sort === "manual";
  const dropProvider = (targetProvider: Provider) => {
    if (busy || !draggedProviderID) return;
    const sortedList = [...providerList].sort((left, right) => left.sortOrder - right.sortOrder);
    const draggedIndex = sortedList.findIndex((candidate) => candidate.providerId === draggedProviderID);
    const targetIndex = sortedList.findIndex((candidate) => candidate.providerId === targetProvider.providerId);
    const draggedProvider = sortedList[draggedIndex];
    onDraggedProviderIDChange();
    if (draggedProvider && draggedIndex !== targetIndex) onReorder(draggedProvider, targetIndex - draggedIndex);
  };

  return <>
    <div className="mb-5 flex flex-wrap items-center justify-between gap-4"><div><h2 className="text-2xl font-semibold">Providers</h2><p className="mt-1 text-sm text-muted-foreground">管理连接、模型与凭据，审查并切换工具的直连配置。</p></div><div className="flex flex-wrap justify-end gap-2"><Button variant="outline" disabled={!connected || busy} onClick={onExport}>导出 JSON</Button><Button variant="outline" disabled={!connected || busy} onClick={onImport}>导入 JSON</Button><Button variant="outline" disabled={!connected || busy} onClick={onOpenPresets}>使用内置预设</Button><Button disabled={!connected || busy} onClick={onCreate}><Plus size={16} />新增 Provider</Button></div></div>
    <p role="status" className="mb-4 text-sm text-muted-foreground">{allowLocalProvider ? "本机／私网许可已开启：仅 “本地”分类可连接这些地址，凭据会发送给所配服务。" : "本机／私网连接默认关闭，可在设置中显式开启；仅 “本地”分类适用。"}</p>
    {providerReadError && <Alert variant="destructive" className="mb-4"><AlertTitle>{providerReadErrorKind === "page" ? "Provider 分页读取失败" : "Provider 搜索失败"}</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span>{providerReadError} {providerReadErrorKind === "page" ? "当前列表、筛选条件和分页游标已保留。" : "已保留上一次成功列表，当前关键词尚未应用。"}</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={onRetryRead}>重试读取</Button></AlertDescription></Alert>}
    <div className="mb-4 flex items-center gap-3"><div className="relative max-w-lg flex-1"><Search size={16} className="absolute left-3 top-3 text-muted-foreground" /><Input id="provider-list-search" className="pl-9" value={query} onChange={(event) => onQueryChange(event.target.value)} placeholder="搜索名称、域名或模型" aria-label="搜索 Provider" /></div><Select value={sort} onValueChange={onSortChange}><SelectTrigger id="provider-list-sort" aria-label="排序方式" className="min-h-11 w-44"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="manual">自定义顺序</SelectItem><SelectItem value="name">名称排序</SelectItem></SelectContent></Select></div>
    <div className="rounded-lg border bg-card"><Table className="text-left"><TableCaption className="sr-only">Provider 连接列表</TableCaption><TableHeader className="bg-muted/50 text-xs text-muted-foreground"><TableRow><TableHead className="px-4">连接</TableHead><TableHead className="px-4">协议与模型</TableHead><TableHead className="px-4">状态</TableHead><TableHead className="px-4">操作</TableHead></TableRow></TableHeader><TableBody>
      {providerDisplayList.map((item) => <TableRow key={item.providerId} className="border-b" draggable={canReorder} onDragStart={() => onDraggedProviderIDChange(item.providerId)} onDragEnd={() => onDraggedProviderIDChange()} onDragOver={(event) => { if (draggedProviderID && !busy) event.preventDefault(); }} onDrop={(event) => { event.preventDefault(); dropProvider(item); }}><TableCell className="max-w-72 px-4 py-4"><p className="font-medium">{item.name}<span className="ml-2 text-xs text-muted-foreground">{item.nameZh}</span></p><p className="mt-1 truncate text-xs text-muted-foreground" title={item.baseUrl}>{item.baseUrl}</p></TableCell><TableCell className="max-w-64 px-4 py-4"><p className="text-xs">{protocolLabelMap[item.protocol]}</p><p className="mt-1 break-all text-xs text-muted-foreground">{item.models.join(" · ")}</p></TableCell><TableCell className="px-4 py-4 text-xs"><Badge variant={item.enabled ? "default" : "outline"}>{item.enabled ? "已启用" : "已禁用"}</Badge><p className="mt-2 text-muted-foreground">{item.verificationState === "verified" ? "已核实" : "待核实"}</p><div className="mt-2 flex flex-wrap items-center gap-2"><Badge className="[--destructive:oklch(0.52_0.245_27.325)] dark:[--destructive:oklch(0.80_0.191_22.216)]" variant={quotaStatusVariant(quotaMap[item.providerId])}>{quotaStatusLabel(quotaMap[item.providerId])}</Badge><span className="text-muted-foreground">{formatQuotaSummary(quotaMap[item.providerId])}</span><Button variant="ghost" className="min-h-11 px-2 text-xs" disabled={busy || !connected} onClick={() => onRefreshQuota(item)}>余额详情</Button></div></TableCell><TableCell className="px-4 py-4"><div className="flex flex-wrap items-center gap-1"><Button variant="ghost" className="min-h-11" disabled={busy || !connected} onClick={() => onView(item)}>详情</Button><Button variant="ghost" className="min-h-11" disabled={busy || !connected} onClick={() => onEdit(item)}>编辑</Button><Button variant="ghost" disabled={busy} onClick={() => onTestConnection(item)}>测试连接</Button><Button variant="ghost" className="min-h-11" disabled={busy || !connected} onClick={() => onProbeProtocol(item)}>协议检查</Button><Button variant="ghost" disabled={busy} onClick={() => onCredentials(item)}>凭据</Button><Button variant="ghost" disabled={busy || !connected} onClick={() => onDirectSwitch(item)}>切换工具直连</Button>{switchToolList.length > 0 && <Select disabled={busy} onValueChange={(value) => { const tool = switchToolList.find((candidate) => candidate.toolId === value); if (tool) onSwitch(item, tool.toolId); }}><SelectTrigger aria-label={`将 ${item.name} 切换到工具`} className="min-h-8 w-32 px-2 text-xs"><SelectValue placeholder="切换内部路由" /></SelectTrigger><SelectContent>{switchToolList.map((tool) => <SelectItem key={tool.toolId} value={tool.toolId}>{tool.label}</SelectItem>)}</SelectContent></Select>}<Button variant="ghost" disabled={busy} className="text-destructive" onClick={() => onDelete(item)}>删除</Button><Button variant="ghost" disabled={!canReorder} aria-label={`上移 ${item.name}`} onClick={() => onReorder(item, -1)}><ArrowUp size={14} /></Button><Button variant="ghost" disabled={!canReorder} aria-label={`下移 ${item.name}`} onClick={() => onReorder(item, 1)}><ArrowDown size={14} /></Button></div></TableCell></TableRow>)}
      {!providerDisplayList.length && <TableRow><TableCell colSpan={4} className="px-4 py-14 text-center text-muted-foreground">{connected ? query ? "没有匹配的连接" : "还没有 Provider，添加一个连接开始配置。" : "连接本地数据库后显示实际记录。"}</TableCell></TableRow>}
    </TableBody></Table></div>
    {nextCursor && !providerReadError && <Button variant="outline" className="mt-4" disabled={busy} onClick={onLoadMore}>加载更多</Button>}
  </>;
}
