import { useEffect, useRef, useState } from "react";
import { Download, FileCheck2 } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, PortableExportReview } from "../api";
import { formatUTC } from "../lib/time";
import { downloadBlob } from "../lib/download";
import { Button } from "./ui/button";
import { Badge } from "./ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Progress } from "./ui/progress";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

export function PortableExportPage({ connected, busy, onBusyChange }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void }) {
  const [review, setReview] = useState<PortableExportReview>();
  const [confirmed, setConfirmed] = useState(false);
  const [isExpired, setIsExpired] = useState(false);
  const [stage, setStage] = useState<"idle" | "reviewing" | "exporting">("idle");
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [statusNotice, setStatusNotice] = useState("");
  const [status, setStatus] = useState<OperationStatusResponse>();
  const [isCancelling, setIsCancelling] = useState(false);
  const mountedRef = useRef(true);
  const activeRef = useRef<{ operationID: string; cancelled: boolean } | undefined>(undefined);
  const noticeIsErrorRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      const active = activeRef.current;
      if (active) { active.cancelled = true; void api.cancelOperation(active.operationID).catch(() => {}); }
    };
  }, []);
  useEffect(() => {
    setIsExpired(false);
    if (!review) return;
    const timer = setTimeout(() => { setIsExpired(true); setConfirmed(false); }, Math.max(0, review.expiresAt - Date.now()));
    return () => clearTimeout(timer);
  }, [review]);
  useEffect(() => {
    if (stage === "idle" || !activeRef.current) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const operationID = activeRef.current.operationID;
    const poll = async () => {
      try {
        const next = await api.operationStatus(operationID);
        if (!active) return;
        setStatus(next); setStatusNotice("");
        if (["completed", "failed", "cancelled"].includes(next.status)) return;
      } catch (error) { if (active) setStatusNotice(`状态暂不可用：${errorMessage(error)}`); }
      if (active) timer = setTimeout(() => void poll(), 1000);
    };
    timer = setTimeout(() => void poll(), 200);
    return () => { active = false; clearTimeout(timer); };
  }, [stage]);

  const run = async (isDownload: boolean) => {
    if (!connected || busy || activeRef.current || isDownload && (!review || !confirmed || isExpired)) return;
    const active = { operationID: crypto.randomUUID(), cancelled: false };
    activeRef.current = active;
    setStage(isDownload ? "exporting" : "reviewing"); setNotice(""); noticeIsErrorRef.current = false; setNoticeIsError(false); setStatusNotice(""); setStatus(undefined); setIsCancelling(false);
    if (!isDownload) { setReview(undefined); setConfirmed(false); }
    onBusyChange(true);
    let byteArray: Uint8Array<ArrayBuffer> | undefined;
    try {
      if (isDownload && review) {
        const archive = await api.downloadPortableExport({ operationId: active.operationID, reviewOperationId: review.operationId, expectedContentSha256: review.contentSha256, confirm: true, confirmNoEmbeddedCredentials: true });
        byteArray = new Uint8Array(archive);
        if (!mountedRef.current || active.cancelled) return;
        if (byteArray.length === 0 || byteArray.length > 64 * 1024 * 1024) throw new Error("导出归档大小无效，请重新生成清单。");
        downloadBlob(
          new Blob([byteArray], { type: "application/zip" }),
          `agent-dock-portable-${new Date().toISOString().slice(0, 10)}.adsn.zip`,
          30_000,
        );
        setConfirmed(false); noticeIsErrorRef.current = false; setNoticeIsError(false); setNotice("完整归档已交给浏览器下载，请核对下载文件。可在快照预览页重新校验。");
      } else {
        const next = await api.reviewPortableExport(active.operationID);
        if (!mountedRef.current || active.cancelled) return;
        setReview(next); noticeIsErrorRef.current = false; setNoticeIsError(false); setNotice("内容检查已完成，请核对下方清单并确认自由内容。");
      }
    } catch (error) {
      if (mountedRef.current) { noticeIsErrorRef.current = true; setNoticeIsError(true); setNotice(errorMessage(error)); if (isDownload) { setReview(undefined); setConfirmed(false); } }
    } finally {
      byteArray?.fill(0);
      activeRef.current = undefined;
      if (mountedRef.current) {
        if (active.cancelled && !noticeIsErrorRef.current) { setConfirmed(false); noticeIsErrorRef.current = false; setNoticeIsError(false); setNotice("操作已结束，返回内容已丢弃，没有启动下载。"); }
        setStage("idle"); setIsCancelling(false); setStatusNotice(""); onBusyChange(false);
      }
    }
  };
  const cancel = async () => {
    const active = activeRef.current;
    if (!active || active.cancelled) return;
    active.cancelled = true; setIsCancelling(true);
    if (status && !status.cancellable) return;
    try { await api.cancelOperation(active.operationID); }
    catch (error) { if (mountedRef.current && activeRef.current === active) { noticeIsErrorRef.current = true; setNoticeIsError(true); setNotice(`取消尚未确认：${errorMessage(error)}。返回内容将被丢弃。`); } }
  };

  return <div className="space-y-6">
    <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>导出完整快照</CardTitle><Badge variant="outline">包含资源正文</Badge></div><CardDescription>生成包含 Provider、工具绑定、MCP、Prompt、Skills 文件、项目、价格和路由策略的可移植归档。</CardDescription></CardHeader>
      <CardContent className="space-y-4"><div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={!connected || busy} onClick={() => void run(false)}><FileCheck2 className="size-4" aria-hidden="true" />{review ? "重新生成导出清单" : "生成导出清单"}</Button>{stage !== "idle" && <Button variant="outline" className="min-h-11" disabled={isCancelling} onClick={() => void cancel()}>{isCancelling ? "正在取消…" : "取消"}</Button>}</div>
        <p className="text-sm leading-6 text-muted-foreground">系统密钥链凭据、设备绝对路径和运行状态不进入归档。内容检查会拒绝命中的认证材料；自由正文仍需自行核对，检查不能识别任意编码或未登记的秘密。</p>
        {!connected && <p role="status" className="text-sm">请通过 Tauri 桌面程序连接本地数据库。</p>}
        {stage !== "idle" && <div role="status" className="space-y-2"><p className="text-sm">{isCancelling ? "正在等待任务结束并丢弃结果…" : stage === "reviewing" ? "正在采集资源并检查内容…" : "正在重新核对内容并生成归档…"}</p><Progress aria-label="完整导出进度" value={status?.progressCurrent == null ? undefined : Math.min(100, status.progressCurrent / 3 * 100)} /></div>}
        {statusNotice && <Alert variant="destructive" role="alert"><AlertTitle>导出状态暂不可用</AlertTitle><AlertDescription className="break-words">{statusNotice}</AlertDescription></Alert>}{notice && <Alert variant={noticeIsError ? "destructive" : "default"} role={noticeIsError ? "alert" : "status"}><AlertTitle>{noticeIsError ? "完整快照导出未完成" : "完整快照导出状态"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      </CardContent></Card>
    {review && <Card><CardHeader><CardTitle>导出清单</CardTitle><CardDescription>下载前会重新采集并检查，内容变化时要求重新确认。</CardDescription></CardHeader><CardContent className="space-y-5">
      <dl className="grid grid-cols-2 gap-4 sm:grid-cols-3"><div><dt className="text-sm text-muted-foreground">对象</dt><dd className="mt-1 text-2xl font-semibold tabular-nums">{review.objectCount}</dd></div><div><dt className="text-sm text-muted-foreground">资源文件</dt><dd className="mt-1 text-2xl font-semibold tabular-nums">{review.resourceCount}</dd></div><div><dt className="text-sm text-muted-foreground">资源正文</dt><dd className="mt-1 text-lg font-semibold tabular-nums">{(review.resourceBytes / 1024 / 1024).toFixed(2)} MiB</dd></div></dl>
      <p className="break-all text-xs leading-6 text-muted-foreground">内容摘要：{review.contentSha256}<br />检查时间：{formatUTC(review.createdAt)} · 到期：{formatUTC(review.expiresAt)}</p>
      {isExpired && <Alert variant="destructive"><AlertTitle>导出清单已过期</AlertTitle><AlertDescription>请重新生成清单后再确认下载。</AlertDescription></Alert>}
      <label className="flex min-h-11 cursor-pointer items-start gap-3 rounded-md border p-4"><Checkbox className="mt-1" checked={confirmed} disabled={busy || isExpired} onCheckedChange={(value) => setConfirmed(value === true)} /><span className="text-sm leading-6">我已检查 Prompt、MCP 参数和 Skills 自由内容，确认没有嵌入 API Key、Token、认证 Header 或其他秘密，同意将这些内容导出到文件。</span></label>
      <Button className="min-h-11" disabled={!connected || busy || !confirmed || isExpired} onClick={() => void run(true)}><Download className="size-4" aria-hidden="true" />确认并下载完整快照</Button>
    </CardContent></Card>}
  </div>;
}
