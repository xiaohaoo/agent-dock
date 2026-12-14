import { useEffect, useRef, useState } from "react";
import { Cloud, KeyRound, Plus, RefreshCw } from "lucide-react";
import { useNavigate } from "react-router-dom";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, SyncTargetDeleteRequest, SyncTargetView, WebdavProbeRequest } from "../api";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogPrimitiveRoot, DialogContent, DialogHeader, DialogTitle, DialogDescription, DialogFooter } from "./ui/dialog";
import { SyncTargetForm } from "./sync-target-form";
import { SyncCredentialEditor } from "./sync-credential-editor";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function SyncPage({ connected, busy, onBusyChange, onDirty, onNotice, onLeave }: {
  connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void;
  onDirty: (value: boolean) => void; onNotice: (value: string) => void; onLeave: (action: () => void) => void;
}) {
  const navigate = useNavigate();
  const [targetList, setTargetList] = useState<SyncTargetView[]>();
  const [loadError, setLoadError] = useState("");
  const [editing, setEditing] = useState<SyncTargetView | "new">();
  const [credentialTarget, setCredentialTarget] = useState<SyncTargetView>();
  const [deleting, setDeleting] = useState<{ target: SyncTargetView; request: SyncTargetDeleteRequest }>();
  const [deleteNotice, setDeleteNotice] = useState("");
  const [probeDraft, setProbeDraft] = useState<{ target: SyncTargetView; request: WebdavProbeRequest }>();
  const [probeTask, setProbeTask] = useState<{ request: WebdavProbeRequest; targetName: string; kind: SyncTargetView["config"]["kind"]; isRunning: boolean }>();
  const [probeStatus, setProbeStatus] = useState<OperationStatusResponse>();
  const [isProbeStatusBusy, setIsProbeStatusBusy] = useState(false);
  const [isProbeCancelBusy, setIsProbeCancelBusy] = useState(false);
  const probeIDRef = useRef<string | undefined>(undefined);
  const probeTriggerRef = useRef<HTMLButtonElement | null>(null);
  const probePanelRef = useRef<HTMLDivElement | null>(null);

  const updateProbeStatus = (saved: OperationStatusResponse) => {
    if (saved.operationId !== probeIDRef.current) return;
    setProbeStatus((old) => {
      if (old?.operationId === saved.operationId && (["completed", "failed", "cancelled"].includes(old.status) || (old.revision ?? 0) > (saved.revision ?? 0) || old.cancelRequested && !saved.cancelRequested)) return old;
      return saved;
    });
  };

  useEffect(() => {
    if (!connected) return;
    let active = true;
    void api.syncTargets().then((value) => { if (active) { setTargetList(value); setLoadError(""); } }).catch((error: unknown) => { if (active) setLoadError(errorMessage(error)); });
    return () => { active = false; };
  }, [connected]);

  const reload = async (recover = false) => {
    onBusyChange(true);
    try {
      const recovery = recover ? await api.syncCredentialRecover() : undefined;
      setTargetList(await api.syncTargets()); setLoadError("");
      if (recovery) onNotice(`已恢复 ${recovery.completedCount} 个同步凭据操作，${recovery.pendingCount} 个仍待处理。`);
    } catch (error) { setLoadError(errorMessage(error)); }
    finally { onBusyChange(false); }
  };
  const remove = async () => {
    if (!deleting) return;
    onBusyChange(true);
    try {
      const saved = await api.deleteSyncTarget(deleting.request);
      setDeleting(undefined);
      onNotice(saved.cleanupRequired ? "目标已删除；旧凭据尚待清理，请执行恢复。" : "同步目标及其凭据已删除。");
      setTargetList(await api.syncTargets());
    } catch (error) { setDeleteNotice(errorMessage(error)); onNotice(errorMessage(error)); }
    finally { onBusyChange(false); }
  };

  const checkConnection = async () => {
    if (!probeDraft) return;
    const { target, request } = probeDraft;
    if (busy) return;
    probeIDRef.current = request.operationId;
    setProbeDraft(undefined); setProbeStatus(undefined);
    setProbeTask({ request, targetName: target.name, kind: target.config.kind, isRunning: true });
    onBusyChange(true);
    try {
      if (target.config.kind === "s3") {
        const outcome = await api.probeS3SyncTarget(request);
        setTargetList((old) => old?.map((item) => item.targetId === outcome.targetId && item.revision === outcome.targetRevision ? { ...item, lastS3Probe: outcome } : item));
        onNotice(outcome.status === "index_available" ? `「${target.name}」S3 索引已通过完整性检查；尚未检查写权限。` : outcome.status === "index_absent" ? `「${target.name}」返回 NoSuchKey，尚无 Agent Dock 索引；尚未检查写权限。` : `「${target.name}」检查未成功，请查询实际状态。`);
      } else {
        const outcome = await api.probeSyncTarget(request);
        setTargetList((old) => old?.map((item) => item.targetId === outcome.targetId && item.revision === outcome.targetRevision ? { ...item, lastProbe: outcome } : item));
        onNotice(`「${target.name}」WebDAV 目录可读取；本次未检查写权限，也未上传快照。`);
      }
    } catch (error) { onNotice(errorMessage(error)); }
    finally {
      try { setTargetList(await api.syncTargets()); } catch (error) { setLoadError(errorMessage(error)); }
      try { updateProbeStatus(await api.operationStatus(request.operationId)); } catch { /* 凭据或目标预检被拒绝时不会创建远端操作记录。 */ }
      setProbeTask((old) => old?.request.operationId === request.operationId ? { ...old, isRunning: false } : old);
      onBusyChange(false);
    }
  };
  const readProbeStatus = async () => {
    if (!probeTask) return;
    setIsProbeStatusBusy(true);
    try { updateProbeStatus(await api.operationStatus(probeTask.request.operationId)); setTargetList(await api.syncTargets()); }
    catch (error) { onNotice(errorMessage(error)); }
    finally { setIsProbeStatusBusy(false); }
  };
  const cancelProbe = async () => {
    if (!probeTask) return;
    setIsProbeCancelBusy(true);
    try { updateProbeStatus(await api.cancelOperation(probeTask.request.operationId)); }
    catch (error) { onNotice(errorMessage(error)); }
    finally { setIsProbeCancelBusy(false); }
  };

  return <div className="space-y-6">
    <Card><CardHeader><CardTitle>配置同步目标</CardTitle><CardDescription>集中管理 WebDAV 与 S3 兼容存储的连接配置。</CardDescription></CardHeader><CardContent className="space-y-4">
      <div className="flex items-start gap-3 rounded-lg border bg-muted/40 p-4"><Cloud className="mt-0.5 size-5 shrink-0 text-muted-foreground" aria-hidden="true" /><div className="min-w-0 space-y-2 text-sm"><p className="font-medium">远端完整快照</p><p className="leading-6 text-muted-foreground">可检查目录、获取远端快照并确认导入，或审查本机内容后确认上传。WebDAV 和 S3 均支持完整快照读取、确认上传与原操作核验恢复。登记目标不会上传数据。</p><div className="flex flex-wrap gap-3"><Button variant="outline" disabled={busy} onClick={() => onLeave(() => navigate("/sync/pull"))}>前往云端拉取</Button><Button variant="outline" disabled={busy} onClick={() => onLeave(() => navigate("/sync/run"))}>逐项合并并同步</Button><Button variant="outline" disabled={busy} onClick={() => onLeave(() => navigate("/sync/upload"))}>前往快照上传</Button></div></div></div>
      <div className="flex flex-wrap gap-2"><Button disabled={busy || !connected || !targetList || targetList.length >= 64} onClick={() => onLeave(() => setEditing("new"))}><Plus size={16} aria-hidden="true" />新增目标</Button><Button variant="outline" disabled={busy || !connected} onClick={() => void reload()}><RefreshCw size={16} aria-hidden="true" />刷新目标</Button><Button variant="outline" disabled={busy || !connected} onClick={() => void reload(true)}>恢复待完成凭据操作</Button></div>
      <p className="text-xs leading-6 text-muted-foreground">凭据仅写入本机系统密钥链。当前支持公网 HTTPS 端点；密码和 Token 请在保存目标后单独设置。</p>
    </CardContent></Card>
    {loadError && <Alert variant="destructive"><AlertTitle>同步目标读取失败</AlertTitle><AlertDescription className="break-words">{loadError}</AlertDescription></Alert>}
    {probeTask && <Card ref={probePanelRef} tabIndex={-1} aria-label="连接检查任务"><CardHeader><CardTitle>「{probeTask.targetName}」连接检查</CardTitle><CardDescription>{probeTask.kind === "s3" ? "只读取固定前缀下的 Agent Dock 索引。" : "只读取目录属性。"}不改动远端文件，检查上限 30 秒。</CardDescription></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{probeStatus ? ({ accepted: "已登记，等待检查", running: probeTask.kind === "s3" ? "正在检查 S3 索引" : "正在检查目录", cancel_requested: "取消请求已登记", cancelled: "检查已取消", completed: "检查已完成", failed: "检查失败", recovery_required: "检查状态需要恢复", committed: "结果已保存", not_published: "未发布", rolled_back: "已回滚" }[probeStatus.status]) : probeTask.isRunning ? "正在准备并检查连接…" : "检查调用已结束，可查询持久化状态。"}</p><p className="break-all text-xs text-muted-foreground">操作 ID：{probeTask.request.operationId}</p><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={isProbeStatusBusy} onClick={() => void readProbeStatus()}>查询实际状态</Button><Button variant="outline" disabled={isProbeCancelBusy || !probeTask.isRunning || Boolean(probeStatus && (!probeStatus.cancellable || probeStatus.cancelRequested))} onClick={() => void cancelProbe()}>{isProbeCancelBusy || probeTask.isRunning && probeStatus?.cancelRequested ? "正在取消…" : probeStatus?.status === "cancelled" ? "已取消" : "取消检查"}</Button></div></CardContent></Card>}
    {!connected ? <p className="rounded-lg border p-6 text-sm text-muted-foreground">通过 Tauri 桌面程序连接本地数据库后管理同步目标。</p> : !targetList ? <p role="status" className="p-6 text-sm text-muted-foreground">{loadError ? "同步目标读取失败，请重试。" : "正在读取同步目标…"}</p> : targetList.length === 0 ? <div className="rounded-xl border border-dashed p-8 text-center"><Cloud className="mx-auto mb-3 size-8 text-muted-foreground" aria-hidden="true" /><p className="font-medium">尚未添加同步目标</p><p className="mt-2 text-sm text-muted-foreground">添加 WebDAV 目录或 S3 存储桶，准备同步所需的连接配置。</p></div> : <div className="grid min-w-0 gap-4 xl:grid-cols-2">{targetList.map((target) => <Card key={target.targetId} className="min-w-0"><CardHeader><div className="flex flex-wrap items-center gap-2"><CardTitle className="min-w-0 break-all">{target.name}</CardTitle><Badge variant="secondary">{target.config.kind === "webdav" ? "WebDAV" : "S3"}</Badge>{target.pending && <Badge variant="outline">凭据待恢复</Badge>}</div><CardDescription className="break-all">{target.config.endpointUrl}</CardDescription></CardHeader><CardContent className="space-y-4"><dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm"><dt className="text-muted-foreground">最近检查</dt><dd className="space-y-1">{target.config.kind === "s3" && target.lastS3Probe ? <><p>{({ index_available: "索引完整性检查通过，尚未检查写权限", index_absent: "尚无 Agent Dock 索引（NoSuchKey），尚未检查写权限", failed: "检查失败", cancelled: "检查已取消", interrupted: "上次检查中断，请重新检查" })[target.lastS3Probe.status]}</p><p className="text-xs text-muted-foreground">{new Date(target.lastS3Probe.checkedAt).toLocaleString()}{target.lastS3Probe.durationMs !== null ? ` · ${target.lastS3Probe.durationMs} ms` : ""}{target.lastS3Probe.responseStatus !== null ? ` · HTTP ${target.lastS3Probe.responseStatus}` : ""}</p>{target.lastS3Probe.indexRevision !== null && <p className="text-xs text-muted-foreground">索引版本 {target.lastS3Probe.indexRevision}</p>}{target.lastS3Probe.errorCode && <p className="break-all text-xs text-muted-foreground">错误：{target.lastS3Probe.errorCode}</p>}</> : target.lastProbe ? <><p>{({ available: "WebDAV 目录可读取，尚未检查写权限", failed: "检查失败", cancelled: "检查已取消", interrupted: "上次检查中断，请重新检查" })[target.lastProbe.status]}</p><p className="text-xs text-muted-foreground">{new Date(target.lastProbe.checkedAt).toLocaleString()}{target.lastProbe.durationMs !== null ? ` · ${target.lastProbe.durationMs} ms` : ""}</p></> : "尚未检查"}</dd><dt className="text-muted-foreground">认证</dt><dd className="break-all">{target.config.kind === "webdav" ? target.config.auth === "none" ? "无需认证" : target.config.auth === "basic" ? `Basic · ${target.config.username}` : "Bearer Token" : `Access key · ${target.config.accessKeyId}`}</dd><dt className="text-muted-foreground">凭据引用</dt><dd>{target.configuredSlotList.length ? `已登记 ${target.configuredSlotList.length} 个槽位` : "尚未设置"}</dd>{target.config.kind === "s3" && <><dt className="text-muted-foreground">存储位置</dt><dd className="break-all">{target.config.bucket}/{target.config.prefix}</dd></>}</dl><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={busy || target.pending || !connected} onClick={(event) => { probeTriggerRef.current = event.currentTarget; setProbeDraft({ target, request: { operationId: crypto.randomUUID(), targetId: target.targetId, expectedRevision: target.revision, confirm: true } }); }}>{target.config.kind === "s3" ? "检查索引" : "检查连接"}</Button><Button variant="outline" disabled={busy || target.pending} onClick={() => onLeave(() => setEditing(target))}>编辑</Button><Button variant="outline" disabled={busy} onClick={() => onLeave(() => setCredentialTarget(target))}><KeyRound size={16} aria-hidden="true" />凭据</Button><Button variant="outline" disabled={busy || target.pending} onClick={() => setDeleting({ target, request: { operationId: crypto.randomUUID(), targetId: target.targetId, expectedRevision: target.revision, confirm: true } })}>删除</Button></div></CardContent></Card>)}</div>}
    {editing && <SyncTargetForm target={editing === "new" ? undefined : editing} busy={busy} onBusyChange={onBusyChange} onDirty={onDirty} onClose={() => onLeave(() => setEditing(undefined))} onSaved={(saved) => { setTargetList((old) => [...(old ?? []).filter((item) => item.targetId !== saved.targetId), saved].sort((a,b) => a.name.localeCompare(b.name))); setEditing(undefined); onDirty(false); onNotice("同步目标已保存；尚未连接远端。"); }} />}
    {credentialTarget && <SyncCredentialEditor target={credentialTarget} busy={busy} onBusyChange={onBusyChange} onDirty={onDirty} onClose={() => onLeave(() => setCredentialTarget(undefined))} onSaved={(savedList) => { setTargetList(savedList); const saved = savedList.find((item) => item.targetId === credentialTarget.targetId); if (saved) setCredentialTarget(saved); }} />}
    <DialogPrimitiveRoot open={Boolean(deleting)} onOpenChange={(open) => { if (!open && !busy) { setDeleting(undefined); setDeleteNotice(""); } }}><DialogContent showCloseButton={!busy}><DialogHeader><DialogTitle>删除同步目标</DialogTitle><DialogDescription>确认删除「{deleting?.target.name}」及本机密钥链凭据？远端文件不受影响。</DialogDescription></DialogHeader>{deleteNotice && <Alert variant="destructive"><AlertTitle>同步目标删除失败</AlertTitle><AlertDescription className="break-words">{deleteNotice}</AlertDescription></Alert>}<DialogFooter><Button variant="outline" disabled={busy} onClick={() => { setDeleting(undefined); setDeleteNotice(""); }}>取消</Button><Button variant="destructive" disabled={busy} onClick={() => void remove()}>确认删除</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
    <DialogPrimitiveRoot open={Boolean(probeDraft)} onOpenChange={(open) => { if (!open && !busy) setProbeDraft(undefined); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); if (busy) probePanelRef.current?.focus(); else probeTriggerRef.current?.focus(); }}><DialogHeader><DialogTitle>{probeDraft?.target.config.kind === "s3" ? "检查 S3 索引" : "检查 WebDAV 连接"}</DialogTitle><DialogDescription>将使用「{probeDraft?.target.name}」的本机凭据{probeDraft?.target.config.kind === "s3" ? "读取固定前缀下的 agent-dock.index.json 并检查完整性；明确的 NoSuchKey 仅表示尚无索引。" : "读取该目录属性。"}本次不改动远端文件，不检查写权限。</DialogDescription></DialogHeader><p className="break-all text-sm text-muted-foreground">{probeDraft?.target.config.endpointUrl}</p><DialogFooter><Button variant="outline" disabled={busy} onClick={() => setProbeDraft(undefined)}>取消</Button><Button disabled={busy} onClick={() => void checkConnection()}>确认检查</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
