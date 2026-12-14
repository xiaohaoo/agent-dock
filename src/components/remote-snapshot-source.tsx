import { useEffect, useRef, useState } from "react";
import { CloudDownload, RefreshCw } from "lucide-react";
import { api, errorMessage } from "../api";
import type { SyncTargetView, RemoteSnapshotReview, RemoteImportSource } from "../api";
import { formatUTC } from "../lib/time";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Progress } from "./ui/progress";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function RemoteSnapshotSource({ connected, busy, blocked, onBusyChange, onArchive, onDraftChange }: {
  connected: boolean; busy: boolean; blocked: boolean; onBusyChange: (value: boolean) => void; onArchive: (file: File, source: RemoteImportSource) => void; onDraftChange: (value: boolean) => void;
}) {
  const [targetList, setTargetList] = useState<SyncTargetView[]>([]);
  const [targetID, setTargetID] = useState("");
  const [review, setReview] = useState<RemoteSnapshotReview>();
  const [confirmed, setConfirmed] = useState(false);
  const [expired, setExpired] = useState(false);
 const [stage, setStage] = useState<"idle" | "loading" | "reviewing" | "downloading">("idle");
 const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const [progress, setProgress] = useState<number>();
  const mountedRef = useRef(true);
  const activeRef = useRef<{ id: string; cancelled: boolean } | undefined>(undefined);
  const target = targetList.find((item) => item.targetId === targetID);
 const unavailable = !connected || busy || blocked || stage !== "idle";
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; const active = activeRef.current; if (active) { active.cancelled = true; void api.cancelOperation(active.id).catch(() => {}); onBusyChange(false); } };
  }, []);
  useEffect(() => { onDraftChange(Boolean(review?.head) || stage === "reviewing" || stage === "downloading"); }, [review, stage, onDraftChange]);
  useEffect(() => {
    setExpired(false);
    if (!review) return;
    const timer = setTimeout(() => { setExpired(true); setConfirmed(false); }, Math.max(0, review.expiresAt - Date.now()));
    return () => clearTimeout(timer);
  }, [review]);
  useEffect(() => {
    if (stage !== "reviewing" && stage !== "downloading") return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try { const id = activeRef.current?.id; if (id) { const status = await api.operationStatus(id); if (active) setProgress(status.progressCurrent); } } catch { /* 操作尚未登记或状态暂不可读时保留不确定进度。 */ }
      if (active) timer = setTimeout(() => void poll(), 1000);
    };
    timer = setTimeout(() => void poll(), 200);
    return () => { active = false; clearTimeout(timer); };
  }, [stage]);

  const load = async () => {
    if (!connected || busy || activeRef.current) return;
    setStage("loading"); showNotice(""); setReview(undefined); setConfirmed(false);
    try { const list = await api.syncTargets(); if (mountedRef.current) { setTargetList(list); setTargetID(""); } }
    catch (error) { if (mountedRef.current) showNotice(errorMessage(error), true); }
    finally { if (mountedRef.current) setStage("idle"); }
  };

  const run = async (download: boolean) => {
    if (unavailable || !target || target.pending || activeRef.current || download && (!review?.head || !confirmed || expired)) return;
    const active = { id: crypto.randomUUID(), cancelled: false };
    activeRef.current = active; setStage(download ? "downloading" : "reviewing"); showNotice(""); setProgress(undefined); setIsCancelling(false); onBusyChange(true);
    if (!download) { setReview(undefined); setConfirmed(false); }
    let byteArray: Uint8Array<ArrayBuffer> | undefined;
    try {
      const source = { operationId: active.id, targetId: target.targetId, expectedRevision: target.revision, confirm: true };
      if (download && review?.head) {
        const download = { source, reviewOperationId: review.operationId, expectedHeadSha256: review.headSha256 };
        byteArray = new Uint8Array(await (target.config.kind === "s3" ? api.downloadS3Snapshot : api.downloadWebdavSnapshot)(download));
        if (!mountedRef.current || active.cancelled) return;
        if (byteArray.byteLength !== review.head.index.archive_size || byteArray.byteLength === 0 || byteArray.byteLength > 64 * 1024 * 1024) throw new Error("远端归档返回大小无效，请重新审查。");
        onArchive(new File([byteArray], `${target.config.kind}-${review.head.index.snapshot_id}.adsn.zip`, { type: "application/zip" }), {
          protocol: target.config.kind, download, snapshotId: review.head.index.snapshot_id, manifestSha256: review.head.index.manifest_sha256,
        });
        setReview(undefined); setConfirmed(false); showNotice("归档已核验，正在进入导入预览；完成选择和授权后才会修改本机配置。");
      } else {
        const saved = await (target.config.kind === "s3" ? api.reviewS3Snapshot : api.reviewWebdavSnapshot)(source);
        if (!mountedRef.current || active.cancelled) return;
        setReview(saved); showNotice(saved.head ? "已读取远端版本，请核对后确认下载。" : "该目标尚无快照。请先到“快照上传”页面确认上传本机快照，再读取并同步。");
      }
    } catch (error) { if (mountedRef.current) { showNotice(errorMessage(error), true); setReview(undefined); setConfirmed(false); } }
    finally {
      byteArray?.fill(0); activeRef.current = undefined;
      if (mountedRef.current) { if (active.cancelled) { showNotice("读取已结束，返回内容已丢弃。"); setReview(undefined); setConfirmed(false); } setStage("idle"); setIsCancelling(false); onBusyChange(false); }
    }
  };
  const cancel = async () => {
    const active = activeRef.current;
    if (!active || active.cancelled) return;
    active.cancelled = true; setIsCancelling(true);
    try { await api.cancelOperation(active.id); if (mountedRef.current) showNotice("已请求取消，等待读取结束。"); }
    catch (error) { if (mountedRef.current) showNotice(`取消状态尚未确认，返回内容将丢弃：${errorMessage(error)}`, true); }
  };

  return <Card>
    <CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>从云端获取快照</CardTitle><Badge variant="outline">读取远端</Badge></div><CardDescription>读取已登记 WebDAV 或 S3 目标的最新快照，再进入下方的选择与导入流程。</CardDescription></CardHeader>
    <CardContent className="space-y-4">
      <div className="flex flex-wrap items-center gap-3">
        <Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => void load()}><RefreshCw aria-hidden="true" className="size-4" />{stage === "loading" ? "正在读取目标…" : "加载同步目标"}</Button>
        <Select value={targetID} onValueChange={(value) => { setTargetID(value ?? ""); setReview(undefined); setConfirmed(false); showNotice(""); }} disabled={unavailable || !targetList.length}>
          <SelectTrigger className="min-h-11 w-full min-w-0 sm:w-72" aria-label="云端来源目标"><SelectValue placeholder="选择 WebDAV 或 S3" /></SelectTrigger>
          <SelectContent>{targetList.map((item) => <SelectItem key={item.targetId} value={item.targetId} disabled={item.pending}>{item.name} · {item.config.kind === "s3" ? "S3" : "WebDAV"}{item.pending ? "（需先恢复）" : ""}</SelectItem>)}</SelectContent>
        </Select>
        <Button className="min-h-11" disabled={unavailable || !target || target.pending} onClick={() => void run(false)}>读取远端版本</Button>
      </div>
      {target && <div className="min-w-0 space-y-1 rounded-lg border bg-muted/30 p-3 text-sm"><p className="break-all font-medium">{target.name} · {target.config.kind === "s3" ? "S3" : "WebDAV"}</p><p className="break-all text-muted-foreground">{target.config.endpointUrl}</p>{target.config.kind === "s3" && <p className="break-all text-muted-foreground">{target.config.bucket}/{target.config.prefix}</p>}</div>}
      {!connected && <p className="text-sm">请连接 Tauri 桌面程序后读取。</p>}
      {blocked && <p className="text-sm">请先加载并处理已有导入恢复任务。</p>}
      {stage === "idle" && !targetList.length && connected && <p className="text-sm">加载目标后可选择来源。可在同步设置中登记 WebDAV 或 S3 地址和凭据。</p>}
      {review?.head && <div className="space-y-3 rounded-lg border p-4">
        <dl className="grid min-w-0 gap-3 text-sm sm:grid-cols-2"><div><dt className="text-muted-foreground">远端版本</dt><dd>{review.head.index.revision}</dd></div><div><dt className="text-muted-foreground">归档大小</dt><dd>{(review.head.index.archive_size / 1024).toFixed(1)} KiB</dd></div><div className="min-w-0 sm:col-span-2"><dt className="text-muted-foreground">快照 ID</dt><dd className="break-all font-mono">{review.head.index.snapshot_id}</dd></div><div><dt className="text-muted-foreground">远端发布时间</dt><dd>{formatUTC(review.head.index.published_at)}</dd></div><div><dt className="text-muted-foreground">审查有效期至</dt><dd>{formatUTC(review.expiresAt)}</dd></div></dl>
        <label className="flex min-h-11 items-center gap-3 text-sm"><Checkbox checked={confirmed} disabled={unavailable || expired} onCheckedChange={(checked) => setConfirmed(checked === true)} />确认下载此版本并进入导入预览</label>
        <Button className="min-h-11" disabled={unavailable || !confirmed || expired} onClick={() => void run(true)}><CloudDownload aria-hidden="true" className="size-4" />下载并预览</Button>
        {expired && <Alert variant="destructive"><AlertTitle>审查已过期</AlertTitle><AlertDescription>请重新读取远端版本。</AlertDescription></Alert>}
      </div>}
      {(stage === "reviewing" || stage === "downloading") && <div className="space-y-3" role="status"><p className="text-sm">{stage === "reviewing" ? "正在读取远端索引…" : "正在下载并校验归档与内容…"}</p><Progress aria-label="云端读取进度" value={progress == null ? undefined : Math.min(100, progress / 4 * 100)} /><Button variant="outline" className="min-h-11" disabled={isCancelling} onClick={() => void cancel()}>{isCancelling ? "等待取消完成…" : "取消读取"}</Button></div>}
      {notice && <Alert role={noticeIsError ? "alert" : "status"} aria-live="polite" variant={noticeIsError ? "destructive" : "default"}><AlertTitle>{noticeIsError ? "远端快照读取未完成" : "远端快照读取反馈"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    </CardContent>
  </Card>;
}
