import { useEffect, useRef, useState } from "react";
import { Archive, RefreshCw } from "lucide-react";
import { api, errorMessage } from "../api";
import type { ArchiveCleanupRequest, ArchiveCleanupView, RemoteArchiveCleanupRequest, RemoteArchiveCleanupView, SyncArchiveEntry, SyncArchivePage } from "../api";
import { formatUTC } from "../lib/time";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { DialogPrimitiveRoot, DialogContent, DialogHeader, DialogTitle, DialogDescription, DialogFooter } from "./ui/dialog";

const formatSize = (bytes: number) => `${(bytes / 1024 / 1024).toFixed(2)} MiB`;
const statusLabel = (view: ArchiveCleanupView) => ({ accepted: "等待核验", running: view.status.cancellable ? "正在核验文件" : "正在删除并保存结果", cancel_requested: "已请求取消", cancelled: "清理已取消", completed: view.outcome === "removed" ? "本地归档已清理" : "归档不存在，已保存结果", recovery_required: "清理结果待恢复", failed: "清理失败，未确认完成", committed: "结果已提交", not_published: "未清理", rolled_back: "已回滚" }[view.status.status]);
const remoteStatusLabel = (view: RemoteArchiveCleanupView) => ({ accepted: "等待核验远端归档", running: view.status.cancellable ? "正在核验远端归档" : "正在删除远端归档并保存结果", cancel_requested: "已请求取消", cancelled: "远端清理已取消", completed: view.outcome === "removed" ? "远端归档已清理" : "远端归档不存在，已保存结果", recovery_required: "远端清理结果待恢复", failed: "远端清理失败，未确认完成", committed: "结果已提交", not_published: "未清理", rolled_back: "已回滚" }[view.status.status]);

export function SyncArchivesPage({ connected, busy, onBusyChange, onDirty }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void }) {
  const [page, setPage] = useState<SyncArchivePage>();
  const [cursor, setCursor] = useState<string | null>(null);
  const [cursorStack, setCursorStack] = useState<Array<string | null>>([]);
  const [pendingList, setPendingList] = useState<ArchiveCleanupView[]>([]);
  const [remotePendingList, setRemotePendingList] = useState<RemoteArchiveCleanupView[]>([]);
  const [view, setView] = useState<ArchiveCleanupView>();
  const [remoteView, setRemoteView] = useState<RemoteArchiveCleanupView>();
  const [confirmation, setConfirmation] = useState<{ kind: "cleanup"; request: ArchiveCleanupRequest } | { kind: "resume"; view: ArchiveCleanupView } | { kind: "remote_cleanup"; request: RemoteArchiveCleanupRequest } | { kind: "remote_resume"; view: RemoteArchiveCleanupView }>();
  const [notice, setNotice] = useState("");
  const [isLoading, setIsLoading] = useState(false);
  const [isLoaded, setIsLoaded] = useState(false);
  const [isRunning, setIsRunning] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const mountedRef = useRef(true);
  const activeIDRef = useRef<string | undefined>(undefined);
  const activeKindRef = useRef<"local" | "remote">("local");
  const triggerRef = useRef<HTMLButtonElement>(null);
  const unavailable = !connected || busy || isLoading || isRunning;
  const confirmationRequest = confirmation?.kind === "cleanup" || confirmation?.kind === "remote_cleanup" ? confirmation.request : confirmation?.view.request;
  const localConfirmationRequest = confirmation?.kind === "cleanup" ? confirmation.request : confirmation?.kind === "resume" ? confirmation.view.request : undefined;

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(isRunning); }, [isRunning, onDirty]);
  useEffect(() => {
    if (!isRunning) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      const id = activeIDRef.current;
      if (id) {
        try {
          if (activeKindRef.current === "remote") {
            const saved = await api.remoteArchiveCleanupStatus(id);
            if (active && activeIDRef.current === id) setRemoteView(saved);
          } else {
            const saved = await api.syncArchiveCleanupStatus(id);
            if (active && activeIDRef.current === id) setView(saved);
          }
        } catch { /* 首次登记前尚无状态，下次继续读取。 */ }
      }
      if (active) timer = setTimeout(() => void poll(), 750);
    };
    timer = setTimeout(() => void poll(), 150);
    return () => { active = false; clearTimeout(timer); };
  }, [isRunning]);

  const load = async (direction: "refresh" | "next" | "previous" = "refresh") => {
    if (unavailable || activeIDRef.current) return;
    const nextCursor = direction === "next" ? page?.nextCursor : direction === "previous" ? cursorStack[cursorStack.length - 1] : cursor;
    if (direction === "next" && !nextCursor || direction === "previous" && cursorStack.length === 0) return;
    setIsLoading(true); setNotice("");
    try {
      const [saved, pending, remotePending] = await Promise.all([api.syncArchives(nextCursor ?? null), api.pendingSyncArchiveCleanups(), api.pendingRemoteArchiveCleanups()]);
      if (!mountedRef.current) return;
      setPage(saved); setPendingList(pending); setRemotePendingList(remotePending); setCursor(nextCursor ?? null); setIsLoaded(true);
      if (direction === "next") setCursorStack((stack) => [...stack, cursor]);
      if (direction === "previous") setCursorStack((stack) => stack.slice(0, -1));
    } catch (error) { if (mountedRef.current) { setIsLoaded(false); setNotice(errorMessage(error)); } }
    finally { if (mountedRef.current) setIsLoading(false); }
  };

  const askCleanup = (entry: SyncArchiveEntry, trigger: HTMLButtonElement) => {
    triggerRef.current = trigger;
    setConfirmation({ kind: "cleanup", request: { operationId: crypto.randomUUID(), publicationOperationId: entry.publicationOperationId, syncOperationId: entry.syncOperationId ?? undefined, expectedRevision: entry.revision, archiveSha256: entry.archiveSha256, archiveSize: entry.archiveSize, confirm: true } });
  };
  const askRemoteCleanup = (entry: SyncArchiveEntry, trigger: HTMLButtonElement) => {
    if (!entry.archiveEtag) return;
    triggerRef.current = trigger;
    setConfirmation({ kind: "remote_cleanup", request: { operationId: crypto.randomUUID(), publicationOperationId: entry.publicationOperationId, expectedRevision: entry.revision, archiveSha256: entry.archiveSha256, archiveSize: entry.archiveSize, expectedArchiveEtag: entry.archiveEtag, confirm: true } });
  };
  const execute = async () => {
    if (!confirmation || unavailable || activeIDRef.current || !isLoaded) return;
    const selected = confirmation;
    const isRemote = selected.kind === "remote_cleanup" || selected.kind === "remote_resume";
    const id = selected.kind === "cleanup" || selected.kind === "remote_cleanup" ? selected.request.operationId : selected.view.request.operationId;
    activeIDRef.current = id; activeKindRef.current = isRemote ? "remote" : "local"; setConfirmation(undefined); setView(undefined); setRemoteView(undefined); setIsRunning(true); setIsCancelling(false); setNotice(""); onBusyChange(true);
    try {
      const saved = selected.kind === "remote_cleanup" ? await api.cleanupRemoteArchive(selected.request) : selected.kind === "remote_resume" ? await api.resumeRemoteArchiveCleanup(id) : selected.kind === "cleanup" ? await api.cleanupSyncArchive(selected.request) : await api.resumeSyncArchiveCleanup(id);
      if (mountedRef.current) isRemote ? setRemoteView(saved as RemoteArchiveCleanupView) : setView(saved as ArchiveCleanupView);
    } catch (error) {
      if (mountedRef.current) setNotice(errorMessage(error));
      try { const saved = isRemote ? await api.remoteArchiveCleanupStatus(id) : await api.syncArchiveCleanupStatus(id); if (mountedRef.current) isRemote ? setRemoteView(saved as RemoteArchiveCleanupView) : setView(saved as ArchiveCleanupView); } catch { /* 未登记的失败不伪造清理收据。 */ }
    } finally {
      activeIDRef.current = undefined;
      try {
        const [saved, pending, remotePending] = await Promise.all([api.syncArchives(cursor), api.pendingSyncArchiveCleanups(), api.pendingRemoteArchiveCleanups()]);
        if (mountedRef.current) { setPage(saved); setPendingList(pending); setRemotePendingList(remotePending); setIsLoaded(true); }
      } catch (error) { if (mountedRef.current) { setIsLoaded(false); setNotice(`任务列表刷新失败，请重新加载：${errorMessage(error)}`); } }
      if (mountedRef.current) { setIsRunning(false); setIsCancelling(false); onBusyChange(false); }
    }
  };
  const cancel = async () => {
    const id = activeIDRef.current;
    const activeView = activeKindRef.current === "remote" ? remoteView : view;
    if (!id || isCancelling || !activeView?.status.cancellable || activeView.status.cancelRequested) return;
    setIsCancelling(true);
    try { await api.cancelOperation(id); if (mountedRef.current) setNotice("已请求取消；最终状态以持久化结果为准。"); }
    catch (error) { if (mountedRef.current) { setNotice(errorMessage(error)); setIsCancelling(false); } }
  };

  return <div className="space-y-6">
    <Card><CardHeader><CardTitle>本地同步归档</CardTitle><CardDescription>查看上传与双向同步保留的本地归档，核验并清理已结束任务的副本，释放便携目录空间。</CardDescription></CardHeader><CardContent className="space-y-4">
      <p className="text-sm leading-6 text-muted-foreground">待恢复或仍在运行的任务受保护。清理前会核对任务来源、最终文件与内容哈希；临时文件、远端快照、原始配置和恢复点保留。</p>
      <Button variant="outline" disabled={unavailable} onClick={() => void load()}><RefreshCw className="size-4" aria-hidden="true" />{isLoading ? "正在加载…" : "加载归档与清理状态"}</Button>
      {!connected && <p className="text-sm text-muted-foreground">请通过 Tauri 桌面程序连接本地数据库。</p>}
    </CardContent></Card>
    {notice && <Alert variant="destructive"><AlertTitle>操作未完成</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    {view && <Card><CardHeader><CardTitle>清理状态</CardTitle></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{statusLabel(view)}</p><p className="break-all text-xs text-muted-foreground">操作 ID：{view.request.operationId}</p><p className="text-sm text-muted-foreground">{view.status.status === "completed" ? view.outcome === "removed" ? `已删除 ${formatSize(view.request.archiveSize)} 的本地归档。` : "原文件不存在；本次未计入释放空间。" : `进度 ${view.status.progressCurrent}/${view.status.progressTotal ?? 1}。进入删除阶段后请等待结果保存。`}</p>{view.status.errorCode && <p className="text-sm">错误码：{view.status.errorCode}</p>}{isRunning && <Button variant="outline" disabled={isCancelling || !view.status.cancellable || view.status.cancelRequested} onClick={() => void cancel()}>{isCancelling ? "正在请求取消…" : "取消清理"}</Button>}</CardContent></Card>}
    {remoteView && <Card><CardHeader><CardTitle>远端归档清理状态</CardTitle></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{remoteStatusLabel(remoteView)}</p><p className="break-all text-xs text-muted-foreground">操作 ID：{remoteView.request.operationId}</p><p className="text-sm text-muted-foreground">{remoteView.status.status === "completed" ? remoteView.outcome === "removed" ? `已删除远端归档 ${formatSize(remoteView.request.archiveSize)}。` : "远端归档已不存在；本次保存为已完成。" : `进度 ${remoteView.status.progressCurrent}/${remoteView.status.progressTotal ?? 2}。删除登记后请等待条件删除结果保存。`}</p><p className="break-all text-xs text-muted-foreground">强 ETag：{remoteView.request.expectedArchiveEtag}</p>{remoteView.status.errorCode && <p className="text-sm">错误码：{remoteView.status.errorCode}</p>}{isRunning && <Button variant="outline" disabled={isCancelling || !remoteView.status.cancellable || remoteView.status.cancelRequested} onClick={() => void cancel()}>{isCancelling ? "正在请求取消…" : "取消远端清理"}</Button>}</CardContent></Card>}
    {pendingList.length > 0 && <Card><CardHeader><CardTitle>待完成清理</CardTitle><CardDescription>继续原操作只核验原归档。已删除但收据未保存的文件会补交不存在结果。</CardDescription></CardHeader><CardContent className="space-y-4">{pendingList.map((pending) => <div key={pending.request.operationId} className="flex flex-wrap items-center justify-between gap-3 rounded-lg border p-4"><div className="min-w-0 space-y-1"><p className="text-sm">{statusLabel(pending)}</p><p className="break-all text-xs text-muted-foreground">{pending.request.publicationOperationId}</p></div><Button variant="outline" disabled={unavailable || !isLoaded || pending.status.status !== "recovery_required"} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation({ kind: "resume", view: pending }); }}>恢复原清理</Button></div>)}</CardContent></Card>}
    {remotePendingList.length > 0 && <Card><CardHeader><CardTitle>待恢复远端清理</CardTitle><CardDescription>仅恢复原操作，重新核验强 ETag；条件删除已登记后遇到未知结果时保留恢复入口。</CardDescription></CardHeader><CardContent className="space-y-4">{remotePendingList.map((pending) => <div key={pending.request.operationId} className="flex flex-wrap items-center justify-between gap-3 rounded-lg border p-4"><div className="min-w-0 space-y-1"><p className="text-sm">{remoteStatusLabel(pending)}</p><p className="break-all text-xs text-muted-foreground">{pending.request.publicationOperationId}</p><p className="break-all text-xs text-muted-foreground">ETag：{pending.request.expectedArchiveEtag}</p></div><Button variant="outline" disabled={unavailable || !isLoaded || pending.status.status !== "recovery_required"} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation({ kind: "remote_resume", view: pending }); }}>恢复远端清理</Button></div>)}</CardContent></Card>}
    {page && <section aria-label="归档记录" className="space-y-4">{page.itemList.length === 0 ? <div className="rounded-xl border border-dashed p-8 text-center"><Archive className="mx-auto mb-3 size-8 text-muted-foreground" aria-hidden="true" /><p className="text-sm">本页没有已登记的同步归档。</p></div> : page.itemList.map((entry) => <Card key={entry.publicationOperationId}><CardContent className="space-y-4 pt-6"><div className="flex flex-wrap items-center justify-between gap-3"><div className="flex flex-wrap items-center gap-2"><Badge variant="outline">{entry.localArchiveState === "removed" ? "已清理" : entry.canCleanup ? "可核验清理" : "受保护"}</Badge><Badge variant="secondary">{entry.syncOperationId ? "未登记远端发布" : "已登记发布"}</Badge>{entry.canRemoteCleanup && <Badge variant="secondary">远端归档可清理</Badge>}<span className="text-sm">{formatSize(entry.archiveSize)}</span></div><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={unavailable || !isLoaded || !entry.canCleanup} onClick={(event) => askCleanup(entry, event.currentTarget)}>核验并清理本地</Button><Button variant="outline" disabled={unavailable || !isLoaded || !entry.canRemoteCleanup} onClick={(event) => askRemoteCleanup(entry, event.currentTarget)}>核验并清理远端</Button></div></div><dl className="grid min-w-0 grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-xs">{entry.syncOperationId && <><dt className="text-muted-foreground">同步任务</dt><dd className="break-all">{entry.syncOperationId}</dd></>}<dt className="text-muted-foreground">{entry.syncOperationId ? "归档身份" : "原发布"}</dt><dd className="break-all">{entry.publicationOperationId}</dd><dt className="text-muted-foreground">目标 ID</dt><dd className="break-all">{entry.targetId}</dd><dt className="text-muted-foreground">创建时间</dt><dd className="break-words">{formatUTC(entry.createdAt)}</dd><dt className="text-muted-foreground">SHA-256</dt><dd className="break-all font-mono">{entry.archiveSha256}</dd>{entry.archiveEtag && <><dt className="text-muted-foreground">远端强 ETag</dt><dd className="break-all font-mono">{entry.archiveEtag}</dd></>}</dl></CardContent></Card>)}<div className="flex flex-wrap items-center gap-3"><Button variant="outline" disabled={unavailable || cursorStack.length === 0} onClick={() => void load("previous")}>上一页</Button><span className="text-sm text-muted-foreground">第 {cursorStack.length + 1} 页 · 每页最多 50 项</span><Button variant="outline" disabled={unavailable || !page.nextCursor} onClick={() => void load("next")}>下一页</Button></div></section>}
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open && !isRunning) setConfirmation(undefined); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>{confirmation?.kind === "remote_resume" ? "恢复远端归档清理" : confirmation?.kind === "resume" ? "恢复原归档清理" : confirmation?.kind === "remote_cleanup" ? "清理远端归档" : "清理本地归档"}</DialogTitle><DialogDescription>{confirmation?.kind === "remote_resume" ? "将继续原远端清理，重新核对强 ETag 后完成条件删除或补交结果。" : confirmation?.kind === "resume" ? "将继续原操作，核对原文件身份后完成清理或补交结果。" : confirmation?.kind === "remote_cleanup" ? "确认删除此孤立远端归档？只删除快照，不删除索引；核验通过后条件删除无法撤销。" : localConfirmationRequest?.syncOperationId ? "确认删除此双向同步任务保留的本地归档？核验通过后删除无法撤销，历史任务与导入收据保留。" : "确认删除此上传归档的本地副本？核验通过后删除无法撤销。远端快照保留。"}</DialogDescription></DialogHeader><p className="break-all text-sm text-muted-foreground">{confirmationRequest?.publicationOperationId}</p>{localConfirmationRequest?.syncOperationId && <p className="break-all text-sm text-muted-foreground">同步任务：{localConfirmationRequest.syncOperationId}</p>}<DialogFooter><Button variant="outline" onClick={() => setConfirmation(undefined)}>返回</Button><Button variant="destructive" className="text-[color-mix(in_oklch,var(--destructive),var(--foreground)_30%)]" disabled={unavailable || !isLoaded} onClick={() => void execute()}>{confirmation?.kind === "remote_resume" ? "确认恢复远端清理" : confirmation?.kind === "resume" ? "确认恢复清理" : confirmation?.kind === "remote_cleanup" ? "确认清理远端归档" : "确认清理本地副本"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
