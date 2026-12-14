import { Plus, Search } from "lucide-react";
import type { Mcp } from "../api";
import { Button } from "./ui/button";
import { Badge } from "./ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "./ui/card";
import { Input } from "./ui/input";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type McpPageProps = {
  mcpList: Mcp[];
  query: string;
  nextCursor?: string | null;
  mcpReadError: string;
  mcpReadErrorKind: "search" | "page" | "";
  connected: boolean;
  busy: boolean;
  onQueryChange: (value: string) => void;
  onExport: () => void;
  onImport: () => void;
  onNativeImport: () => void;
  onBatchSync: () => void;
  onCreate: () => void;
  onEdit: (item: Mcp) => void;
  onCredentials: (item: Mcp) => void;
  onSetEnabled: (item: Mcp, enabled: boolean) => void;
  onSync: (item: Mcp, toolId: Mcp["bindingList"][number]["toolId"], expectedRevision: number) => void;
  onDelete: (item: Mcp) => void;
  onLoadMore: () => void;
  onRetryRead: () => void;
};

export function McpPage({ mcpList, query, nextCursor, connected, busy, mcpReadError, mcpReadErrorKind, onQueryChange, onExport, onImport, onNativeImport, onBatchSync, onCreate, onEdit, onCredentials, onSetEnabled, onSync, onDelete, onLoadMore, onRetryRead }: McpPageProps) {
  const filteredList = mcpReadErrorKind === "search" && mcpReadError ? [...mcpList] : mcpList.filter((item) => `${item.mcpId} ${item.name} ${item.description ?? ""} ${item.config.command ?? ""} ${item.config.url ?? ""}`.toLowerCase().includes(query.toLowerCase()));
  return <>
    <div className="mb-5 flex flex-wrap items-center justify-between gap-4"><div><h2 className="text-2xl font-semibold">MCP 服务</h2><p className="mt-1 text-sm text-muted-foreground">按工具批量启停可同步原生配置；卡片上的绑定调整需另行同步。</p></div><div className="flex flex-wrap justify-end gap-2"><Button variant="outline" disabled={!connected || busy} onClick={onExport}>导出 JSON</Button><Button variant="outline" disabled={!connected || busy} onClick={onImport}>导入 JSON</Button><Button disabled={!connected || busy} onClick={onCreate}><Plus size={16} />新增 MCP</Button></div></div>
    {mcpReadError && <Alert variant="destructive" className="mb-4"><AlertTitle>{mcpReadErrorKind === "page" ? "MCP 分页读取失败" : "MCP 搜索失败"}</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span>{mcpReadError} {mcpReadErrorKind === "page" ? "当前列表、筛选条件和分页游标已保留。" : "已保留上一次成功列表，当前关键词尚未应用。"}</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={onRetryRead}>重试读取</Button></AlertDescription></Alert>}
    <div className="mb-4 flex flex-wrap items-center gap-3"><div className="relative max-w-lg flex-1"><Search size={16} className="absolute left-3 top-3 text-muted-foreground" /><Input id="mcp-list-search" className="pl-9" value={query} onChange={(event) => onQueryChange(event.target.value)} placeholder="搜索 MCP 名称或配置" aria-label="搜索 MCP" /></div><Button variant="outline" className="min-h-11" disabled={!connected || busy} onClick={onBatchSync}>按工具批量启停</Button><Button variant="outline" disabled={!connected || busy} onClick={onNativeImport}>导入原生配置</Button></div>
    <div className="grid gap-4 md:grid-cols-2">{filteredList.map((item) => <Card key={item.mcpId} size="sm"><CardHeader className="pb-0"><div className="flex items-start justify-between gap-3"><div><CardTitle>{item.name}</CardTitle><p className="mt-1 text-xs text-muted-foreground">{item.description || "无描述"}</p></div><Badge variant="outline">revision {item.revision}</Badge></div></CardHeader><CardContent><p className="mt-4 break-all font-mono text-xs text-muted-foreground">{item.config.command ? `${item.config.command} ${item.config.argumentList.join(" ")}` : item.config.url}</p><p className="mt-3 text-xs text-muted-foreground">已绑定工具：{item.bindingList.filter((binding) => binding.enabled).map((binding) => binding.toolId).join(", ") || "无"}</p>{item.bindingList.length > 0 && <div className="mt-4 space-y-2 rounded-md border p-3"><p className="text-xs font-medium">按工具同步</p>{item.bindingList.map((binding) => <div key={binding.toolId} className="flex flex-wrap items-center justify-between gap-2 text-xs"><span>{binding.toolId} · {binding.enabled ? "绑定已启用" : "绑定已禁用"} · revision {binding.revision}</span><Button variant="outline" className="min-h-9 px-3 text-xs" disabled={!connected || busy} onClick={() => onSync(item, binding.toolId, binding.revision)}>同步到工具</Button></div>)}</div>}<div className="mt-4 flex flex-wrap gap-2"><Button variant="outline" disabled={busy} onClick={() => onEdit(item)}>编辑</Button><Button variant="outline" disabled={busy || !item.config.credentialSlotList.length} onClick={() => onCredentials(item)}>凭据</Button><Button variant="outline" disabled={busy || !item.bindingList.length} onClick={() => onSetEnabled(item, true)}>启用全部绑定</Button><Button variant="outline" disabled={busy || !item.bindingList.length} onClick={() => onSetEnabled(item, false)}>禁用全部绑定</Button><Button variant="ghost" disabled={busy} className="text-destructive" onClick={() => onDelete(item)}>删除</Button></div></CardContent></Card>)}{!filteredList.length && <Card size="sm" className="col-span-full"><CardContent className="px-6 py-14 text-center text-sm text-muted-foreground">{query ? "没有匹配的 MCP 服务。" : "还没有 MCP 服务。"}</CardContent></Card>}</div>
    {nextCursor && !mcpReadError && <Button variant="outline" className="mt-4" disabled={busy} onClick={onLoadMore}>加载更多</Button>}
  </>;
}
