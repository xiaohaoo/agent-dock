import { useEffect, useRef, useState } from "react";
import { FolderArchive, RefreshCw } from "lucide-react";
import { api, errorMessage } from "../api";
import type { IncomingCleanupRequest, IncomingCleanupView, IncomingEntry, IncomingPage } from "../api";
import { formatUTC } from "../lib/time";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogPrimitiveRoot, DialogContent, DialogHeader, DialogTitle, DialogDescription, DialogFooter } from "./ui/dialog";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

const formatSize = (bytes: number) => `${(bytes / 1024 / 1024).toFixed(2)} MiB`;
const statusLabel = (view: IncomingCleanupView) => ({ accepted: "等待核验", running: view.status.cancellable ? "正在核验暂存" : "正在清理并保存进度", cancel_requested: "已请求取消", cancelled: "清理已取消", completed: "暂存清理已完成", recovery_required: "清理中断，等待恢复", failed: "清理失败", committed: "已提交", not_published: "未清理", rolled_back: "已回滚" }[view.status.status]);

export function SyncIncomingPage({ connected, busy, onBusyChange, onDirty }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void }) {
  const [page, setPage] = useState<IncomingPage>();
  const [cursor, setCursor] = useState<string | null>(null);
  const [cursorStack, setCursorStack] = useState<Array<string | null>>([]);
  const [pendingList, setPendingList] = useState<IncomingCleanupView[]>([]);
  const [view, setView] = useState<IncomingCleanupView>();
  const [confirmation, setConfirmation] = useState<{ kind: "cleanup"; request: IncomingCleanupRequest } | { kind: "resume"; view: IncomingCleanupView }>();
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [queryID, setQueryID] = useState("");
  const [isLoading, setIsLoading] = useState(false);
  const [isLoaded, setIsLoaded] = useState(false);
  const [isRunning, setIsRunning] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const mountedRef = useRef(true);
  const activeIDRef = useRef<string | undefined>(undefined);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const unavailable = !connected || busy || isLoading || isRunning;
  const clearNotice = () => { setNotice(""); setNoticeIsError(false); };
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(isRunning); }, [isRunning, onDirty]);
  useEffect(() => {
    if (!isRunning) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      const id = activeIDRef.current;
      if (id) { try { const saved = await api.syncIncomingCleanupStatus(id); if (active && activeIDRef.current === id) setView(saved); } catch { /* 首次登记前可能尚无状态，不能伪造收据。 */ } }
      if (active) timer = setTimeout(() => void poll(), 750);
    };
    timer = setTimeout(() => void poll(), 150);
    return () => { active = false; clearTimeout(timer); };
  }, [isRunning]);

  const load = async (direction: "refresh" | "next" | "previous" = "refresh") => {
    if (unavailable || activeIDRef.current) return;
    const nextCursor = direction === "next" ? page?.nextCursor : direction === "previous" ? cursorStack[cursorStack.length - 1] : cursor;
    if ((direction === "next" && !nextCursor) || (direction === "previous" && cursorStack.length === 0)) return;
    setIsLoading(true); clearNotice();
    try {
      const saved = await api.syncIncoming(nextCursor ?? null);
      if (!mountedRef.current) return;
      setPage(saved); setCursor(nextCursor ?? null); setIsLoaded(true);
      if (direction === "next") setCursorStack((stack) => [...stack, cursor]);
      if (direction === "previous") setCursorStack((stack) => stack.slice(0, -1));
      try { const pending = await api.pendingSyncIncomingCleanups(); if (mountedRef.current) setPendingList(pending); }
      catch (error) { if (mountedRef.current) { setPendingList([]); showNotice(`待完成列表读取失败，可按操作 ID 查询：${errorMessage(error)}`, true); } }
    } catch (error) { if (mountedRef.current) { setIsLoaded(false); showNotice(errorMessage(error), true); } }
    finally { if (mountedRef.current) setIsLoading(false); }
  };
  const query = async () => {
    if (unavailable || !queryID.trim()) return;
    setIsLoading(true); clearNotice(); setView(undefined);
    try { const saved = await api.syncIncomingCleanupStatus(queryID.trim()); if (mountedRef.current) setView(saved); }
    catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { if (mountedRef.current) setIsLoading(false); }
  };
  const askCleanup = (entry: IncomingEntry, trigger: HTMLButtonElement) => {
    triggerRef.current = trigger;
    setConfirmation({ kind: "cleanup", request: { operationId: crypto.randomUUID(), importOperationId: entry.importOperationId, stageId: entry.stageId, expectedStageSha256: entry.stageSha256, confirm: true } });
  };
  const askResume = (saved: IncomingCleanupView, trigger: HTMLButtonElement) => {
    triggerRef.current = trigger; setConfirmation({ kind: "resume", view: saved });
  };
  const execute = async () => {
    if (!confirmation || unavailable || activeIDRef.current || (confirmation.kind === "cleanup" && !isLoaded)) return;
    const selected = confirmation;
    const id = selected.kind === "cleanup" ? selected.request.operationId : selected.view.request.operationId;
    activeIDRef.current = id; setQueryID(id); setConfirmation(undefined); setView(undefined); setIsRunning(true); setIsCancelling(false); clearNotice(); onBusyChange(true);
    try {
      const saved = selected.kind === "cleanup" ? await api.cleanupSyncIncoming(selected.request) : await api.resumeSyncIncomingCleanup(id);
      if (mountedRef.current) setView(saved);
    } catch (error) {
      if (mountedRef.current) showNotice(errorMessage(error), true);
      try { const saved = await api.syncIncomingCleanupStatus(id); if (mountedRef.current) setView(saved); } catch { /* 未登记的失败不伪造清理结果。 */ }
    } finally {
      activeIDRef.current = undefined;
      try { const saved = await api.syncIncoming(cursor); if (mountedRef.current) { setPage(saved); setIsLoaded(true); } }
      catch (error) { if (mountedRef.current) { setIsLoaded(false); showNotice(`暂存列表刷新失败，请重新加载：${errorMessage(error)}`, true); } }
      try { const pending = await api.pendingSyncIncomingCleanups(); if (mountedRef.current) setPendingList(pending); }
      catch (error) { if (mountedRef.current) { setPendingList([]); showNotice(`待完成列表读取失败，可按操作 ID 查询：${errorMessage(error)}`, true); } }
      if (mountedRef.current) { setIsRunning(false); setIsCancelling(false); onBusyChange(false); }
    }
  };
  const cancel = async () => {
    const id = activeIDRef.current;
    if (!id || isCancelling || !view?.status.cancellable || view.status.cancelRequested) return;
    setIsCancelling(true);
    try { await api.cancelOperation(id); if (mountedRef.current) showNotice("已请求取消；最终结果以已保存状态为准。"); }
    catch (error) { if (mountedRef.current) { showNotice(errorMessage(error), true); setIsCancelling(false); } }
  };

  return <div className="space-y-6">
    <Card><CardHeader><CardTitle>导入暂存</CardTitle><CardDescription>清理已结束完整导入的暂存副本，释放便携目录空间。</CardDescription></CardHeader><CardContent className="space-y-4">
      <p className="text-sm leading-6 text-muted-foreground">有未完成导入或发布引用的暂存受保护。清理会保留生效的 Skills、历史导入收据和加密恢复点。</p>
      <Button variant="outline" disabled={unavailable} onClick={() => void load()}><RefreshCw className="size-4" aria-hidden="true" />{isLoading ? "正在加载…" : "加载暂存与清理状态"}</Button>
      {!connected && <p className="text-sm text-muted-foreground">请通过 Tauri 桌面程序连接本地数据库。</p>}
    </CardContent></Card>
    {notice && <Alert role={noticeIsError ? "alert" : "status"} aria-live="polite" variant={noticeIsError ? "destructive" : "default"}><AlertTitle>{noticeIsError ? "导入暂存操作失败" : "导入暂存操作反馈"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    <Card><CardHeader><CardTitle>查询清理操作</CardTitle></CardHeader><CardContent><form className="flex flex-wrap items-end gap-3" onSubmit={(event) => { event.preventDefault(); void query(); }}><div className="min-w-0 flex-1 space-y-2"><Label htmlFor="incoming-operation-id">操作 ID</Label><Input id="incoming-operation-id" value={queryID} onChange={(event) => setQueryID(event.target.value)} placeholder="输入已保存的清理操作 ID" disabled={unavailable} /></div><Button variant="outline" disabled={unavailable || !queryID.trim()} type="submit">查询状态</Button></form></CardContent></Card>
    {view && <Card><CardHeader><CardTitle>清理状态</CardTitle></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{statusLabel(view)} · {view.status.progressCurrent}/{view.status.progressTotal ?? "未知"}</p><p className="break-all text-xs text-muted-foreground">操作 ID：{view.request.operationId}</p><p className="text-sm text-muted-foreground">已确认删除 {view.confirmedRemovedCount} 项（{formatSize(view.confirmedRemovedBytes)}）；{view.alreadyAbsentCount} 项不存在，未计入删除量。中断后删除量可能低估。</p>{view.status.errorCode && <p className="text-sm">错误码：{view.status.errorCode}</p>}{isRunning ? <><p className="text-sm text-muted-foreground">核验阶段可取消。开始删除后请等待进度与结果保存。</p><Button variant="outline" disabled={isCancelling || !view.status.cancellable || view.status.cancelRequested} onClick={() => void cancel()}>{isCancelling ? "正在请求取消…" : "取消清理"}</Button></> : view.status.status === "recovery_required" && <Button variant="outline" disabled={unavailable} onClick={(event) => askResume(view, event.currentTarget)}>恢复原清理</Button>}</CardContent></Card>}
    {pendingList.length > 0 && <Card><CardHeader><CardTitle>待完成清理</CardTitle><CardDescription>恢复将继续原计划；已登记删除的文件重新出现时会停止并保留现场。</CardDescription></CardHeader><CardContent className="space-y-3">{pendingList.map((pending) => <div key={pending.request.operationId} className="flex flex-wrap items-center justify-between gap-3 rounded-lg border p-4"><div className="min-w-0 space-y-1"><p className="text-sm">{statusLabel(pending)}</p><p className="break-all text-xs text-muted-foreground">操作 ID：{pending.request.operationId}</p></div><Button variant="outline" disabled={unavailable || pending.status.status !== "recovery_required"} onClick={(event) => askResume(pending, event.currentTarget)}>恢复原清理</Button></div>)}</CardContent></Card>}
    {page && <section aria-label="导入暂存记录" className="space-y-4">{page.itemList.length === 0 ? <div className="rounded-xl border border-dashed p-8 text-center"><FolderArchive className="mx-auto mb-3 size-8 text-muted-foreground" aria-hidden="true" /><p className="text-sm">本页没有关联完整导入的暂存记录。</p></div> : page.itemList.map((entry) => <Card key={entry.importOperationId}><CardContent className="space-y-4 pt-6"><div className="flex flex-wrap items-center justify-between gap-3"><div className="flex flex-wrap items-center gap-2"><Badge variant="outline">{entry.cleanupStatus === "completed" ? "已清理" : entry.cleanupStatus === "pending" ? "清理待完成" : entry.canCleanup ? "可核验清理" : "受保护"}</Badge><span className="text-sm">{entry.fileCount} 个计划文件 · {formatSize(entry.plannedBytes)}</span></div><Button variant="outline" disabled={unavailable || !isLoaded || !entry.canCleanup} onClick={(event) => askCleanup(entry, event.currentTarget)}>核验并清理</Button></div><dl className="grid min-w-0 grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-xs"><dt className="text-muted-foreground">原导入</dt><dd className="break-all">{entry.importOperationId}</dd><dt className="text-muted-foreground">暂存 ID</dt><dd className="break-all">{entry.stageId}</dd><dt className="text-muted-foreground">创建时间</dt><dd className="break-words">{formatUTC(entry.createdAt)}</dd><dt className="text-muted-foreground">清单摘要</dt><dd className="break-all font-mono">{entry.stageSha256}</dd></dl></CardContent></Card>)}<div className="flex flex-wrap items-center gap-3"><Button variant="outline" disabled={unavailable || cursorStack.length === 0} onClick={() => void load("previous")}>上一页</Button><span className="text-sm text-muted-foreground">第 {cursorStack.length + 1} 页 · 每页最多 50 项</span><Button variant="outline" disabled={unavailable || !page.nextCursor} onClick={() => void load("next")}>下一页</Button></div></section>}
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open && !isRunning) setConfirmation(undefined); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>{confirmation?.kind === "resume" ? "恢复原暂存清理" : "清理导入暂存"}</DialogTitle><DialogDescription>{confirmation?.kind === "resume" ? "将继续已保存的删除意图，核验剩余文件并补交结果。" : "确认删除此完整导入的暂存副本？核验通过后删除无法撤销。生效的 Skills、历史收据和加密恢复点保留。"}</DialogDescription></DialogHeader><p className="break-all text-sm text-muted-foreground">暂存 ID：{confirmation?.kind === "cleanup" ? confirmation.request.stageId : confirmation?.view.request.stageId}</p><DialogFooter><Button variant="outline" onClick={() => setConfirmation(undefined)}>返回</Button><Button variant="destructive" className="text-[color-mix(in_oklch,var(--destructive),var(--foreground)_30%)]" disabled={unavailable || (confirmation?.kind === "cleanup" && !isLoaded)} onClick={() => void execute()}>{confirmation?.kind === "resume" ? "确认恢复清理" : "确认清理暂存副本"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
