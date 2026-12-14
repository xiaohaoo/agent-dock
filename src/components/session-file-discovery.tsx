import { useEffect, useState } from "react";
import type { SessionDiscoveryFailure, SessionFileView, ToolDetection, ToolId } from "../api";
import { formatUTC } from "../lib/time";
import { Button } from "./ui/button";
import { Badge } from "./ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "./ui/card";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export type SessionFileReadState =
  | { phase: "idle"; failureList?: SessionDiscoveryFailure[] }
  | { phase: "loading" | "unavailable" }
  | { phase: "failed"; message: string };

const statusLabelMap: Record<SessionFileView["indexStatus"], string> = {
  unindexed: "未索引",
  indexed: "已索引",
  pending: "待继续",
  error: "解析失败",
  missing: "文件缺失",
};

export function SessionFileDiscovery({ fileList, toolList, busy, readState = { phase: "idle" }, hasResults = true, onRefresh, onIndex }: {
  fileList: SessionFileView[];
  toolList: ToolDetection[];
  busy: boolean;
  readState?: SessionFileReadState;
  hasResults?: boolean;
  onRefresh: () => void;
  onIndex: (filePath: string, toolId: ToolId) => void;
}) {
  const [toolMap, setToolMap] = useState<Record<string, ToolId>>({});
  const controlsBusy = busy || readState.phase === "loading";
  const isPreviousResult = hasResults && readState.phase !== "idle";
  const indexBusy = controlsBusy || isPreviousResult;
  const failureList = readState.phase === "idle" ? readState.failureList ?? [] : [];
  const sourceLabelMap = { internal_sessions: "内部会话目录", claude_code: "Claude Code", codex: "Codex", gemini_cli: "Gemini CLI" };
  useEffect(() => {
    setToolMap((currentMap) => {
      const nextMap = { ...currentMap };
      for (const item of fileList) {
        if (!nextMap[item.filePath] && item.toolId) nextMap[item.filePath] = item.toolId;
      }
      return nextMap;
    });
  }, [fileList]);
  return <Card size="sm" className="mb-5 min-w-0" aria-labelledby="session-file-discovery-heading" aria-busy={readState.phase === "loading"}>
    <CardHeader><div className="flex flex-wrap items-start justify-between gap-3"><div className="min-w-0"><CardTitle id="session-file-discovery-heading">会话日志文件</CardTitle><p className="mt-1 max-w-2xl text-xs leading-5 text-muted-foreground">Windows 支持 Claude Code 2.1.220、Codex 0.162.1 和 Gemini CLI 0.64.0 主会话日志。发现只读取文件信息，点击索引后才读取正文。Codex 可使用已选受管版本；其他情况需要唯一且匹配版本的 CLI 安装。原始日志始终只读，其他工具及 config/sessions 中的文件仍按已核实能力开放。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-11" disabled={controlsBusy} onClick={onRefresh}>{readState.phase === "failed" ? "重试发现日志" : "重新发现"}</Button></div></div></CardHeader>
    <CardContent>
    {readState.phase === "loading" && <p role="status" className="mb-3 text-sm text-muted-foreground">正在发现会话日志…{hasResults ? "当前保留上次成功发现结果。" : ""}</p>}
    {readState.phase === "failed" && <Alert variant="destructive" className="mb-3 min-w-0"><AlertTitle>会话日志发现失败</AlertTitle><AlertDescription><p className="break-all">{readState.message}</p><p>{hasResults ? "保留上次成功发现结果；重新发现成功前不能从此列表启动索引。" : "尚未取得日志发现结果，请重试。"}</p></AlertDescription></Alert>}
    {readState.phase === "unavailable" && <Alert className="mb-3"><AlertTitle>会话日志发现尚不可用</AlertTitle><AlertDescription>请通过 Tauri 桌面程序连接后发现本地日志。</AlertDescription></Alert>}
    {failureList.length > 0 && <Alert variant="destructive" className="mb-3"><AlertTitle>部分会话来源发现失败</AlertTitle><AlertDescription><p>仅展示本次已确认的日志候选。故障范围内未确认的历史记录未被标记为文件缺失；其他候选仍可索引。</p><ul className="list-inside list-disc">{failureList.map((item, index) => <li key={`${item.source}-${index}`} className="break-all">{sourceLabelMap[item.source]}：{item.errorCode}{item.entryId && <span className="block pl-4 text-xs">目录项标识：{item.entryId}</span>}</li>)}</ul><Button variant="outline" className="min-h-11" disabled={controlsBusy} onClick={onRefresh}>重试失败来源发现</Button></AlertDescription></Alert>}
    <div className="space-y-2" aria-live="polite">{fileList.map((item) => {
      const isNativeSource = item.filePath.startsWith("native:claude_code:") || item.filePath.startsWith("native:codex:") || item.filePath.startsWith("native:gemini_cli:");
      const selectedTool = isNativeSource ? item.toolId : toolMap[item.filePath];
      const statusLabel = statusLabelMap[item.indexStatus] ?? item.indexStatus;
      const indexActionLabel = item.indexStatus === "pending" ? "继续索引" : item.indexStatus === "error" ? "重试索引" : "索引";
      return <div key={item.filePath} className="flex flex-wrap items-center justify-between gap-3 rounded-md border px-3 py-3 text-sm"><div className="min-w-0 flex-1 basis-56">{isNativeSource && <p className="mb-1 text-xs font-medium">{item.toolId === "codex" ? "Codex" : item.toolId === "gemini_cli" ? "Gemini CLI" : "Claude Code"} · 原生日志</p>}<p className="truncate font-mono text-xs" title={item.filePath}>{item.filePath}</p><div className="mt-1 flex flex-wrap items-center gap-2 text-xs text-muted-foreground"><Badge variant={item.exists ? "outline" : "secondary"}>{statusLabel}</Badge><span>{item.exists ? `${item.fileSize} bytes` : "当前文件不存在"}</span>{item.byteOffset ? <span>游标 {item.byteOffset}</span> : null}{item.modifiedAt ? <span>修改于 {formatUTC(item.modifiedAt)}</span> : null}</div>{item.lastError && <p className="mt-1 break-all text-xs text-destructive" role="alert">{item.lastError}</p>}</div><div className="flex flex-wrap items-center gap-2"><Select value={selectedTool ?? "__none__"} disabled={indexBusy || !item.exists || isNativeSource} onValueChange={(value) => { if (value !== "__none__") setToolMap((currentMap) => ({ ...currentMap, [item.filePath]: value as ToolId })); }}><SelectTrigger className="min-h-11 w-40" aria-label={`选择 ${item.filePath} 的工具`}><SelectValue placeholder="选择工具" /></SelectTrigger><SelectContent><SelectItem value="__none__">选择工具</SelectItem>{toolList.map((tool) => <SelectItem key={tool.toolId} value={tool.toolId}>{tool.toolId}</SelectItem>)}</SelectContent></Select><Button variant="outline" className="min-h-11" disabled={indexBusy || !item.exists || !selectedTool} aria-busy={readState.phase === "loading"} onClick={() => { if (selectedTool) onIndex(item.filePath, selectedTool); }}>{indexActionLabel}</Button></div></div>;
    })}{hasResults && readState.phase === "idle" && !failureList.length && !fileList.length && <div className="rounded border border-dashed px-3 py-6 text-center text-sm text-muted-foreground">尚未发现会话日志。请确认工具已启用会话保存，然后重新发现。</div>}</div></CardContent>
  </Card>;
}
