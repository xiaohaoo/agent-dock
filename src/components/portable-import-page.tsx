import { useEffect, useRef, useState } from "react";
import { FileInput, RefreshCw } from "lucide-react";
import { api, errorMessage } from "../api";
import type { PortableImportExecutionView, PortableImportPlanRequest, PortableImportReview, PortableImportSelection, PortablePreviewItem, PortablePreviewPage, RemoteImportSource, SyncExecutionView } from "../api";
import { formatUTC } from "../lib/time";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { DialogPrimitiveRoot, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "./ui/dialog";
import { Input } from "./ui/input";
import { Progress } from "./ui/progress";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { RemoteSnapshotSource } from "./remote-snapshot-source";
import { SyncExecutionStatus } from "./sync-execution-status";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type Choice = PortableImportSelection["choice"];
const itemKey = (item: PortablePreviewItem) => `${item.kind}:${item.identity}`;
const stateLabelMap = { added: "新增", identical: "相同", conflict: "内容冲突", identity_collision: "身份冲突" };
const terminalStatusSet = new Set(["committed", "cancelled", "rolled_back"]);

export function PortableImportPage({ connected, busy, onBusyChange, onDirty, mode = "import" }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; mode?: "import" | "pull" | "bidirectional" }) {
  const cloudOnly = mode !== "import";
  const isBidirectional = mode === "bidirectional";
  const [file, setFile] = useState<File>();
  const [remoteFile, setRemoteFile] = useState<{ file: File; source: RemoteImportSource }>();
  const [remoteSource, setRemoteSource] = useState<RemoteImportSource>();
  const [isSourceConfirmed, setIsSourceConfirmed] = useState(false);
  const [mergedContentSha256, setMergedContentSha256] = useState<string>();
  const [confirmUpload, setConfirmUpload] = useState(false);
  const [confirmFreeContent, setConfirmFreeContent] = useState(false);
  const [syncView, setSyncView] = useState<SyncExecutionView>();
  const [pendingSyncList, setPendingSyncList] = useState<SyncExecutionView[]>([]);
  const [syncAction, setSyncAction] = useState<{ kind: "resume" | "abandon"; view: SyncExecutionView }>();
  const [remoteDraft, setRemoteDraft] = useState(false);
  const [isPendingLoaded, setIsPendingLoaded] = useState(false);
  const [preview, setPreview] = useState<PortablePreviewPage>();
  const [itemList, setItemList] = useState<PortablePreviewItem[]>([]);
  const [choiceMap, setChoiceMap] = useState<Record<string, Choice>>({});
  const [review, setReview] = useState<PortableImportReview>();
  const [confirmedKeySet, setConfirmedKeySet] = useState<Set<string>>(new Set());
  const [acceptUnlinked, setAcceptUnlinked] = useState(false);
  const [notice, setNotice] = useState("");
  const [noticeIsError, setNoticeIsError] = useState(false);
  const [phase, setPhase] = useState("idle");
  const [view, setView] = useState<PortableImportExecutionView>();
  const [pendingList, setPendingList] = useState<PortableImportExecutionView[]>([]);
  const [rollbackTarget, setRollbackTarget] = useState<PortableImportExecutionView>();
  const [recoveryFile, setRecoveryFile] = useState<File>();
  const [pageIndex, setPageIndex] = useState(0);
  const [isCancelling, setIsCancelling] = useState(false);
  const [isExpired, setIsExpired] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const pageRef = useRef<HTMLDivElement>(null);
  const rollbackFocusRef = useRef<HTMLButtonElement>(null);
  const syncActionFocusRef = useRef<HTMLButtonElement>(null);
  const mountedRef = useRef(true);
  const workingRef = useRef(false);
  const activeRef = useRef<{ id: string; kind: string; started: boolean; cancelled: boolean } | undefined>(undefined);
  const previewIDRef = useRef<string | undefined>(undefined);
  const selectableList = itemList.filter((item) => item.state !== "identical");
  const unresolvedCount = selectableList.filter((item) => !choiceMap[itemKey(item)]).length;
  const confirmedCount = (review?.credentialOwnerSet.length ?? 0) + Object.keys(review?.projectDirectoryMap ?? {}).length;
  const canExecute = review && confirmedKeySet.size === confirmedCount && (!review.unlinkedItemList.length || acceptUnlinked) && (!remoteSource || isSourceConfirmed) && (!isBidirectional || Boolean(mergedContentSha256 && confirmUpload && confirmFreeContent));
  const showNotice = (message: string, isError = false) => { setNotice(message); setNoticeIsError(isError); };

  useEffect(() => { onDirty(remoteDraft || Boolean(remoteFile) || Boolean(preview && !view?.receipt) || phase !== "idle"); }, [remoteDraft, remoteFile, preview, view?.receipt, phase, onDirty]);
  useEffect(() => {
    if (!remoteFile || busy || phase !== "idle" || !connected || !isPendingLoaded || pendingList.length || pendingSyncList.length) return;
    setRemoteFile(undefined);
    chooseFile(remoteFile.file, remoteFile.source);
  }, [remoteFile, busy, phase, connected, isPendingLoaded, pendingList.length, pendingSyncList.length]);
  useEffect(() => {
    setIsExpired(false);
    if (!preview) return;
    const timer = setTimeout(() => setIsExpired(true), Math.max(0, preview.expiresAt - Date.now()));
    return () => clearTimeout(timer);
  }, [preview?.expiresAt]);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      const active = activeRef.current;
      if (active?.kind === "preview" || active?.kind === "review") void api.cancelOperation(active.id).catch(() => {});
      if (previewIDRef.current) void api.forgetPortablePreview(previewIDRef.current).catch(() => {});
    };
  }, []);
  useEffect(() => {
    setIsPendingLoaded(false);
    if (!connected) return;
    let active = true;
    void Promise.all([api.pendingPortableImports(), api.pendingSyncExecutions()]).then(([list, syncList]) => { if (active) { setPendingList(list); setPendingSyncList(syncList); setIsPendingLoaded(true); } }).catch((error: unknown) => { if (active) showNotice(errorMessage(error), true); });
    return () => { active = false; };
  }, [connected]);
  useEffect(() => {
    if (phase !== "execute" && phase !== "resume") return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      const operation = activeRef.current;
      try { if (operation) { if (isBidirectional) { const saved = await api.syncExecutionStatus(operation.id); if (active && activeRef.current === operation) { setSyncView(saved); setView(saved.local); } } else { const saved = await api.portableImportStatus(operation.id); if (active && activeRef.current === operation) setView(saved); } } } catch { /* 父操作在首次审查完成后才登记，尚不存在时继续等待。 */ }
      if (active) timer = setTimeout(() => void poll(), 1000);
    };
    timer = setTimeout(() => void poll(), 250);
    return () => { active = false; clearTimeout(timer); };
  }, [phase, isBidirectional]);

  const perform = async (kind: string, id: string, action: () => Promise<void>) => {
    if (workingRef.current || busy || !connected) return;
    workingRef.current = true; activeRef.current = { id, kind, started: false, cancelled: false };
    if (kind === "execute" || kind === "resume") { setView(undefined); if (isBidirectional) setSyncView(undefined); }
    setPhase(kind); onBusyChange(true); showNotice(""); setIsCancelling(false);
    try { await action(); }
    catch (error) {
      if (mountedRef.current) showNotice(errorMessage(error), true);
      if (kind === "execute" || kind === "resume") {
        try { if (isBidirectional) { const saved = await api.syncExecutionStatus(id); if (mountedRef.current) { setSyncView(saved); setView(saved.local); } } else { const saved = await api.portableImportStatus(id); if (mountedRef.current) setView(saved); } } catch { /* 未登记的失败不显示虚假恢复任务。 */ }
      }
    } finally {
      activeRef.current = undefined;
      if (["execute", "resume", "rollback", "abandon"].includes(kind)) {
        try { const [list, syncList] = await Promise.all([api.pendingPortableImports(), api.pendingSyncExecutions()]); if (mountedRef.current) { setPendingList(list); setPendingSyncList(syncList); } } catch (error) { if (mountedRef.current) showNotice(`任务列表刷新失败：${errorMessage(error)}`, true); }
      }
      workingRef.current = false;
      if (mountedRef.current) { setPhase("idle"); setIsCancelling(false); onBusyChange(false); }
    }
  };

  const chooseFile = (selected: File, source?: RemoteImportSource) => void perform("preview", crypto.randomUUID(), async () => {
    if (selected.size > 64 * 1024 * 1024) throw new Error("完整快照不能超过 64 MiB。");
    if (previewIDRef.current) await api.forgetPortablePreview(previewIDRef.current);
    setFile(selected); setRemoteSource(source); setIsSourceConfirmed(false); setMergedContentSha256(undefined); setConfirmUpload(false); setConfirmFreeContent(false); setSyncView(undefined); setPreview(undefined); setItemList([]); setReview(undefined); setView(undefined); setChoiceMap({}); setPageIndex(0);
    const byteArray = new Uint8Array(await selected.arrayBuffer());
    try {
      const digest = await crypto.subtle.digest("SHA-256", byteArray);
      const hash = Array.from(new Uint8Array(digest), (value) => value.toString(16).padStart(2, "0")).join("");
      const active = activeRef.current;
      if (!active || !mountedRef.current || active.cancelled) throw new Error("快照读取已取消。");
      const id = active.id;
      active.started = true;
      let page = await api.previewPortableSnapshot(id, byteArray, hash);
      if (!mountedRef.current || activeRef.current?.cancelled) { await api.forgetPortablePreview(page.operationId); throw new Error("预览已取消并清除。"); }
      previewIDRef.current = page.operationId;
      const saved = page;
      const completeList = [...page.items];
      while (page.hasMore) {
        if (!mountedRef.current || activeRef.current?.cancelled) { await api.forgetPortablePreview(id); throw new Error("预览已取消并清除。"); }
        page = await api.portablePreviewPage({ operationId: id, cursor: page.nextCursor, limit: 200, kind: null, state: null });
        if (page.previewSha256 !== saved.previewSha256 || completeList.length >= 10_000) throw new Error("预览内容变化或对象数量超限，请重新预览。");
        completeList.push(...page.items);
      }
      if (mountedRef.current) { setPreview(saved); setItemList(completeList); showNotice("请为全部差异对象选择保留本机或采用快照，再审查关联要求。"); }
    } finally { byteArray.fill(0); }
  });

  const planRequest = (): PortableImportPlanRequest => {
    if (!preview || isExpired || unresolvedCount) throw new Error("请先完成有效预览中的全部对象选择。");
    return { previewOperationId: preview.operationId, archiveSha256: preview.archiveSha256, expectedPreviewSha256: preview.previewSha256, expectedLocalSnapshotSha256: preview.localSnapshotSha256,
      selectionList: selectableList.map((item) => ({ kind: item.kind, identity: item.identity, incomingHash: item.incomingHash, existingHash: item.existingHash, choice: choiceMap[itemKey(item)] })) };
  };
  const inspectSelection = () => void perform("review", preview?.operationId ?? crypto.randomUUID(), async () => {
    if (!file) throw new Error("请重新选择完整快照。");
    const byteArray = new Uint8Array(await file.arrayBuffer());
    try {
      if (!activeRef.current || activeRef.current.cancelled) throw new Error("关联审查已取消。");
      if (isBidirectional && !remoteSource) throw new Error("请先下载远端版本。");
      activeRef.current.started = true;
      const saved = isBidirectional && remoteSource
        ? await api.reviewSyncMerge({ plan: planRequest(), remoteSource }, byteArray)
        : { importReview: await api.reviewPortableImport(planRequest(), byteArray), mergedContentSha256: undefined };
      if (mountedRef.current && !activeRef.current?.cancelled) { setReview(saved.importReview); setMergedContentSha256(saved.mergedContentSha256); setConfirmedKeySet(new Set()); setAcceptUnlinked(false); setConfirmUpload(false); setConfirmFreeContent(false); }
    }
    finally { byteArray.fill(0); }
  });
  const execute = () => void perform("execute", crypto.randomUUID(), async () => {
    if (!file || !review || !canExecute) throw new Error("请完成导入授权确认。");
    if (cloudOnly && !remoteSource) throw new Error("云端拉取需要已核验的远端下载来源，请重新下载。");
    const id = activeRef.current?.id;
    if (!id) throw new Error("导入操作尚未创建。");
    const byteArray = new Uint8Array(await file.arrayBuffer());
    try {
      if (!activeRef.current || activeRef.current.cancelled) throw new Error("导入已取消，未发送执行请求。");
      activeRef.current.started = true;
      const importRequest = { operationId: isBidirectional ? crypto.randomUUID() : id, plan: planRequest(), reviewSha256: review.reviewSha256, credentialOwnerSet: review.credentialOwnerSet, projectDirectoryMap: review.projectDirectoryMap, acceptUnlinkedCredentials: acceptUnlinked, remoteSource };
      if (isBidirectional) {
        if (!mergedContentSha256) throw new Error("请重新审查合并内容。");
        const saved = await api.executeSyncV2({ operationId: id, importRequest, expectedContentSha256: mergedContentSha256, confirmNoEmbeddedCredentials: confirmFreeContent, confirmReplaceRemote: confirmUpload }, byteArray);
        if (mountedRef.current) { setSyncView(saved); setView(saved.local); setReview(undefined); showNotice(saved.status.status === "completed" ? "本机与远端均已核实完成。" : "请核对本机与远端的分别结果，按原任务继续处理。", saved.status.status !== "completed"); }
      } else {
        const saved = await api.executePortableImport(importRequest, byteArray);
        if (mountedRef.current) { setView(saved); setReview(undefined); showNotice(saved.receipt ? "配置与资源已联合提交。请为缺失凭据另行配置，并确认工具的本机目录。" : "操作已结束，请查看恢复状态。", !saved.receipt); }
      }
    } finally { byteArray.fill(0); }
  });
  const resume = (target: PortableImportExecutionView) => void perform("resume", target.operationId, async () => {
    if (target.needsArchive && !recoveryFile) throw new Error("请先重新选择原完整快照文件。");
    const byteArray = recoveryFile ? new Uint8Array(await recoveryFile.arrayBuffer()) : new Uint8Array();
    try { if (!activeRef.current || activeRef.current.cancelled) throw new Error("恢复已取消，未发送请求。"); activeRef.current.started = true; const saved = await api.resumePortableImport(target.operationId, byteArray); if (mountedRef.current) { setView(saved); showNotice(saved.receipt ? "导入已提交，成功收据已核实。" : "恢复已结束，请查看操作状态。", !saved.receipt); } }
    finally { byteArray.fill(0); }
  });
  const cancel = async () => {
    const operation = activeRef.current;
    if (!operation) return;
    operation.cancelled = true;
    setIsCancelling(true);
    if (!operation.started) { showNotice("已取消文件读取，等待当前读取结束。"); return; }
    try { await api.cancelOperation(operation.id); if (mountedRef.current) showNotice("取消已登记，正在等待当前原子步骤结束并按需恢复文件。"); }
    catch (error) { if (mountedRef.current) { showNotice(`取消结果尚未确认：${errorMessage(error)}`, true); setIsCancelling(false); } }
  };
  const continueSync = (target: SyncExecutionView) => void perform("resume", target.operationId, async () => {
    const needsArchive = target.local.needsArchive && !target.abandonRequested && !target.status.cancelRequested;
    if (needsArchive && !recoveryFile) throw new Error("请重新选择原下载归档。");
    const byteArray = needsArchive && recoveryFile ? new Uint8Array(await recoveryFile.arrayBuffer()) : new Uint8Array();
    try {
      if (!activeRef.current || activeRef.current.cancelled) throw new Error("恢复已取消，未发送请求。");
      activeRef.current.started = true;
      const saved = await api.resumeSyncExecution(target.operationId, byteArray);
      if (mountedRef.current) { setSyncView(saved); setView(saved.local); setSyncAction(undefined); showNotice(saved.status.status === "completed" ? "两端已完成，原同步收据已核实。" : "已核对原任务，请查看两端结果。", saved.status.status !== "completed"); }
    } finally { byteArray.fill(0); }
  });
  const confirmKey = (key: string, checked: boolean) => setConfirmedKeySet((current) => { const next = new Set(current); if (checked) next.add(key); else next.delete(key); return next; });
  const updateChoice = (key: string, choice: Choice) => { setChoiceMap((current) => ({ ...current, [key]: choice })); setReview(undefined); setMergedContentSha256(undefined); };

  return <div ref={pageRef} tabIndex={-1} className="space-y-6 outline-none">
    {cloudOnly && <Card><CardHeader><CardTitle>{isBidirectional ? "双向同步" : "云端拉取"}</CardTitle><CardDescription>{isBidirectional ? "按逐项选择合并本机与远端的配置和 Skills，再应用本机并发布完整合并快照。两端独有对象保留，不传播删除。" : "将已下载版本中选定的配置和 Skills 应用到本机。中断后可继续原任务。"}</CardDescription></CardHeader><CardContent><ol aria-label={isBidirectional ? "同步步骤" : "拉取步骤"} className="grid gap-3 text-sm sm:grid-cols-4">{["1. 读取并下载", "2. 选择差异", "3. 确认来源与关联", isBidirectional ? "4. 应用并发布合并快照" : "4. 应用并保存收据"].map((label) => <li key={label} className="rounded-lg border bg-muted/30 p-3">{label}</li>)}</ol></CardContent></Card>}
    <RemoteSnapshotSource connected={connected} busy={busy} blocked={!isPendingLoaded || pendingList.length > 0 || pendingSyncList.length > 0} onBusyChange={onBusyChange} onArchive={(selected, source) => setRemoteFile({ file: selected, source })} onDraftChange={setRemoteDraft} />
    <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>{isBidirectional ? "合并与执行" : cloudOnly ? "应用到本机" : "完整快照导入"}</CardTitle><Badge variant="outline">配置与 Skills</Badge></div><CardDescription>预览差异 → 选择对象 → 确认关联 → 导入。原文件在改写前加密备份，工具原生配置需另行应用。</CardDescription></CardHeader><CardContent className="space-y-4">
      {!cloudOnly && <><Button disabled={!connected || busy || !isPendingLoaded || pendingList.length > 0 || pendingSyncList.length > 0} className="min-h-11" onClick={() => inputRef.current?.click()}><FileInput aria-hidden="true" className="size-4" />选择完整快照</Button>
      <input ref={inputRef} className="sr-only" tabIndex={-1} type="file" accept=".zip,.adsn,application/zip" aria-label="选择完整导入归档" disabled={!connected || busy} onChange={(event) => { const selected = event.currentTarget.files?.[0]; event.currentTarget.value = ""; if (selected) chooseFile(selected); }} /></>}
      {file && <p className="break-all text-sm">快照：{file.name}</p>}
      {remoteSource && <RemoteSourceSummary source={remoteSource} />}
      {!connected && <p className="text-sm">请连接 Tauri 桌面程序后导入。</p>}
      {phase !== "idle" && <div role="status" className="space-y-3"><p className="text-sm">{phase === "preview" ? "正在校验归档与本机配置…" : phase === "review" ? "正在检查选择和关联要求…" : phase === "rollback" || phase === "abandon" ? "正在核对并恢复未完成部分，请等待…" : isBidirectional ? "正在封存归档、应用本机并核验远端发布…" : "正在准备恢复点、暂存资源并提交配置…"}</p><Progress aria-label={isBidirectional ? "同步阶段进度" : "导入阶段进度"} value={(() => { const current = phase === "execute" || phase === "resume" ? isBidirectional ? syncView?.status.progressCurrent : view?.status.progressCurrent : undefined; const total = isBidirectional ? 2 : 3; return current == null ? undefined : Math.min(100, current / total * 100); })()} />{phase !== "rollback" && phase !== "abandon" && <Button variant="outline" className="min-h-11" disabled={isCancelling || Boolean(isBidirectional && (syncView?.remote?.archiveWriteStarted || syncView?.remote?.indexWriteStarted))} onClick={() => void cancel()}>{isCancelling ? "正在取消…" : "取消当前任务"}</Button>}</div>}
      {notice && <Alert role={noticeIsError ? "alert" : "status"} aria-live="polite" variant={noticeIsError ? "destructive" : "default"}><AlertTitle>{noticeIsError ? "快照导入未完成" : "快照导入反馈"}</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    </CardContent></Card>
    {isBidirectional && pendingList.length > 0 && <Card><CardHeader><CardTitle>请先处理完整导入任务</CardTitle><CardDescription>已有本机导入尚未结束，请在“完整导入”页面继续或放弃原任务。</CardDescription></CardHeader></Card>}
    {!isBidirectional && pendingSyncList.length > 0 && <Card><CardHeader><CardTitle>有 {pendingSyncList.length} 个双向同步待完成</CardTitle><CardDescription>请在“双向同步”页面核对原选择、冻结归档和两端结果，再继续新导入。</CardDescription></CardHeader></Card>}
    {isBidirectional && pendingSyncList.length > 0 && <section aria-label="待恢复的双向同步" className="space-y-4">
      {pendingSyncList.some((target) => target.local.needsArchive && !target.abandonRequested && !target.status.cancelRequested) && <Card><CardHeader><CardTitle>准备原下载归档</CardTitle><CardDescription>本机准备阶段需要相同 SHA-256 的原归档；远端发布只使用已冻结的合并归档。</CardDescription></CardHeader><CardContent><label className="block space-y-2 text-sm">原下载快照<Input type="file" accept=".zip,.adsn,application/zip" disabled={busy} onChange={(event) => { const selected = event.currentTarget.files?.[0]; if (selected && selected.size > 64 * 1024 * 1024) { event.currentTarget.value = ""; showNotice("归档不能超过 64 MiB。", true); return; } setRecoveryFile(selected); }} /></label></CardContent></Card>}
      {pendingSyncList.map((target) => <div key={target.operationId} className="space-y-3">
        <SyncExecutionStatus view={syncView?.operationId === target.operationId ? syncView : target} />
        <div className="flex flex-wrap gap-3"><Button className="min-h-11" disabled={busy || target.local.needsArchive && !target.abandonRequested && !target.status.cancelRequested && !recoveryFile} onClick={(event) => { syncActionFocusRef.current = event.currentTarget; setSyncAction({ kind: "resume", view: target }); }}>继续原同步</Button><Button variant="outline" className="min-h-11" disabled={busy || Boolean(target.remote && !["completed", "failed", "cancelled", "conflict"].includes(target.remote.stage))} onClick={(event) => { syncActionFocusRef.current = event.currentTarget; setSyncAction({ kind: "abandon", view: target }); }}>放弃未完成部分</Button></div>
        {target.remote && !["completed", "failed", "cancelled", "conflict"].includes(target.remote.stage) && <p className="text-sm leading-6">远端仍需核对，继续原任务以确认结果；可取消阶段支持在执行中请求取消。</p>}
      </div>)}
    </section>}
    {isBidirectional && syncView && !pendingSyncList.some((target) => target.operationId === syncView.operationId) && <SyncExecutionStatus view={syncView} />}
    {pendingList.length > 0 && !isBidirectional && <Card><CardHeader><CardTitle>待恢复的完整导入</CardTitle><CardDescription>继续使用原选择和授权。准备阶段需要重新选择原归档，发布阶段可直接恢复。</CardDescription></CardHeader><CardContent className="space-y-4">
      {pendingList.some((target) => target.needsArchive) && <label className="block space-y-2 text-sm">原完整快照文件<Input type="file" accept=".zip,.adsn,application/zip" disabled={busy} onChange={(event) => { const selected = event.currentTarget.files?.[0]; if (selected && selected.size > 64 * 1024 * 1024) { showNotice("归档不能超过 64 MiB。", true); event.currentTarget.value = ""; return; } setRecoveryFile(selected); }} /></label>}
      {pendingList.map((target) => <div key={target.operationId} className="space-y-3 rounded-lg border p-4"><p className="break-all text-sm">操作：{target.operationId}</p><p className="break-all text-xs">原归档 SHA-256：{target.archiveSha256}</p>{target.remoteSource && <RemoteSourceSummary source={target.remoteSource} />}<p className="text-sm">{target.receipt ? "已联合提交，等待修复完成状态" : target.status.cancelRequested ? "已请求取消，继续将完成恢复" : target.needsArchive ? "等待原归档" : "等待恢复资源与提交"}</p><div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={busy || (target.needsArchive && !recoveryFile)} onClick={() => resume(target)}><RefreshCw className="size-4" aria-hidden="true" />继续恢复</Button><Button variant="outline" className="min-h-11" disabled={busy || Boolean(target.receipt)} onClick={(event) => { rollbackFocusRef.current = event.currentTarget; setRollbackTarget(target); }}>放弃并恢复原文件</Button></div></div>)}
    </CardContent></Card>}
    {preview && !view?.receipt && <Card><CardHeader><CardTitle>选择需要导入的对象</CardTitle><CardDescription>共 {itemList.length} 个对象，{selectableList.length} 项差异，尚有 {unresolvedCount} 项未选择。保留本机不会删除本机独有对象。</CardDescription></CardHeader><CardContent className="space-y-4">
      <div className="flex flex-wrap gap-2">{(["keep_local", "use_incoming"] as const).map((choice) => <Button key={choice} variant="outline" className="min-h-11" disabled={busy} onClick={() => { setChoiceMap(Object.fromEntries(selectableList.map((item) => [itemKey(item), choice]))); setReview(undefined); }}>{choice === "keep_local" ? "全部保留本机" : "全部采用快照"}</Button>)}</div>
      <div role="list" aria-label="导入对象选择" className="space-y-3">{itemList.slice(pageIndex * 50, (pageIndex + 1) * 50).map((item) => <div role="listitem" key={itemKey(item)} className="flex flex-wrap items-center justify-between gap-3 rounded-lg border p-4"><div className="min-w-0 flex-1"><p className="break-all font-medium">{item.label}</p><p className="mt-1 break-all text-xs">{item.kind} · {item.identity}</p><p className="mt-2 text-sm">{stateLabelMap[item.state]} · {item.incomingRevision} / {item.existingRevision ?? "本机不存在"}</p>{item.state === "identity_collision" && <p className="mt-2 text-sm">同名或关联身份冲突；采用快照后仍需通过引用一致性检查。</p>}</div>{item.state !== "identical" ? <Select value={choiceMap[itemKey(item)] ?? "unselected"} disabled={busy} onValueChange={(value) => { if (value === "keep_local" || value === "use_incoming") updateChoice(itemKey(item), value); }}><SelectTrigger aria-label={`${item.label} 的导入选择`} className="min-h-11 w-full sm:w-44"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="unselected" disabled>请选择</SelectItem><SelectItem value="keep_local">保留本机</SelectItem><SelectItem value="use_incoming">采用快照</SelectItem></SelectContent></Select> : <Badge variant="secondary">无需更改</Badge>}</div>)}</div>
      {itemList.length > 50 && <div className="flex items-center gap-3"><Button variant="outline" className="min-h-11" disabled={busy || pageIndex === 0} onClick={() => setPageIndex((index) => index - 1)}>上一页</Button><span className="text-sm">{pageIndex + 1} / {Math.ceil(itemList.length / 50)}</span><Button variant="outline" className="min-h-11" disabled={busy || (pageIndex + 1) * 50 >= itemList.length} onClick={() => setPageIndex((index) => index + 1)}>下一页</Button></div>}
      {isExpired && <Alert variant="destructive"><AlertTitle>导入预览已过期</AlertTitle><AlertDescription>请重新选择快照并核对最新配置。</AlertDescription></Alert>}
      <Button className="min-h-11" disabled={busy || isExpired || unresolvedCount > 0 || !isBidirectional && !selectableList.some((item) => choiceMap[itemKey(item)] === "use_incoming")} onClick={inspectSelection}>{isBidirectional ? "审查合并与关联" : "审查选择与关联"}</Button>
    </CardContent></Card>}
    {review && <Card><CardHeader><CardTitle>确认 {review.objectCount} 项导入</CardTitle><CardDescription>凭据不会随快照迁移。项目的相对目录标识只用于保存配置，还需另行确认本机物理目录。</CardDescription></CardHeader><CardContent className="space-y-4">
      {isBidirectional && <div className="space-y-3 rounded-lg border p-4"><p className="text-sm leading-6">先封存最终合并快照，再提交本机并按原远端版本条件发布。远端冲突时保留本机提交结果。</p><label className="flex min-h-11 items-start gap-3 text-sm"><Checkbox disabled={busy} checked={confirmUpload} onCheckedChange={(checked) => setConfirmUpload(checked === true)} /><span>确认以本次合并快照替换目标的最新索引。</span></label><label className="flex min-h-11 items-start gap-3 text-sm"><Checkbox disabled={busy} checked={confirmFreeContent} onCheckedChange={(checked) => setConfirmFreeContent(checked === true)} /><span>我已检查 Prompt、Skills 和自由内容，确认不含 API Key、Token 或其他凭据。</span></label><details><summary className="min-h-11 cursor-pointer py-3 text-sm">最终内容摘要</summary><p className="break-all font-mono text-xs">{mergedContentSha256}</p></details></div>}
      {remoteSource && <label className="flex min-h-11 items-start gap-3 rounded-lg border p-4 text-sm"><Checkbox disabled={busy} checked={isSourceConfirmed} onCheckedChange={(checked) => setIsSourceConfirmed(checked === true)} /><span>确认应用上方已下载的云端版本。之后的远端修改不会自动包含在本次拉取中。</span></label>}
      {review.credentialOwnerSet.map(([kind, id]) => <label key={`${kind}:${id}`} className="flex min-h-11 items-start gap-3 rounded-lg border p-4 text-sm"><Checkbox disabled={busy} checked={confirmedKeySet.has(`${kind}:${id}`)} onCheckedChange={(checked) => confirmKey(`${kind}:${id}`, checked === true)} /><span className="break-all">允许 {itemList.find((item) => item.kind === kind && item.identity === id)?.label ?? id} 保留本机兼容的凭据引用。</span></label>)}
      {Object.entries(review.projectDirectoryMap).map(([id, directory]) => <label key={id} className="flex min-h-11 items-start gap-3 rounded-lg border p-4 text-sm"><Checkbox disabled={busy} checked={confirmedKeySet.has(`project:${id}`)} onCheckedChange={(checked) => confirmKey(`project:${id}`, checked === true)} /><span className="break-all">确认项目 {itemList.find((item) => item.kind === "project" && item.identity === id)?.label ?? id} 的逻辑目录：{directory}</span></label>)}
      {review.unlinkedItemList.length > 0 && <div className="space-y-3 rounded-lg border p-4"><p className="text-sm font-medium">以下配置需要另行关联凭据</p><ul className="list-disc space-y-1 pl-5 text-sm">{review.unlinkedItemList.map((item) => <li key={itemKey(item)} className="break-all">{item.label}</li>)}</ul><label className="flex min-h-11 items-center gap-3 text-sm"><Checkbox disabled={busy} checked={acceptUnlinked} onCheckedChange={(checked) => setAcceptUnlinked(checked === true)} />我确认先导入配置，之后配置缺失凭据。</label></div>}
      <Button className="min-h-11" disabled={busy || isExpired || !canExecute} onClick={execute}>{isBidirectional ? "确认合并并同步两端" : `确认并导入 ${review.objectCount} 项`}</Button>
    </CardContent></Card>}
    {view && !isBidirectional && <Card><CardHeader><CardTitle>{view.receipt ? view.remoteSource ? "云端拉取已应用" : "导入已提交" : terminalStatusSet.has(view.status.status) ? "导入已结束" : "导入状态"}</CardTitle></CardHeader><CardContent className="space-y-3 text-sm"><p className="break-all">操作：{view.operationId}</p>{view.remoteSource && <RemoteSourceSummary source={view.remoteSource} />}<p>状态：{view.receipt ? "资源与元数据联合提交成功" : view.status.status === "cancelled" ? "已取消，原配置保留或已恢复" : view.status.status === "rolled_back" ? "已回滚原文件" : "尚未提交，请按待恢复任务继续处理"}</p>{view.receipt && <><p>已提交对象：{view.receipt.objectCount} · {formatUTC(view.receipt.committedAt)}</p><p className="break-all font-mono text-xs">元数据 SHA-256：{view.receipt.targetMetadataSha256}</p><p>工具原生配置、本机凭据和物理项目目录请在对应页面确认。</p></>}</CardContent></Card>}
    <DialogPrimitiveRoot open={Boolean(syncAction)} onOpenChange={(open) => { if (!open && !busy) setSyncAction(undefined); }}><DialogContent showCloseButton={!busy} onEscapeKeyDown={(event) => { if (busy) event.preventDefault(); }} onInteractOutside={(event) => { if (busy) event.preventDefault(); }} onCloseAutoFocus={(event) => { event.preventDefault(); const trigger = syncActionFocusRef.current; if (trigger?.isConnected && !trigger.disabled) trigger.focus(); else pageRef.current?.focus(); }}><DialogHeader><DialogTitle>{syncAction?.kind === "resume" ? "继续原双向同步" : "放弃未完成部分"}</DialogTitle><DialogDescription>{syncAction?.kind === "resume" ? "继续原来源、逐项选择和冻结归档。本机已提交时不会重放导入，远端按原版本条件发布。" : "未提交的本机文件会恢复，已提交的本机结果保留。远端结果未知时不能释放预约，恢复依据保留。"}</DialogDescription></DialogHeader>{syncAction && <p className="mt-3 break-all font-mono text-xs">{syncAction.view.operationId}</p>}<div className="mt-5 flex justify-end gap-3"><Button variant="outline" className="min-h-11" disabled={busy} onClick={() => setSyncAction(undefined)}>取消</Button><Button className="min-h-11" disabled={busy} onClick={() => { const action = syncAction; if (!action) return; if (action.kind === "resume") { continueSync(action.view); return; } void perform("abandon", action.view.operationId, async () => { const saved = await api.abandonSyncExecution(action.view.operationId); if (mountedRef.current) { setSyncView(saved); setView(saved.local); setSyncAction(undefined); showNotice("已按原任务核对并结束未完成部分，请查看两端结果。"); } }); }}>{syncAction?.kind === "resume" ? "确认继续" : "确认放弃"}</Button></div></DialogContent></DialogPrimitiveRoot>
    <DialogPrimitiveRoot open={Boolean(rollbackTarget)} onOpenChange={(open) => { if (!open && !busy) setRollbackTarget(undefined); }}><DialogContent showCloseButton={!busy} onEscapeKeyDown={(event) => { if (busy) event.preventDefault(); }} onInteractOutside={(event) => { if (busy) event.preventDefault(); }} onCloseAutoFocus={(event) => { event.preventDefault(); const trigger = rollbackFocusRef.current; if (trigger?.isConnected && !trigger.disabled) trigger.focus(); else pageRef.current?.focus(); }}><DialogHeader><DialogTitle>放弃本次导入并恢复原文件</DialogTitle><DialogDescription>恢复仅涉及本次计划内的受管文件。第三方冲突会停止恢复；加密恢复点与暂存保留。</DialogDescription></DialogHeader><div className="mt-5 flex justify-end gap-2"><Button variant="outline" className="min-h-11" disabled={busy} onClick={() => setRollbackTarget(undefined)}>取消</Button><Button className="min-h-11" disabled={busy} onClick={() => { const target = rollbackTarget; if (!target) return; void perform("rollback", target.operationId, async () => { const saved = await api.rollbackPortableImport(target.operationId); if (mountedRef.current) { setView(saved); setRollbackTarget(undefined); showNotice("导入已放弃，原配置已保留或恢复。"); } }); }}>确认放弃并恢复</Button></div></DialogContent></DialogPrimitiveRoot>
  </div>;
}

function RemoteSourceSummary({ source }: { source: RemoteImportSource }) {
  return <details className="min-w-0 rounded-lg border bg-muted/30 px-4 text-sm">
    <summary className="min-h-11 cursor-pointer py-3 font-medium">已下载来源 · {source.protocol === "s3" ? "S3" : "WebDAV"}</summary>
    <dl className="grid min-w-0 gap-3 pb-4 sm:grid-cols-2">
      <div className="min-w-0"><dt className="text-muted-foreground">目标 ID</dt><dd className="break-all font-mono text-xs">{source.download.source.targetId}</dd></div>
      <div><dt className="text-muted-foreground">目标配置版本</dt><dd>{source.download.source.expectedRevision}</dd></div>
      <div className="min-w-0"><dt className="text-muted-foreground">快照 ID</dt><dd className="break-all font-mono text-xs">{source.snapshotId}</dd></div>
      <div className="min-w-0"><dt className="text-muted-foreground">下载操作 ID</dt><dd className="break-all font-mono text-xs">{source.download.source.operationId}</dd></div>
    </dl>
    <p className="pb-4 leading-6">按该版本应用；不会自动获取之后的远端修改。中断恢复使用原来源和原选择。</p>
  </details>;
}
