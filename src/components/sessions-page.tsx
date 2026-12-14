import { useId, useMemo, useState } from "react";
import type { Session, SessionFileView, SessionQuery, ToolDetection, ToolId } from "../api";
import { formatUTC } from "../lib/time";
import { Button } from "./ui/button";
import { Badge } from "./ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { SessionFileDiscovery, type SessionFileReadState } from "./session-file-discovery";
import { SessionFilters } from "./session-filters";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export type SessionListReadState =
  | { phase: "idle" | "loading" | "searching" | "loading_more" | "unavailable" }
  | { phase: "failed"; kind: "search" | "more"; message: string };

type SessionsPageProps = {
  toolList: ToolDetection[];
  busy: boolean;
  connected: boolean;
  sessionFileList: SessionFileView[];
  sessionFileReadState?: SessionFileReadState;
  hasSessionFileResults?: boolean;
  sessionList: Session[];
  sessionNextCursor?: string | null;
  sessionReadState?: SessionListReadState;
  hasSessionResults?: boolean;
  sessionFilterQuery?: Partial<SessionQuery>;
  onRetrySearch?: () => void;
  selectedSessionIDSet: Set<string>;
  onRefreshSessionFiles: () => void;
  onIndexSessionFile: (filePath: string, toolId: ToolId) => void;
  onSearch: (query: Partial<SessionQuery>) => void;
  onSelectionChange: (sessionIDSet: Set<string>) => void;
  onDeleteSelected: () => void;
  onLoadMore: () => void;
  onViewSession: (sessionID: string) => void;
};

export function SessionsPage({
  toolList,
  busy,
  connected,
  sessionFileList,
  sessionFileReadState,
  hasSessionFileResults,
  sessionList,
  sessionNextCursor,
  sessionReadState = { phase: "idle" },
  hasSessionResults = true,
  sessionFilterQuery,
  onRetrySearch,
  selectedSessionIDSet,
  onRefreshSessionFiles,
  onIndexSessionFile,
  onSearch,
  onSelectionChange,
  onDeleteSelected,
  onLoadMore,
  onViewSession,
}: SessionsPageProps) {
  const [sessionGroupBy, setSessionGroupBy] = useState<"none" | "project" | "date">("none");
  const isReading = ["loading", "searching", "loading_more"].includes(sessionReadState.phase);
  const isPreviousResult = hasSessionResults && (sessionReadState.phase === "searching" || (sessionReadState.phase === "failed" && sessionReadState.kind === "search"));
  const controlsBusy = busy || isReading || !connected;
  const resultBusy = controlsBusy || isPreviousResult;
  const groupHeadingID = useId();
  const sessionGroupList = useMemo(() => {
    if (!sessionList.length) return [];
    if (sessionGroupBy === "none") return [{ groupKey: "all", label: "全部会话", description: "", itemList: sessionList }];
    const groupMap = new Map<string, { groupKey: string; label: string; description: string; dateOrder: number | null; representativePath: string | null; itemList: Session[] }>();
    for (const item of sessionList) {
      const directoryPath = item.directory?.trim() ? item.directory : null;
      let groupKey = "unassigned";
      let label = "未归属项目 / 目录未知";
      let description = "";
      let dateOrder: number | null = null;
      if (sessionGroupBy === "date") {
        const startedDate = item.startedAt == null ? undefined : new Date(item.startedAt);
        if (startedDate && !Number.isNaN(startedDate.getTime())) {
          dateOrder = Math.floor(startedDate.getTime() / 86_400_000) * 86_400_000;
          const utcDay = new Date(dateOrder).toISOString().split("T")[0];
          groupKey = `date:${utcDay}`;
          label = `${utcDay}（UTC）`;
        } else {
          groupKey = "unknown-date";
          label = "时间未知";
        }
      } else if (item.projectId) {
        groupKey = `project:${item.projectId}`;
        label = `项目 / ${item.projectName?.trim() || "名称不可用"}`;
        description = `项目 ID：${item.projectId}`;
      } else if (item.directoryId) {
        groupKey = `directory:${item.directoryId}`;
        label = `目录 / ${directoryPath ?? "路径未知"}`;
        description = `未归属项目 · 目录 ID：${item.directoryId}`;
      } else if (directoryPath) {
        groupKey = `path:${directoryPath}`;
        label = `目录 / ${directoryPath}`;
        description = "未归属项目 · 历史记录缺少稳定目录 ID";
      }
      const group = groupMap.get(groupKey);
      if (group) {
        group.itemList.push(item);
        // 同一稳定目录的展示路径可能不同，选择确定的代表路径而不拆组。
        if (sessionGroupBy === "project" && !item.projectId && item.directoryId && directoryPath && (group.representativePath === null || directoryPath < group.representativePath)) {
          group.label = `目录 / ${directoryPath}`;
          group.representativePath = directoryPath;
        }
      } else {
        groupMap.set(groupKey, { groupKey, label, description, dateOrder, representativePath: directoryPath, itemList: [item] });
      }
    }
    return [...groupMap.values()].sort((left, right) => {
      if (sessionGroupBy === "date") {
        if (left.dateOrder === null) return right.dateOrder === null ? 0 : 1;
        if (right.dateOrder === null) return -1;
        return right.dateOrder - left.dateOrder;
      }
      return left.label.localeCompare(right.label, "zh-CN") || left.groupKey.localeCompare(right.groupKey);
    });
  }, [sessionGroupBy, sessionList]);

  const selectAll = (checked: boolean) => {
    const nextSet = new Set(selectedSessionIDSet);
    for (const item of sessionList) {
      if (checked) nextSet.add(item.sessionId);
      else nextSet.delete(item.sessionId);
    }
    onSelectionChange(nextSet);
  };
  const selectedLoadedCount = sessionList.filter((item) => selectedSessionIDSet.has(item.sessionId)).length;

  return <>
    <div className="mb-5"><h2 className="text-2xl font-semibold">会话</h2><p className="mt-1 text-sm text-muted-foreground">仅展示已写入本地索引的会话和消息；未扫描的外部日志不会伪装成已读取。</p></div>
    <SessionFileDiscovery fileList={sessionFileList} toolList={toolList} busy={busy || !connected} readState={sessionFileReadState} hasResults={hasSessionFileResults} onRefresh={onRefreshSessionFiles} onIndex={onIndexSessionFile} />
    <SessionFilters connected={connected} toolList={toolList} busy={controlsBusy} query={sessionFilterQuery} onSearch={onSearch} />
    {sessionReadState.phase === "failed" && <Alert variant="destructive" className="mb-4 min-w-0"><AlertTitle>{sessionReadState.kind === "search" ? "会话查询失败" : "更多会话读取失败"}</AlertTitle><AlertDescription><p className="break-all">{sessionReadState.message}</p><p>{sessionReadState.kind === "search" ? hasSessionResults ? "保留上次成功结果；尚未取得本次筛选结果。" : "尚未取得会话查询结果。" : "已加载结果和选择保持不变，可使用原游标重试。"}</p><Button type="button" variant="outline" disabled={controlsBusy} onClick={sessionReadState.kind === "search" ? onRetrySearch : onLoadMore}>{sessionReadState.kind === "search" ? "重试会话查询" : "重试读取更多会话"}</Button></AlertDescription></Alert>}
    {isReading && <p role="status" aria-live="polite" className="mb-3 text-sm text-muted-foreground">{sessionReadState.phase === "loading_more" ? "正在读取更多会话…" : "正在查询已索引会话…"}{isPreviousResult ? "当前保留上次成功结果。" : ""}</p>}
    {sessionReadState.phase === "unavailable" && <Alert className="mb-4"><AlertTitle>会话索引尚不可用</AlertTitle><AlertDescription>请通过 Tauri 桌面程序连接本地数据库后读取会话。</AlertDescription></Alert>}
    <Card size="sm" className="mb-3"><CardContent className="flex flex-wrap items-center justify-between gap-3"><div className="flex flex-wrap items-center gap-4"><label className="flex min-h-11 items-center gap-2 text-sm"><Checkbox className="size-4" checked={selectedLoadedCount === 0 ? false : selectedLoadedCount === sessionList.length ? true : "indeterminate"} disabled={resultBusy || !sessionList.length} onCheckedChange={(checked) => selectAll(checked === true)} />选择已加载结果</label><label className="flex items-center gap-2 text-xs text-muted-foreground">分组<Select value={sessionGroupBy} disabled={resultBusy} onValueChange={(value) => { if (value === "none" || value === "project" || value === "date") setSessionGroupBy(value); }}><SelectTrigger aria-label="会话分组方式" className="min-h-9 w-44 bg-card text-foreground"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="none">不分组</SelectItem><SelectItem value="project">按项目 / 目录</SelectItem><SelectItem value="date">按 UTC 日期</SelectItem></SelectContent></Select></label></div><div className="flex items-center gap-3"><Badge variant="secondary">已选择 {selectedSessionIDSet.size} 个</Badge><Button variant="destructive" disabled={resultBusy || !selectedSessionIDSet.size} onClick={onDeleteSelected}>批量删除索引</Button></div></CardContent></Card>
    {hasSessionResults && <p className="mb-3 text-xs text-muted-foreground" role="status">{isPreviousResult ? "上次成功结果已加载" : "当前筛选已加载"} {sessionList.length} 个会话{sessionNextCursor ? "，还有结果待加载" : ""}。分组和数量仅基于已加载结果{sessionGroupBy === "date" ? "；按开始时间的 UTC 日期分组，最新日期在前" : ""}。</p>}
    <div className="space-y-5">{sessionGroupList.map((group, groupIndex) => <section key={group.groupKey} aria-labelledby={`${groupHeadingID}-${groupIndex}`}><div className="mb-2 flex items-start justify-between gap-3"><div className="min-w-0"><h3 id={`${groupHeadingID}-${groupIndex}`} className="break-all text-sm font-semibold">{group.label}</h3>{group.description && <p className="mt-1 break-all text-xs text-muted-foreground">{group.description}</p>}</div><Badge variant="outline" className="shrink-0">已加载 {group.itemList.length} 个</Badge></div><div className="space-y-3">{group.itemList.map((item) => <Card key={item.sessionId} size="sm" className="[content-visibility:auto] [contain-intrinsic-size:0_220px]"><CardHeader className="pb-0"><div className="flex flex-wrap items-start justify-between gap-3"><div className="flex min-w-0 flex-1 basis-56 items-start gap-3"><Checkbox className="mt-1 size-4 shrink-0" aria-label={`选择会话 ${item.title || item.sourceSessionId}`} checked={selectedSessionIDSet.has(item.sessionId)} disabled={resultBusy} onCheckedChange={(checked) => { const nextSet = new Set(selectedSessionIDSet); if (checked === true) nextSet.add(item.sessionId); else nextSet.delete(item.sessionId); onSelectionChange(nextSet); }} /><div className="min-w-0"><CardTitle className="truncate">{item.title || "未命名会话"}</CardTitle><p className="mt-1 break-all text-xs text-muted-foreground">{item.toolId} · {item.sourceSessionId}</p><p className="mt-1 break-all text-xs text-muted-foreground">{item.startedAt === null || item.startedAt === undefined ? "时间未知" : formatUTC(item.startedAt)} · {item.directory || "目录未知"}</p></div></div><Badge variant="secondary" className="shrink-0">{item.messageCount} 个事件</Badge></div></CardHeader><CardContent><div className="space-y-2">{item.messageList.map((message) => <p key={message.messageId} className="line-clamp-2 text-sm text-muted-foreground">{message.content || `[${message.messageType}]`}</p>)}</div><div className="mt-4"><Button variant="outline" disabled={resultBusy} onClick={() => onViewSession(item.sessionId)}>详情 / 搜索 / 复制</Button></div></CardContent></Card>)}</div></section>)}{hasSessionResults && sessionReadState.phase === "idle" && !sessionList.length && <Card size="sm"><CardContent className="px-6 py-14 text-center text-sm text-muted-foreground">当前筛选没有已索引会话。</CardContent></Card>}</div>
    {sessionNextCursor && sessionReadState.phase !== "failed" && <Button variant="outline" className="mt-4" disabled={resultBusy} onClick={onLoadMore}>加载更多</Button>}
  </>;
}
