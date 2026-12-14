import { useEffect, useRef, useState } from "react";
import type { ChangeEvent } from "react";
import { FileSearch, Upload } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, PortableObjectKind, PortableObjectState, PortablePreviewItem, PortablePreviewPage as PreviewPage, ReassociationReason } from "../api";
import { formatUTC } from "../lib/time";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogPrimitiveRoot, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "./ui/dialog";
import { Progress } from "./ui/progress";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

const kindOptionList: Array<{ value: PortableObjectKind; label: string }> = [
  { value: "provider", label: "Provider" }, { value: "tool_binding", label: "工具配置" },
  { value: "tool_provider_binding", label: "工具与 Provider" }, { value: "mcp", label: "MCP" },
  { value: "prompt", label: "Prompt" }, { value: "skill_repo", label: "Skill 仓库" },
  { value: "skill", label: "Skill" }, { value: "project", label: "项目" },
  { value: "pricing", label: "模型价格" }, { value: "routing", label: "路由策略" },
];
const stateOptionList: Array<{ value: PortableObjectState; label: string }> = [
  { value: "added", label: "新增" }, { value: "identical", label: "相同" },
  { value: "conflict", label: "内容冲突" }, { value: "identity_collision", label: "身份冲突" },
];
const reasonLabelMap: Record<ReassociationReason, string> = {
  missing_local: "本机缺少对应认证配置，需要重新关联凭据", connection_changed: "连接身份不同，需要重新关联凭据",
  missing_slot: "本机缺少此凭据槽位，需要重新关联", pending: "本机凭据操作尚待恢复",
  reference_unverified: "本机已有凭据引用，仍需核实可用性并确认关联",
  project_directory: "需要确认此项目对应的本机目录", native_tool_configuration: "需要确认本机工具目录，原生配置尚未应用",
};

export function PortablePreviewPage({ connected, busy, onBusyChange }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void }) {
  const [page, setPage] = useState<PreviewPage>();
  const [fileName, setFileName] = useState("");
  const [stage, setStage] = useState<"idle" | "reading" | "checking" | "ready" | "failed" | "cancelled">("idle");
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [statusNotice, setStatusNotice] = useState("");
  const [taskStatus, setTaskStatus] = useState<OperationStatusResponse>();
  const [isCancelling, setIsCancelling] = useState(false);
  const [isExpired, setIsExpired] = useState(false);
  const [kind, setKind] = useState<PortableObjectKind>();
  const [state, setState] = useState<PortableObjectState>();
  const [detail, setDetail] = useState<PortablePreviewItem>();
  const inputRef = useRef<HTMLInputElement>(null);
  const detailFocusRef = useRef<HTMLButtonElement>(null);
  const activeRef = useRef<{ operationID: string; started: boolean; cancelled: boolean; completed: boolean } | undefined>(undefined);
  const mountedRef = useRef(true);
  const workingRef = useRef(false);
  const isRunning = stage === "reading" || stage === "checking";

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      const active = activeRef.current;
      if (!active) return;
      active.cancelled = true;
      // 只读任务离页后尽力取消；成功返回的迟到结果仍会清理，缓存另有固定到期时间。
      if (active.completed) void api.forgetPortablePreview(active.operationID).catch(() => {});
      else if (active.started) void api.cancelOperation(active.operationID).catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (stage !== "checking" || !activeRef.current) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const operationID = activeRef.current.operationID;
    const poll = async () => {
      try {
        const status = await api.operationStatus(operationID);
        if (!active) return;
        setTaskStatus(status); setStatusNotice("");
        if (["completed", "cancelled", "failed"].includes(status.status)) return;
      } catch (error) {
        if (active) setStatusNotice(`状态暂不可用：${errorMessage(error)}`);
      }
      if (active) timer = setTimeout(() => void poll(), 1000);
    };
    timer = setTimeout(() => void poll(), 200);
    return () => { active = false; clearTimeout(timer); };
  }, [stage]);

  useEffect(() => {
    setIsExpired(false);
    if (!page) return;
    const timer = setTimeout(() => setIsExpired(true), Math.max(0, page.expiresAt - Date.now()));
    return () => clearTimeout(timer);
  }, [page?.expiresAt]);

  const selectFile = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = "";
    if (!file || !connected || busy || workingRef.current) return;
    if (file.size > 64 * 1024 * 1024) { setNoticeIsError(true); setNotice("完整快照不能超过 64 MiB。"); return; }
    const active = { operationID: crypto.randomUUID(), started: false, cancelled: false, completed: false };
    let byteArray: Uint8Array<ArrayBuffer> | undefined;
    workingRef.current = true;
    activeRef.current = active;
    onBusyChange(true); setNotice(""); setNoticeIsError(false); setStatusNotice(""); setTaskStatus(undefined); setStage("reading");
    try {
      if (page) await api.forgetPortablePreview(page.operationId);
      if (!mountedRef.current || active.cancelled) throw new Error("快照读取已取消。");
      setPage(undefined); setDetail(undefined); setKind(undefined); setState(undefined);
      setFileName(file.name); setStage("reading");
      byteArray = new Uint8Array(await file.arrayBuffer());
      const digest = await crypto.subtle.digest("SHA-256", byteArray);
      if (active.cancelled) throw new Error("快照读取已取消。");
      const hash = Array.from(new Uint8Array(digest), (value) => value.toString(16).padStart(2, "0")).join("");
      active.started = true; setStage("checking");
      const saved = await api.previewPortableSnapshot(active.operationID, byteArray, hash);
      active.completed = true;
      if (!mountedRef.current || active.cancelled) {
        await api.forgetPortablePreview(saved.operationId);
        if (mountedRef.current) { setStage("cancelled"); setNoticeIsError(false); setNotice("校验已结束，预览结果已清除。"); }
        return;
      }
      setPage(saved); setStage("ready"); setNoticeIsError(false); setNotice("归档和本机配置已完成校验。结果仅用于预览。");
    } catch (error) {
      if (mountedRef.current) {
        const wasCancelled = active.cancelled || typeof error === "object" && error !== null && "code" in error && error.code === "cancelled";
        setStage(wasCancelled ? "cancelled" : "failed"); setNoticeIsError(!wasCancelled); setNotice(errorMessage(error));
      }
    } finally {
      active.completed = true;
      workingRef.current = false;
      byteArray?.fill(0);
      if (mountedRef.current) { setIsCancelling(false); setStatusNotice(""); onBusyChange(false); }
    }
  };

  const cancel = async () => {
    const active = activeRef.current;
    if (!active || active.completed || active.cancelled) return;
    active.cancelled = true;
    setIsCancelling(true);
    try {
      const status = active.started ? await api.cancelOperation(active.operationID) : undefined;
      if (!mountedRef.current || active.completed) return;
      if (status) setTaskStatus(status);
      setNoticeIsError(false); setNotice("正在等待当前校验结束，完成后清除预览结果。");
    } catch (error) {
      if (mountedRef.current && !active.completed) { setNoticeIsError(true); setNotice(`取消尚未确认：${errorMessage(error)}。校验结束后将清除预览结果。`); }
    }
  };

  const loadPage = async (nextKind: PortableObjectKind | undefined, nextState: PortableObjectState | undefined, append = false) => {
    if (!page || busy || workingRef.current || isExpired) return;
    workingRef.current = true;
    onBusyChange(true); setNotice(""); setNoticeIsError(false);
    try {
      const saved = await api.portablePreviewPage({ operationId: page.operationId, cursor: append ? page.nextCursor : null, limit: 50, kind: nextKind ?? null, state: nextState ?? null });
      if (!mountedRef.current) return;
      if (saved.previewSha256 !== page.previewSha256) throw new Error("预览摘要已变化，请重新选择快照。");
      setPage({ ...saved, items: append ? [...page.items, ...saved.items] : saved.items });
      setKind(nextKind); setState(nextState); setDetail(undefined);
    } catch (error) { if (mountedRef.current) { setNoticeIsError(true); setNotice(errorMessage(error)); } }
    finally { workingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };

  const clear = async () => {
    if (!page || busy || workingRef.current) return;
    workingRef.current = true;
    onBusyChange(true);
    try {
      await api.forgetPortablePreview(page.operationId);
      if (!mountedRef.current) return;
      setPage(undefined); setFileName(""); setStage("idle"); setNotice(""); setNoticeIsError(false); setTaskStatus(undefined); setDetail(undefined); activeRef.current = undefined;
    } catch (error) { if (mountedRef.current) { setNoticeIsError(true); setNotice(errorMessage(error)); } }
    finally { workingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };

  return <div className="space-y-6">
    <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>完整快照预览</CardTitle><Badge variant="outline">只读</Badge></div><CardDescription>选择包含资源文件的完整云快照，查看与本机配置的差异，以及凭据和目录的关联要求。</CardDescription></CardHeader>
      <CardContent className="space-y-4"><div className="flex flex-wrap gap-2"><Button disabled={!connected || busy} className="min-h-11" onClick={() => inputRef.current?.click()}><Upload className="size-4" aria-hidden="true" />{page ? "选择其他快照" : "选择完整快照"}</Button>{page && <Button variant="outline" className="min-h-11" disabled={busy} onClick={() => void clear()}>清除预览</Button>}{isRunning && <Button variant="outline" className="min-h-11" disabled={isCancelling || Boolean(taskStatus && !taskStatus.cancellable)} onClick={() => void cancel()}>{isCancelling ? "正在取消…" : "取消校验"}</Button>}</div>
        <input ref={inputRef} type="file" accept=".zip,.adsn,application/zip" aria-label="选择完整快照文件" tabIndex={-1} disabled={!connected || busy} className="sr-only" onChange={(event) => void selectFile(event)} />
        <p className="text-sm leading-6 text-muted-foreground">支持包含 Skills 正文的完整快照，最大 64 MiB。基础配置快照请在设置中导入；需要应用完整快照时，请使用侧栏的“完整导入”。</p>
        {fileName && <p className="break-all text-sm">已选择：{fileName}</p>}
        {!connected && <p role="status" className="text-sm text-muted-foreground">请使用 Tauri 桌面程序连接本地数据库后预览。</p>}
        {isRunning && <div className="space-y-2" role="status" aria-live="polite"><p className="text-sm">{stage === "reading" ? "正在读取文件并计算摘要…" : taskStatus?.cancelRequested ? "取消请求已登记…" : taskStatus?.progressCurrent === 2 ? "正在比较对象与关联要求…" : taskStatus?.progressCurrent === 1 ? "正在核对本机配置和资源…" : "正在校验归档、引用和资源哈希…"}</p><Progress aria-label="快照校验进度" value={taskStatus?.progressCurrent == null ? undefined : Math.min(100, taskStatus.progressCurrent / 3 * 100)} /></div>}
        {statusNotice && <Alert variant="destructive" role="alert"><AlertTitle>预览状态暂不可用</AlertTitle><AlertDescription className="break-words">{statusNotice}</AlertDescription></Alert>}
        {notice && <Alert variant={noticeIsError ? "destructive" : "default"} role={noticeIsError ? "alert" : "status"}><AlertTitle>{noticeIsError ? "快照预览未完成" : "快照预览状态"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
      </CardContent></Card>
    {page ? <>
      <dl className="grid grid-cols-2 gap-3 lg:grid-cols-4" aria-label="快照差异统计">{stateOptionList.map((option) => <Card key={option.value} size="sm"><CardContent><dt className="text-sm text-muted-foreground">{option.label}</dt><dd className="mt-2 text-2xl font-semibold tabular-nums">{option.value === "identity_collision" ? page.counts.identityCollision : page.counts[option.value]}</dd></CardContent></Card>)}</dl>
      <Card><CardHeader><CardTitle>对象差异</CardTitle><CardDescription>共 {page.counts.total} 个对象，{page.counts.reassociation} 项关联要求。同名但身份不同的对象需要单独处理。</CardDescription></CardHeader><CardContent className="space-y-4">
        <div className="flex flex-col gap-3 sm:flex-row"><Select value={kind ?? "all"} disabled={busy || isExpired} onValueChange={(value) => void loadPage(kindOptionList.find((option) => option.value === value)?.value, state)}><SelectTrigger className="min-h-11 w-full sm:w-52" aria-label="筛选对象类型"><SelectValue placeholder="全部类型" /></SelectTrigger><SelectContent><SelectItem value="all">全部类型</SelectItem>{kindOptionList.map((option) => <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>)}</SelectContent></Select>
          <Select value={state ?? "all"} disabled={busy || isExpired} onValueChange={(value) => void loadPage(kind, stateOptionList.find((option) => option.value === value)?.value)}><SelectTrigger className="min-h-11 w-full sm:w-52" aria-label="筛选差异状态"><SelectValue placeholder="全部状态" /></SelectTrigger><SelectContent><SelectItem value="all">全部状态</SelectItem>{stateOptionList.map((option) => <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>)}</SelectContent></Select></div>
        {isExpired && <Alert variant="destructive"><AlertTitle>快照预览已过期</AlertTitle><AlertDescription>请重新选择快照并核对本机最新状态。</AlertDescription></Alert>}
        <div className="space-y-3" role="list" aria-label="快照对象列表" aria-busy={busy}>{page.items.map((item) => <div key={`${item.kind}:${item.identity}`} role="listitem" className="flex flex-wrap items-start justify-between gap-3 rounded-lg border p-4"><div className="min-w-0 flex-1"><div className="flex flex-wrap items-center gap-2"><p className="break-all font-medium">{item.label}</p><Badge variant="outline">{kindOptionList.find((option) => option.value === item.kind)?.label}</Badge><Badge variant={item.state === "identity_collision" || item.state === "conflict" ? "outline" : "secondary"}>{stateOptionList.find((option) => option.value === item.state)?.label}</Badge></div><p className="mt-2 break-all text-xs text-muted-foreground">{item.identity}</p>{item.reassociationList.length > 0 && <p className="mt-2 text-sm text-muted-foreground">{item.reassociationList.length} 项关联要求</p>}</div><Button variant="outline" className="min-h-11 shrink-0" aria-label={`查看 ${item.label} 的差异详情`} onClick={(event) => { detailFocusRef.current = event.currentTarget; setDetail(item); }}>查看详情</Button></div>)}</div>
        {page.items.length === 0 && <p className="rounded-lg border border-dashed p-6 text-center text-sm text-muted-foreground">当前筛选下没有对象。</p>}
        {page.hasMore && <Button variant="outline" className="min-h-11" disabled={busy || isExpired} onClick={() => void loadPage(kind, state, true)}>加载更多对象</Button>}
        <p className="break-words text-xs leading-6 text-muted-foreground">校验时间：{formatUTC(page.createdAt)} · 到期：{formatUTC(page.expiresAt)}。结果基于校验时的本机配置，后续导入需要重新核对。</p>
      </CardContent></Card>
    </> : !isRunning && <div className="rounded-xl border border-dashed p-8 text-center"><FileSearch className="mx-auto mb-3 size-8 text-muted-foreground" aria-hidden="true" /><p className="font-medium">先选择一份完整快照</p><p className="mt-2 text-sm leading-6 text-muted-foreground">校验成功后，将显示对象差异和需要重新关联的配置。</p></div>}
    <DialogPrimitiveRoot open={Boolean(detail)} onOpenChange={(open) => { if (!open) setDetail(undefined); }}><DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-2xl" onCloseAutoFocus={(event) => { event.preventDefault(); detailFocusRef.current?.focus(); }}><DialogHeader><DialogTitle>{detail?.label}</DialogTitle><DialogDescription>查看对象身份、版本与关联要求，当前预览不应用修改。</DialogDescription></DialogHeader>{detail && <div className="space-y-4 text-sm"><dl className="space-y-3"><div><dt className="text-muted-foreground">对象身份</dt><dd className="mt-1 break-all font-mono text-xs">{detail.identity}</dd></div><div><dt className="text-muted-foreground">快照版本 / 本机版本</dt><dd className="mt-1">{detail.incomingRevision} / {detail.existingRevision ?? "不存在"}</dd></div><div><dt className="text-muted-foreground">快照摘要</dt><dd className="mt-1 break-all font-mono text-xs">{detail.incomingHash}</dd></div>{detail.existingHash && <div><dt className="text-muted-foreground">本机摘要</dt><dd className="mt-1 break-all font-mono text-xs">{detail.existingHash}</dd></div>}</dl>
      {detail.collisionList.length > 0 && <div className="space-y-2"><p className="font-medium">存在身份冲突的本机对象</p>{detail.collisionList.map((collision) => <p key={`${collision.kind}:${collision.identity}`} className="break-all rounded-md border p-3 font-mono text-xs">{collision.kind} · {collision.identity}</p>)}</div>}
      {detail.reassociationList.length > 0 && <div className="space-y-2"><p className="font-medium">关联要求</p><ul className="list-disc space-y-2 pl-5">{detail.reassociationList.map((item, index) => <li key={index} className="break-words leading-6">{reasonLabelMap[item.reason]}{item.slot ? `（槽位：${item.slot}）` : ""}{item.toolId ? ` · ${item.toolId}` : ""}</li>)}</ul></div>}</div>}</DialogContent></DialogPrimitiveRoot>
  </div>;
}
