import { Link } from "react-router-dom";
import { pagePathMap } from "../routes";
import { Plus, Search } from "lucide-react";
import type { Prompt } from "../api";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "./ui/card";
import { Input } from "./ui/input";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type PromptsPageProps = {
  connected: boolean;
  busy: boolean;
  promptList: Prompt[];
  promptQuery: string;
  promptNextCursor?: string | null;
  promptReadError: string;
  promptReadErrorKind: "search" | "page" | "";
  onQueryChange: (value: string) => void;
  onExport: () => void;
  onImport: () => void;
  onSync: () => void;
  onSource: () => void;
  onNativeImport: () => void;
  onCreate: () => void;
  onEdit: (prompt: Prompt) => void;
  onEnableBindings: (prompt: Prompt, enabled: boolean) => void;
  onDelete: (prompt: Prompt) => void;
  onLoadMore: () => void;
  onRetryRead: () => void;
};

export function PromptsPage({ connected, busy, promptList, promptQuery, promptNextCursor, promptReadError, promptReadErrorKind, onQueryChange, onExport, onImport, onSync, onSource, onNativeImport, onCreate, onEdit, onEnableBindings, onDelete, onLoadMore, onRetryRead }: PromptsPageProps) {
  const query = promptQuery.toLowerCase();
  const filteredPromptList = promptReadErrorKind === "search" && promptReadError ? [...promptList] : promptList.filter((item) => `${item.promptId} ${item.name} ${item.content}`.toLowerCase().includes(query));

  return <>
    <div className="mb-5 flex flex-wrap items-center justify-between gap-4"><div><h2 className="text-2xl font-semibold">Prompt 文件</h2><p className="mt-1 text-sm text-muted-foreground">管理正文与工具绑定，预览后同步到工具指令文件。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" asChild><Link to={pagePathMap.hermesMemory}>Hermes 记忆</Link></Button><Button variant="outline" disabled={!connected || busy} onClick={onExport}>导出 JSON</Button><Button variant="outline" disabled={!connected || busy} onClick={onImport}>导入 JSON</Button><Button variant="outline" disabled={!connected || busy} onClick={onSync}>工具同步</Button><Button variant="outline" disabled={!connected || busy} onClick={onNativeImport}>原生文件导入</Button><Button variant="outline" disabled={!connected || busy} onClick={onSource}>来源审查</Button><Button disabled={!connected || busy} onClick={onCreate}><Plus size={16} />新增 Prompt</Button></div></div>
    {promptReadError && <Alert variant="destructive" className="mb-4"><AlertTitle>{promptReadErrorKind === "page" ? "Prompt 分页读取失败" : "Prompt 搜索失败"}</AlertTitle><AlertDescription className="flex flex-wrap items-center justify-between gap-3"><span>{promptReadError} {promptReadErrorKind === "page" ? "当前列表、筛选条件和分页游标已保留。" : "已保留上一次成功列表，当前关键词尚未应用。"}</span><Button variant="outline" className="min-h-11 border-destructive/40" disabled={busy || !connected} onClick={onRetryRead}>重试读取</Button></AlertDescription></Alert>}
    <div className="mb-4 flex items-center gap-3"><div className="relative max-w-lg flex-1"><Search size={16} className="absolute left-3 top-3 text-muted-foreground" /><Input id="prompt-list-search" className="pl-9" value={promptQuery} onChange={(event) => onQueryChange(event.target.value)} placeholder="搜索名称或正文" aria-label="搜索 Prompt" /></div></div>
    <div className="grid gap-4 md:grid-cols-2">{filteredPromptList.map((item) => <Card key={item.promptId} size="sm"><CardHeader className="pb-0"><div className="flex items-start justify-between gap-3"><div><CardTitle>{item.name}</CardTitle><p className="mt-1 text-xs text-muted-foreground">{item.promptType} · revision {item.revision}</p></div><Badge variant={item.enabled ? "default" : "outline"}>{item.enabled ? "已启用" : "已禁用"}</Badge></div></CardHeader><CardContent><p className="mt-4 line-clamp-4 whitespace-pre-wrap text-sm text-muted-foreground">{item.content}</p><p className="mt-3 text-xs text-muted-foreground">已绑定工具：{item.bindingList.filter((binding) => binding.enabled).map((binding) => binding.toolId).join(", ") || "无"}</p><div className="mt-4 flex flex-wrap gap-2"><Button variant="outline" disabled={busy} onClick={() => onEdit(item)}>编辑</Button><Button variant="outline" disabled={busy || !item.bindingList.length} onClick={() => onEnableBindings(item, true)}>全部启用</Button><Button variant="outline" disabled={busy || !item.bindingList.length} onClick={() => onEnableBindings(item, false)}>全部禁用</Button><Button variant="ghost" disabled={busy} className="text-destructive" onClick={() => onDelete(item)}>删除</Button></div></CardContent></Card>)}{!filteredPromptList.length && <Card size="sm" className="col-span-full"><CardContent className="px-6 py-14 text-center text-sm text-muted-foreground">{promptQuery ? "没有匹配的 Prompt。" : "还没有 Prompt。"}</CardContent></Card>}</div>
    {promptNextCursor && !promptReadError && <Button variant="outline" className="mt-4" disabled={busy} onClick={onLoadMore}>加载更多</Button>}
  </>;
}
