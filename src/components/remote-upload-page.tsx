import { useEffect, useRef, useState } from "react";
import { CloudUpload, RefreshCw } from "lucide-react";
import { api, errorMessage } from "../api";
import type { PortableExportReview, SyncTargetView, RemoteSnapshotReview, RemoteUploadView } from "../api";
import { formatUTC } from "../lib/time";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { DialogPrimitiveRoot, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogFooter } from "./ui/dialog";
import { Progress } from "./ui/progress";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function RemoteUploadPage({ connected, busy, onBusyChange, onDirty }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void }) {
  const [targetList, setTargetList] = useState<SyncTargetView[]>([]);
  const [targetID, setTargetID] = useState("");
  const [localReview, setLocalReview] = useState<PortableExportReview>();
  const [remoteReview, setRemoteReview] = useState<RemoteSnapshotReview>();
  const [isContentConfirmed, setIsContentConfirmed] = useState(false);
  const [isReplaceConfirmed, setIsReplaceConfirmed] = useState(false);
  const [isExpired, setIsExpired] = useState(false);
  const [isLoaded, setIsLoaded] = useState(false);
  const [pendingList, setPendingList] = useState<RemoteUploadView[]>([]);
  const [view, setView] = useState<RemoteUploadView>();
  const [resumeTarget, setResumeTarget] = useState<RemoteUploadView>();
  const [isRecoveryCancel, setIsRecoveryCancel] = useState(false);
  const [stage, setStage] = useState<"idle" | "loading" | "local" | "remote" | "upload" | "resume">("idle");
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const mountedRef = useRef(true);
  const activeRef = useRef<{ id: string; kind: string; protocol: "webdav" | "s3"; cancelled: boolean } | undefined>(undefined);
  const resumeFocusRef = useRef<HTMLButtonElement>(null);
  const target = targetList.find((item) => item.targetId === targetID);
  const unavailable = !connected || busy || stage !== "idle";
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; const active = activeRef.current; if (active && ["local", "remote"].includes(active.kind)) { active.cancelled = true; void api.cancelOperation(active.id).catch(() => {}); onBusyChange(false); } };
  }, []);
  useEffect(() => { onDirty(Boolean(localReview || remoteReview) || ["local", "remote", "upload", "resume"].includes(stage)); }, [localReview, remoteReview, stage, onDirty]);
  useEffect(() => {
    setIsExpired(false);
    if (!localReview || !remoteReview) return;
    const timer = setTimeout(() => { setIsExpired(true); setIsContentConfirmed(false); setIsReplaceConfirmed(false); }, Math.max(0, Math.min(localReview.expiresAt, remoteReview.expiresAt) - Date.now()));
    return () => clearTimeout(timer);
  }, [localReview, remoteReview]);
  useEffect(() => {
    if (stage !== "upload" && stage !== "resume") return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try { const id = activeRef.current?.id; if (id) { const saved = await (activeRef.current?.protocol === "s3" ? api.s3UploadStatus(id) : api.webdavUploadStatus(id)); if (active) setView(current => !current || current.operationId !== saved.operationId || (current.status.revision ?? 0) <= (saved.status.revision ?? 0) && !(["completed", "failed", "cancelled"].includes(current.status.status) && !["completed", "failed", "cancelled"].includes(saved.status.status)) ? saved : current); } } catch { /* 初次操作尚未登记时等待下一次状态读取。 */ }
      if (active) timer = setTimeout(() => void poll(), 750);
    };
    timer = setTimeout(() => void poll(), 150);
    return () => { active = false; clearTimeout(timer); };
  }, [stage]);

  const load = async () => {
    if (!connected || busy || activeRef.current || stage !== "idle") return;
    setStage("loading"); showNotice("");
    try {
      const [list, webdavPending, s3Pending] = await Promise.all([api.syncTargets(), api.pendingWebdavUploads(), api.pendingS3Uploads()]);
      const pending = [...webdavPending, ...s3Pending];
      if (mountedRef.current) { setTargetList(list); setPendingList(pending); setIsLoaded(true); }
    } catch (error) { if (mountedRef.current) { showNotice(errorMessage(error), true); setIsLoaded(false); } }
    finally { if (mountedRef.current) setStage("idle"); }
  };
  const run = async (kind: "local" | "remote" | "upload" | "resume", resume?: RemoteUploadView, isCancel = false) => {
    if (unavailable || activeRef.current || kind !== "resume" && (!target || !isLoaded || pendingList.length > 0)) return;
    if (kind === "upload" && (!localReview || !remoteReview || !isContentConfirmed || !isReplaceConfirmed || isExpired)) return;
    const active = { id: resume?.operationId ?? crypto.randomUUID(), kind, protocol: resume?.protocol ?? target?.config.kind ?? "webdav", cancelled: false };
    activeRef.current = active; setStage(kind); setIsCancelling(false); showNotice(""); onBusyChange(true);
    if (kind === "local") { setLocalReview(undefined); setIsContentConfirmed(false); }
    if (kind === "remote") { setRemoteReview(undefined); setIsReplaceConfirmed(false); }
    setView(undefined);
    try {
      if (kind === "local") { const saved = await api.reviewPortableExport(active.id); if (mountedRef.current && !active.cancelled) setLocalReview(saved); }
      if (kind === "remote" && target) { const saved = await (active.protocol === "s3" ? api.reviewS3Snapshot : api.reviewWebdavSnapshot)({ operationId: active.id, targetId: target.targetId, expectedRevision: target.revision, confirm: true }); if (mountedRef.current && !active.cancelled) setRemoteReview(saved); }
      if (kind === "upload" && localReview && remoteReview && target) {
        const saved = await (active.protocol === "s3" ? api.startS3Upload : api.startWebdavUpload)({ remote: { source: { operationId: active.id, targetId: target.targetId, expectedRevision: target.revision, confirm: true }, reviewOperationId: remoteReview.operationId, expectedHeadSha256: remoteReview.headSha256 }, exportReviewOperationId: localReview.operationId, expectedContentSha256: localReview.contentSha256, confirmNoEmbeddedCredentials: true, confirmReplaceRemote: true });
        if (mountedRef.current) { setView(saved); setLocalReview(undefined); setRemoteReview(undefined); }
      }
      if (kind === "resume" && resume) { if (isCancel) await api.cancelOperation(active.id); const saved = await (active.protocol === "s3" ? api.resumeS3Upload : api.resumeWebdavUpload)(active.id); if (mountedRef.current) setView(saved); }
    } catch (error) {
      if (mountedRef.current) showNotice(errorMessage(error), true);
      if (kind === "upload" || kind === "resume") { try { const saved = await (active.protocol === "s3" ? api.s3UploadStatus : api.webdavUploadStatus)(active.id); if (mountedRef.current) setView(saved); } catch { /* 未登记失败不虚构恢复任务。 */ } }
    } finally {
      if (kind === "upload" || kind === "resume") { try { const pending = (await Promise.all([api.pendingWebdavUploads(), api.pendingS3Uploads()])).flat(); if (mountedRef.current) setPendingList(pending); } catch (error) { if (mountedRef.current) { setIsLoaded(false); showNotice(`任务刷新失败：${errorMessage(error)}`, true); } } }
      activeRef.current = undefined;
      if (mountedRef.current) { if (active.cancelled && ["local", "remote"].includes(kind)) showNotice("审查已取消，返回结果已丢弃。"); setStage("idle"); setIsCancelling(false); onBusyChange(false); }
    }
  };
  const cancel = async () => {
    const active = activeRef.current;
    if (!active || isCancelling || view && !view.status.cancellable && ["upload", "resume"].includes(active.kind)) return;
    active.cancelled = true; setIsCancelling(true);
    try { await api.cancelOperation(active.id); if (mountedRef.current) showNotice("取消已登记；已发出的写请求会先结束并核对结果。"); }
    catch (error) { if (mountedRef.current) { showNotice(`取消尚未确认：${errorMessage(error)}`, true); setIsCancelling(false); } }
  };
  const renderOutcome = (saved: RemoteUploadView) => saved.status.status === "completed" && saved.publication?.stage === "completed" ? "完整快照和远端最新索引已核验，其他设备仍需确认导入。" : saved.status.status === "cancelled" ? "上传已取消，可能的远端残留归档保留待清理。" : saved.status.status === "recovery_required" ? "上传结果需要核验，请继续原操作；不要重新上传替代归档。" : saved.status.status === "failed" ? "上传失败，本次没有确认远端提交成功。" : "上传尚未结束，请查询实际状态。";

  return <div className="space-y-6">
    <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>上传完整快照</CardTitle><Badge variant="outline">配置与资源</Badge></div><CardDescription>选择目标 → 生成本机清单 → 读取远端版本 → 确认上传。上传会替换远端最新索引。</CardDescription></CardHeader><CardContent className="space-y-4">
      <div className="flex flex-wrap items-center gap-3"><Button variant="outline" disabled={unavailable} onClick={() => void load()}><RefreshCw aria-hidden="true" className="size-4" />{stage === "loading" ? "正在加载…" : "加载目标与恢复任务"}</Button><Select value={targetID} disabled={unavailable || !isLoaded || pendingList.length > 0} onValueChange={(value) => { setTargetID(value ?? ""); setRemoteReview(undefined); setIsReplaceConfirmed(false); }}><SelectTrigger className="min-h-11 w-full min-w-0 sm:w-72" aria-label="上传目标"><SelectValue placeholder="选择 WebDAV 或 S3 目标" /></SelectTrigger><SelectContent>{targetList.map((item) => <SelectItem key={item.targetId} value={item.targetId} disabled={item.pending}>{item.name} · {item.config.kind === "s3" ? "S3" : "WebDAV"}</SelectItem>)}</SelectContent></Select></div>
      {target && <div className="space-y-1 rounded-lg border bg-muted/40 p-4 text-sm"><p className="font-medium">{target.name} · {target.config.kind === "s3" ? "S3" : "WebDAV"}</p><p className="break-all text-muted-foreground">{target.config.endpointUrl}</p>{target.config.kind === "s3" && <p className="break-all text-muted-foreground">桶：{target.config.bucket} · 区域：{target.config.region} · 前缀：{target.config.prefix || "（根目录）"}</p>}</div>}
      {!connected && <p className="text-sm">请连接 Tauri 桌面程序后上传。</p>}
      {pendingList.length > 0 && <p className="text-sm">请先处理已有上传任务，再开始新上传。</p>}
      <div className="flex flex-wrap gap-3"><Button variant="outline" disabled={unavailable || !target || !isLoaded || pendingList.length > 0} onClick={() => void run("local")}>生成本机导出清单</Button><Button variant="outline" disabled={unavailable || !target || !isLoaded || pendingList.length > 0} onClick={() => void run("remote")}>读取远端版本</Button></div>
      {localReview && <div className="space-y-2 rounded-lg border p-4 text-sm"><p className="font-medium">本机清单：{localReview.objectCount} 个对象 · {localReview.resourceCount} 个资源文件</p><p className="text-muted-foreground">资源 {(localReview.resourceBytes / 1024).toFixed(1)} KiB · 有效期至 {formatUTC(localReview.expiresAt)}</p><p className="break-all font-mono text-xs">{localReview.contentSha256}</p></div>}
      {remoteReview && <div className="space-y-2 rounded-lg border p-4 text-sm"><p className="font-medium">{remoteReview.head ? `远端当前版本 ${remoteReview.head.index.revision}` : "远端尚无快照，将创建首个版本"}</p>{remoteReview.head && <p className="break-all font-mono text-xs">{remoteReview.head.index.snapshot_id}</p>}<p className="text-muted-foreground">有效期至 {formatUTC(remoteReview.expiresAt)}</p></div>}
      {localReview && remoteReview && <div className="space-y-3"><label className="flex min-h-11 items-start gap-3 rounded-lg border p-4 text-sm leading-6"><Checkbox className="mt-1" checked={isContentConfirmed} disabled={unavailable || isExpired} onCheckedChange={(checked) => setIsContentConfirmed(checked === true)} /><span>我已核对 Prompt、MCP 参数和 Skills 自由内容，确认其中没有 API Key、Token、认证 Header 或其他秘密，同意上传这些内容。</span></label><label className="flex min-h-11 items-start gap-3 rounded-lg border p-4 text-sm leading-6"><Checkbox className="mt-1" checked={isReplaceConfirmed} disabled={unavailable || isExpired} onCheckedChange={(checked) => setIsReplaceConfirmed(checked === true)} /><span>确认将完整快照上传至「{target?.name}」，并以审查版本为基线替换远端最新索引；远端发生变化时停止。</span></label><Button disabled={unavailable || isExpired || !isContentConfirmed || !isReplaceConfirmed} onClick={() => void run("upload")}><CloudUpload aria-hidden="true" className="size-4" />确认并上传</Button>{isExpired && <Alert variant="destructive"><AlertTitle>审查已过期</AlertTitle><AlertDescription>请重新生成清单并读取远端版本。</AlertDescription></Alert>}</div>}
      {stage !== "idle" && stage !== "loading" && <div role="status" className="space-y-3"><p className="text-sm">{stage === "local" ? "正在采集并检查本机内容…" : stage === "remote" ? "正在读取远端最新索引…" : view?.status.cancellable === false ? "写请求已登记，等待完成并核验；当前不可取消。" : "正在准备、上传或核对原操作…"}</p><Progress aria-label="快照上传进度" value={view?.status.progressCurrent == null ? undefined : Math.min(100, view.status.progressCurrent / 3 * 100)} /><Button variant="outline" disabled={isCancelling || Boolean(["upload", "resume"].includes(stage) && view && !view.status.cancellable)} onClick={() => void cancel()}>{isCancelling ? "等待取消结果…" : "取消当前任务"}</Button></div>}
      {notice && <Alert role={noticeIsError ? "alert" : "status"} aria-live="polite" variant={noticeIsError ? "destructive" : "default"}><AlertTitle>{noticeIsError ? "快照上传未完成" : "快照上传反馈"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      <p className="text-sm leading-6 text-muted-foreground">凭据、设备目录和运行状态不上传。内容检查无法识别任意编码或未登记的秘密。失败时保留原操作与私有归档，恢复会再次检查；远端残留归档可在“同步归档”页面按强 ETag 核验后条件清理。</p>
    </CardContent></Card>
    {view && <Card><CardHeader><CardTitle>上传结果</CardTitle></CardHeader><CardContent className="space-y-3 text-sm"><p role="status">{renderOutcome(view)}</p><p className="break-all font-mono text-xs">操作 ID：{view.operationId}</p><p>状态：{view.status.status} · 阶段：{view.publication?.stage ?? "preparing"}</p>{view.status.errorCode && <p>错误码：{view.status.errorCode}</p>}</CardContent></Card>}
    {pendingList.length > 0 && <Card><CardHeader><CardTitle>待恢复上传</CardTitle><CardDescription>只继续原确认的快照，不上传此后本机的新修改。</CardDescription></CardHeader><CardContent className="space-y-4">{pendingList.map((item) => <div key={item.operationId} className="space-y-3 rounded-lg border p-4 text-sm"><p className="break-all font-mono text-xs">{item.operationId}</p><p>{item.protocol === "s3" ? "S3" : "WebDAV"} · {targetList.find(target => target.targetId === item.targetId)?.name ?? item.targetId}</p><p>{renderOutcome(item)}</p><div className="flex flex-wrap gap-3"><Button variant="outline" disabled={unavailable || !item.publication || !["accepted", "recovery_required", "cancel_requested"].includes(item.status.status)} onClick={(event) => { resumeFocusRef.current = event.currentTarget; setIsRecoveryCancel(false); setResumeTarget(item); }}>核验并继续原上传</Button>{item.status.cancellable && <Button variant="outline" disabled={unavailable || !item.publication} onClick={(event) => { resumeFocusRef.current = event.currentTarget; setIsRecoveryCancel(true); setResumeTarget(item); }}>取消原上传</Button>}</div></div>)}</CardContent></Card>}
    <DialogPrimitiveRoot open={Boolean(resumeTarget)} onOpenChange={(open) => { if (!open && !busy) setResumeTarget(undefined); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); resumeFocusRef.current?.focus(); }}><DialogHeader><DialogTitle>{isRecoveryCancel ? "取消原上传" : "继续原上传"}</DialogTitle><DialogDescription>{isRecoveryCancel ? "将登记取消并按原状态完成核验；已发出的写请求不会强行中断，可能的远端归档保留待清理。索引已进入提交阶段时不能取消。" : "将读取原目标并核验原归档和索引。已提交时只恢复收据，未提交时按原条件计划继续，发生冲突时停止。"}</DialogDescription></DialogHeader><p className="break-all text-xs">{resumeTarget?.operationId}</p><DialogFooter><Button variant="outline" onClick={() => setResumeTarget(undefined)}>返回</Button><Button onClick={() => { const saved = resumeTarget; setResumeTarget(undefined); if (saved) void run("resume", saved, isRecoveryCancel); }}>{isRecoveryCancel ? "确认取消原上传" : "确认核验并继续"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
