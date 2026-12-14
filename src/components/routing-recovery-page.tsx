import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, FileClock, RefreshCw, ShieldCheck, Undo2 } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, RuntimeStatusView, ToolPendingOperationView } from "../api";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

const phaseLabelMap: Record<string, string> = { preparing: "正在准备", prepared: "恢复依据已就绪", publishing: "正在发布", files_published: "文件已发布，等待提交", rolling_back: "正在回滚", recovery_required: "需要恢复", rolled_back: "已回滚", not_published: "未发布", failed: "执行失败", completed: "已结束", committed: "已提交", running: "执行中", accepted: "等待执行" };
const fileStateLabelMap: Record<string, string> = { planned: "待发布", staged: "已暂存", published: "已发布", before: "操作前状态", after: "操作后状态", missing: "文件不存在", conflict: "检测到冲突", recovery_required: "需要恢复" };
const isRoutingEntry = (entry: ToolPendingOperationView) => entry.operationType === "routing_takeover" || entry.operationType === "routing_restore";
const rollbackDescription = (entry: ToolPendingOperationView) => entry.operationType === "routing_restore"
  ? "恢复这次直连恢复操作之前的路由配置。工具仍可能依赖本地回环服务；回滚后需重新完成直连恢复，再停止监听。"
  : "恢复这次接管之前的配置，放弃本次路由接管。保留后续重新审查所需的恢复记录。";
const toolLabel = (toolID: string) => ({ codex: "Codex", claude_code: "Claude Code", gemini_cli: "Gemini CLI", grok_build: "Grok Build" })[toolID] ?? toolID;

type RecoveryTask = { operationID: string; operationType?: "routing_takeover" | "routing_restore"; status: OperationStatusResponse | null; isRolledBack: boolean };

export function RoutingRecoveryPage({ connected, busy, onBusyChange, onBack, onRuntimeChange, onPendingChange }: {
  connected: boolean;
  busy: boolean;
  onBusyChange: (value: boolean) => void;
  onBack: () => void;
  onRuntimeChange: (status: RuntimeStatusView) => void;
  onPendingChange: (entryList: ToolPendingOperationView[]) => void;
}) {
  const [searchParams, setSearchParams] = useSearchParams();
  const originalID = searchParams.get("operationId");
  const isValidID = !originalID || /^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i.test(originalID);
  const [entryList, setEntryList] = useState<ToolPendingOperationView[]>([]);
  const [hasLoaded, setHasLoaded] = useState(false);
  const [isLoading, setIsLoading] = useState(false);
  const [stage, setStage] = useState<"idle" | "checking" | "rolling_back">("idle");
  const [task, setTask] = useState<RecoveryTask | undefined>(() => originalID && isValidID ? { operationID: originalID, status: null, isRolledBack: false } : undefined);
  const [confirmation, setConfirmation] = useState<ToolPendingOperationView>();
  const [failure, setFailure] = useState("");
  const [listFailure, setListFailure] = useState("");
  const [runtimeFailure, setRuntimeFailure] = useState("");
  const [statusFailure, setStatusFailure] = useState("");
  const [runtime, setRuntime] = useState<RuntimeStatusView>();
  const mountedRef = useRef(true);
  const activeRef = useRef(false);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const taskHeadingRef = useRef<HTMLDivElement>(null);
  const unavailable = busy || stage !== "idle" || !connected;
  const rollbackResultMessage = task?.operationType === "routing_restore"
    ? "已核实回滚完成，配置已回到此次直连恢复前的路由状态。仍需完成直连恢复后才能停止监听。"
    : task?.operationType === "routing_takeover"
      ? "已核实回滚完成，配置已回到此次路由接管之前的状态。"
      : "已核实回滚完成。原操作方向未知，请核对工具配置与监听状态。";

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { if (connected) void refresh(); }, [connected]);
  useEffect(() => { if (task && stage === "idle") taskHeadingRef.current?.focus(); }, [task?.operationID, stage]);
  useEffect(() => {
    if (stage !== "rolling_back" || !task) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const status = await readStatus(task.operationID);
        if (!disposed) { setTask((current) => current?.operationID === status.operationId ? { ...current, status } : current); setStatusFailure(""); }
      } catch (error) {
        // 状态读取失败不等于回滚失败，终态仍由完成收据或明确核对决定。
        if (!disposed) setStatusFailure(`进度暂不可读：${errorMessage(error)}。请等待回滚收据，或在操作结束后核对原操作状态。`);
      }
      if (!disposed) timer = setTimeout(() => void poll(), 1000);
    };
    timer = setTimeout(() => void poll(), 300);
    return () => { disposed = true; clearTimeout(timer); };
  }, [stage, task?.operationID]);

  async function readStatus(operationID: string) {
    const status = await api.operationStatus(operationID);
    if (status.operationId !== operationID || status.operationKind !== "config_publish" || status.ownerKind !== "tool") throw new Error("该操作不是工具配置发布，请核对原操作 ID。");
    return status;
  }

  async function refresh() {
    if (!connected || isLoading || activeRef.current) return;
    setIsLoading(true);
    const outcomeList = await Promise.allSettled([api.toolPendingOperations(), api.runtime()]);
    if (!mountedRef.current) return;
    const [pendingOutcome, runtimeOutcome] = outcomeList;
    if (pendingOutcome.status === "fulfilled") { setEntryList(pendingOutcome.value.filter(isRoutingEntry)); onPendingChange(pendingOutcome.value); setHasLoaded(true); setListFailure(""); }
    else setListFailure(`待完成记录读取失败：${errorMessage(pendingOutcome.reason)}。请刷新后再操作。`);
    if (runtimeOutcome.status === "fulfilled") { setRuntime(runtimeOutcome.value); onRuntimeChange(runtimeOutcome.value); setRuntimeFailure(""); }
    else { setRuntime(undefined); setRuntimeFailure(`监听状态暂不可读：${errorMessage(runtimeOutcome.reason)}`); }
    setIsLoading(false);
  }

  async function checkOriginal() {
    if (!task || unavailable || activeRef.current) return;
    activeRef.current = true; setStage("checking"); setFailure(""); setStatusFailure(""); onBusyChange(true);
    try {
      const status = await readStatus(task.operationID);
      if (mountedRef.current) setTask((current) => current?.operationID === task.operationID ? { ...current, status, isRolledBack: status.status === "rolled_back" || status.status === "not_published" } : current);
    } catch (error) { if (mountedRef.current) setFailure(`原操作状态未确认：${errorMessage(error)}。请保留操作 ID 后重试核对。`); }
    finally { activeRef.current = false; if (mountedRef.current) setStage("idle"); onBusyChange(false); }
  }

  async function rollback(entry: ToolPendingOperationView) {
    if (unavailable || activeRef.current || listFailure) return;
    const operationID = entry.operation.operationId;
    activeRef.current = true; setStage("rolling_back"); setConfirmation(undefined); setFailure(""); setStatusFailure("");
    setTask({ operationID, operationType: entry.operationType === "routing_restore" ? "routing_restore" : "routing_takeover", status: entry.operation, isRolledBack: false }); onBusyChange(true);
    setSearchParams((current) => { current.set("operationId", operationID); return current; }, { replace: true, state: { navigationIntent: "record-operation" } });
    try {
      const receipt = await api.toolRecoverPending(operationID);
      if (receipt.operationId !== operationID || !["rolled_back", "not_published"].includes(receipt.status)) throw new Error("未收到匹配原操作的回滚完成收据，请核对原操作状态");
      if (mountedRef.current) setTask((current) => current?.operationID === operationID ? { ...current, isRolledBack: true } : current);
    } catch (error) {
      if (mountedRef.current) setFailure(`回滚结果未确认：${errorMessage(error)}。不会据此判断配置已经恢复；可核对原操作状态。`);
    } finally {
      const outcomeList = await Promise.allSettled([api.toolPendingOperations(), api.runtime()]);
      if (mountedRef.current) {
        const [pendingOutcome, runtimeOutcome] = outcomeList;
        if (pendingOutcome.status === "fulfilled") { setEntryList(pendingOutcome.value.filter(isRoutingEntry)); onPendingChange(pendingOutcome.value); setHasLoaded(true); setListFailure(""); }
        else setListFailure(`回滚后的待完成记录暂不可读：${errorMessage(pendingOutcome.reason)}。请刷新后再操作。`);
        if (runtimeOutcome.status === "fulfilled") { setRuntime(runtimeOutcome.value); onRuntimeChange(runtimeOutcome.value); setRuntimeFailure(""); }
        else { setRuntime(undefined); setRuntimeFailure(`回滚后的监听状态暂不可读：${errorMessage(runtimeOutcome.reason)}`); }
        setStage("idle");
      }
      activeRef.current = false; onBusyChange(false);
    }
  }

  return <div className="space-y-6">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold tracking-tight">恢复路由配置</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">查看中断操作，确认回滚方向，再恢复到该次操作之前的配置。</p></div><Button variant="outline" disabled={unavailable} onClick={onBack}><ArrowLeft aria-hidden="true" />返回路由</Button></div>
    <Card><CardContent className="flex flex-wrap items-center justify-between gap-4"><div className="flex flex-wrap items-center gap-3"><Badge variant="outline">{runtime ? runtime.listening ? `正在监听 127.0.0.1:${runtime.port}` : "回环服务未监听" : "监听状态未知"}</Badge><p className="text-sm text-muted-foreground">回滚不会自动停止回环服务。</p></div><Button variant="outline" disabled={unavailable || isLoading} onClick={() => void refresh()}><RefreshCw aria-hidden="true" className={isLoading ? "animate-spin motion-reduce:animate-none" : ""} />{isLoading ? "正在读取…" : "刷新恢复记录"}</Button></CardContent></Card>
    {!connected && <p role="status" className="rounded-lg border bg-muted p-4 text-sm text-muted-foreground">连接桌面程序后，可读取并恢复实际配置。</p>}
    {!isValidID && <Alert variant="destructive"><AlertTitle>操作地址无效</AlertTitle><AlertDescription>地址中的操作 ID 无效，请从下方待完成记录选择操作。</AlertDescription></Alert>}
    {listFailure && <Alert variant="destructive"><AlertTitle>待完成记录读取失败</AlertTitle><AlertDescription className="break-words">{listFailure}</AlertDescription></Alert>}
    {runtimeFailure && <Alert variant="destructive"><AlertTitle>监听状态暂不可读</AlertTitle><AlertDescription className="break-words">{runtimeFailure}</AlertDescription></Alert>}
    {statusFailure && <Alert variant="destructive"><AlertTitle>回滚进度暂不可读</AlertTitle><AlertDescription className="break-words">{statusFailure}</AlertDescription></Alert>}
    {failure && <Alert variant="destructive"><AlertTitle>原操作状态未确认</AlertTitle><AlertDescription className="break-words">{failure}</AlertDescription></Alert>}
    {task && <Card aria-busy={stage !== "idle"}><CardHeader><CardTitle ref={taskHeadingRef} role="heading" aria-level={3} tabIndex={-1} className="flex items-center gap-2 outline-none focus-visible:ring-2 focus-visible:ring-ring"><FileClock aria-hidden="true" />原操作状态</CardTitle><CardDescription className="break-all font-mono text-xs">{task.operationID}</CardDescription></CardHeader><CardContent className="space-y-4"><p role="status" aria-live="polite" className="flex items-center gap-2 text-sm font-medium">{task.isRolledBack && <ShieldCheck aria-hidden="true" className="size-4" />}{stage === "rolling_back" ? "正在回滚，请等待完成；原子恢复阶段不会强行中断。" : task.isRolledBack ? rollbackResultMessage : task.status ? phaseLabelMap[task.status.phase ?? task.status.status] ?? task.status.status : "尚未核对原操作状态。"}</p>{task.status && <p className="text-sm text-muted-foreground">已处理 {task.status.progressCurrent}{task.status.progressTotal != null ? ` / ${task.status.progressTotal}` : ""}{task.status.errorCode ? ` · 错误代码：${task.status.errorCode}` : ""}</p>}<Button variant="outline" disabled={unavailable} onClick={() => void checkOriginal()}>{stage === "checking" ? "正在核对…" : "核对原操作状态"}</Button></CardContent></Card>}
    <section aria-labelledby="pending-routing-heading" aria-busy={isLoading}><h3 id="pending-routing-heading" className="mb-4 text-lg font-semibold">待完成的路由配置操作{hasLoaded && !listFailure ? `（${entryList.length}）` : ""}</h3><div className="space-y-4">
      {entryList.map((entry) => <Card key={entry.operation.operationId}><CardHeader><div className="flex flex-wrap items-center gap-2"><CardTitle>{toolLabel(entry.toolId)} · {entry.operationType === "routing_restore" ? "直连恢复中断" : "路由接管中断"}</CardTitle><Badge variant="outline">{phaseLabelMap[entry.operation.phase ?? entry.operation.status] ?? entry.operation.status}</Badge></div><CardDescription className="break-all font-mono text-xs">{entry.operation.operationId}</CardDescription></CardHeader><CardContent className="space-y-4"><p className="text-sm leading-6">{rollbackDescription(entry)}</p>{entry.operationType === "routing_restore" && !runtime?.listening && <p className="rounded-lg border bg-muted p-3 text-sm leading-6">{runtime ? "回环服务目前未监听。" : "回环服务监听状态未知。"}此回滚会回到路由配置，不表示工具可以直连使用。</p>}<details className="rounded-lg border p-3"><summary className="min-h-11 cursor-pointer content-center text-sm font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring">受影响文件（{entry.operation.files.length}）</summary><ul className="mt-3 space-y-3">{entry.operation.files.map((file) => <li key={file.pathId} className="space-y-1 text-sm"><p className="break-all font-medium">{file.pathId}</p><p className="text-muted-foreground">{fileStateLabelMap[file.state] ?? file.state}</p><p className="break-all font-mono text-xs text-muted-foreground">当前哈希：{file.actualHash ?? "暂不可读"}</p></li>)}</ul></details><Button variant="destructive" disabled={unavailable || isLoading || Boolean(listFailure) || task?.operationID === entry.operation.operationId && task.isRolledBack} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation(entry); }}><Undo2 aria-hidden="true" />回滚到操作前配置</Button></CardContent></Card>)}
      {hasLoaded && !isLoading && !listFailure && entryList.length === 0 && <Card><CardContent className="py-8 text-center"><ShieldCheck aria-hidden="true" className="mx-auto mb-3 size-7 text-muted-foreground" /><p className="font-medium">没有路由配置待完成记录</p><p className="mt-2 text-sm text-muted-foreground">可返回本地路由查看当前监听状态。</p></CardContent></Card>}
      {isLoading && <p role="status" aria-live="polite" className="text-sm text-muted-foreground">正在读取实际恢复记录…</p>}
    </div></section>
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open) setConfirmation(undefined); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }} className="max-h-[90dvh] overflow-y-auto"><DialogHeader><DialogTitle>确认回滚原操作</DialogTitle><DialogDescription>{confirmation && rollbackDescription(confirmation)}</DialogDescription></DialogHeader>{confirmation && <div className="space-y-3 text-sm"><p>{toolLabel(confirmation.toolId)} · {confirmation.operationType === "routing_restore" ? "回到路由配置" : "回到接管前配置"}</p><p className="break-all font-mono text-xs">{confirmation.operation.operationId}</p><p className="leading-6 text-muted-foreground">外部修改或加密恢复点不可用时会停止，并保留待完成记录。请等待回滚结果后再离开。</p></div>}<DialogFooter><Button variant="outline" onClick={() => setConfirmation(undefined)}>取消</Button><Button variant="destructive" disabled={unavailable || Boolean(listFailure)} onClick={() => { if (confirmation) void rollback(confirmation); }}>确认回滚</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
