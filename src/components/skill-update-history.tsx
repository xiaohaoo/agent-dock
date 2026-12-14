import { useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import { validateSkillUpdateStatus } from "../lib/skill-update";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";

type HistoryPage = Awaited<ReturnType<typeof api.skillUpdateList>>;
const statusLabelMap: Record<string, string> = { accepted: "等待处理", running: "处理中", cancel_requested: "取消中", completed: "已完成", cancelled: "已取消", failed: "失败", recovery_required: "待恢复" };
const pendingStatusList = ["accepted", "running", "cancel_requested", "recovery_required"];
const uuidV4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

function validatePage(page: HistoryPage, pendingOnly: boolean, previous?: HistoryPage) {
  if (!page || !Array.isArray(page.items) || page.items.length > 20 || typeof page.hasMore !== "boolean" || page.hasMore && (page.items.length !== 20 || page.nextCursor !== page.items[page.items.length - 1]?.task?.operation?.operationId) || !page.hasMore && page.nextCursor != null) throw new Error("Skills 历史分页无效，请刷新列表。");
  const idSet = new Set(previous?.items.map(item => item.task.operation.operationId));
  let before = previous?.items[previous.items.length - 1];
  for (const item of page.items) {
    const id = item?.task?.operation?.operationId;
    if (!id || !uuidV4.test(id) || idSet.has(id) || !Number.isSafeInteger(item.createdAt) || !Number.isSafeInteger(item.updatedAt) || item.createdAt < 0 || item.createdAt > 8640000000000000 || item.updatedAt < 0 || item.updatedAt > 8640000000000000 || pendingOnly && !pendingStatusList.includes(item.task.operation.status) || before && (item.createdAt > before.createdAt || item.createdAt === before.createdAt && id >= before.task.operation.operationId)) throw new Error("Skills 历史归属、顺序或游标不一致，请刷新列表。");
    validateSkillUpdateStatus(item.task, id);
    idSet.add(id); before = item;
  }
  return page;
}

export function SkillUpdateHistory({ connected, busy, onOpenTask }: { connected: boolean; busy: boolean; onOpenTask: (operationID: string) => void }) {
  const [taskPage, setTaskPage] = useState<HistoryPage>();
  const [pendingOnly, setPendingOnly] = useState(false);
  const [refreshVersion, setRefreshVersion] = useState(0);
  const [isLoading, setIsLoading] = useState(false);
  const [notice, setNotice] = useState("");
  const epochRef = useRef(0);
  const requestRef = useRef(false);

  useEffect(() => {
    const epoch = ++epochRef.current;
    setTaskPage(undefined); setNotice(""); requestRef.current = false;
    if (!connected) { setIsLoading(false); return; }
    setIsLoading(true); requestRef.current = true;
    const read = async () => {
      try {
        const page = validatePage(await api.skillUpdateList({ limit: 20, pendingOnly }), pendingOnly);
        if (epoch === epochRef.current) setTaskPage(page);
      } catch (error) { if (epoch === epochRef.current) setNotice(errorMessage(error)); }
      finally { if (epoch === epochRef.current) { setIsLoading(false); requestRef.current = false; } }
    };
    void read();
    return () => { epochRef.current += 1; };
  }, [connected, pendingOnly, refreshVersion]);

  const loadMore = async () => {
    if (!connected || !taskPage?.hasMore || !taskPage.nextCursor || requestRef.current) return;
    const epoch = epochRef.current;
    requestRef.current = true; setIsLoading(true); setNotice("");
    try {
      const page = validatePage(await api.skillUpdateList({ cursor: taskPage.nextCursor, limit: 20, pendingOnly }), pendingOnly, taskPage);
      if (epoch === epochRef.current) setTaskPage({ ...page, items: [...taskPage.items, ...page.items] });
    } catch (error) { if (epoch === epochRef.current) setNotice(errorMessage(error)); }
    finally { if (epoch === epochRef.current) { setIsLoading(false); requestRef.current = false; } }
  };

  return <Card aria-labelledby="skill-update-history-heading">
    <CardHeader><div className="flex flex-wrap items-start justify-between gap-3"><div className="min-w-0 flex-1 basis-64"><CardTitle id="skill-update-history-heading" role="heading" aria-level={3}>批量任务历史</CardTitle><CardDescription className="mt-2">按创建时间从新到旧显示持久记录。查看原任务只读取状态；恢复或更新仍需明确确认。</CardDescription></div><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={!connected} aria-pressed={pendingOnly} onClick={() => setPendingOnly(!pendingOnly)}>{pendingOnly ? "查看全部记录" : "只看待处理"}</Button><Button variant="outline" disabled={!connected} onClick={() => setRefreshVersion(value => value + 1)}>刷新历史</Button></div></div></CardHeader>
    <CardContent className="space-y-4" aria-busy={isLoading}>
      {!connected && <Alert><AlertTitle>尚未连接桌面程序</AlertTitle><AlertDescription>连接后可读取本地历史任务。</AlertDescription></Alert>}
      {notice && <Alert variant="destructive" className="text-[color-mix(in_oklab,var(--destructive),var(--foreground)_25%)]"><AlertTitle>历史记录读取失败</AlertTitle><AlertDescription className="break-words text-foreground">{notice}{taskPage && <span className="mt-1 block">已读记录保留；可重试加载更多，或刷新首页。</span>}</AlertDescription></Alert>}
      {isLoading && <p role="status" className="text-sm text-muted-foreground">正在读取历史记录…</p>}
      {taskPage?.items.length === 0 && <p role="status" className="rounded-lg border border-dashed p-6 text-center text-sm text-muted-foreground">{pendingOnly ? "暂无待处理批次，可查看全部记录。" : "暂无批量任务记录。"}</p>}
      <ul aria-label="Skills 批量任务历史列表" className="space-y-3">{taskPage?.items.map(item => {
        const task = item.task, operation = task.operation;
        const failedCount = task.itemList.filter(result => result.status === "failed").length;
        return <li key={operation.operationId} className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg border p-4"><div className="min-w-0 flex-1 basis-64"><div className="flex flex-wrap items-center gap-2"><span className="text-sm font-medium">{task.action === "check" ? "版本检查" : "批量更新"}</span><Badge variant="outline">{statusLabelMap[operation.status]}</Badge>{failedCount > 0 && <Badge variant="outline">{failedCount} 项失败</Badge>}</div><p className="mt-2 text-sm text-muted-foreground">处理进度 {operation.progressCurrent} / {operation.progressTotal} · 结果 {task.itemList.length} 项</p><p className="mt-1 break-all font-mono text-xs leading-5 text-muted-foreground">{operation.operationId}</p><p className="mt-1 text-xs text-muted-foreground"><time dateTime={new Date(item.createdAt).toISOString()}>{new Date(item.createdAt).toLocaleString("zh-CN", { hour12: false })}</time> 创建</p>{operation.errorCode && <p className="mt-1 break-all text-xs">任务错误：{operation.errorCode}</p>}{task.targetList === null && <p className="mt-1 text-xs text-muted-foreground">旧版收据，仅供只读查看</p>}</div><Button variant="outline" disabled={busy || !connected} aria-label={"查看原批次 " + operation.operationId} onClick={() => onOpenTask(operation.operationId)}>查看原批次</Button></li>;
      })}</ul>
      {taskPage?.hasMore && <Button variant="outline" disabled={!connected || isLoading} onClick={() => void loadMore()}>加载更多历史</Button>}
    </CardContent>
  </Card>;
}
