import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type CliBatchView, type CliExecutable, type Page } from "../api";
import { cliTaskIDPattern } from "../lib/cli-task";
import { validateCliBatch } from "../lib/cli-batch";
import { formatUTC } from "../lib/time";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Progress } from "./ui/progress";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";

const toolList: CliExecutable[] = ["claude_code", "codex", "gemini_cli"];
const toolLabelMap = { claude_code: "Claude Code", codex: "Codex", gemini_cli: "Gemini CLI" };
const statusLabelMap: Record<string, string> = { running: "执行中", accepted: "待确认升级", cancel_requested: "正在取消", recovery_required: "需要恢复", failed: "存在未完成项", completed: "全部完成", cancelled: "已取消", pending_review: "待审查", ready: "可升级", up_to_date: "无需升级", unsupported: "尚不支持" };
const pendingStatusList = ["accepted", "running", "cancel_requested", "recovery_required"];
type Action = "review" | "start" | "resume" | "cancel";

export function CliBatchPage({ connected, busy, onBusyChange, onDirty, onBack }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void }) {
  const [query, setQuery] = useSearchParams();
  const operationID = (query.get("operationId") ?? "").toLowerCase();
  const hasOperation = query.has("operationId");
  const isValidAddress = !hasOperation || query.getAll("operationId").length === 1 && cliTaskIDPattern.test(operationID);
  const [selectedToolList, setSelectedToolList] = useState<CliExecutable[]>([]);
  const [selected, setSelected] = useState<CliBatchView>();
  const [history, setHistory] = useState<Page<CliBatchView>>();
  const [pendingOnly, setPendingOnly] = useState(false);
  const [notice, setNotice] = useState("");
  const [statusError, setStatusError] = useState("");
  const [historyError, setHistoryError] = useState("");
  const [isLoading, setIsLoading] = useState(false);
  const [isHistoryLoading, setIsHistoryLoading] = useState(false);
  const [reloadVersion, setReloadVersion] = useState(0);
  const [action, setAction] = useState<Action>();
  const [confirmation, setConfirmation] = useState<{ kind: Exclude<Action, "review">; view: CliBatchView }>();
  const [now, setNow] = useState(Date.now());
  const generationRef = useRef(0);
  const epochRef = useRef(0);
  const historyEpochRef = useRef(0);
  const historyLoadingRef = useRef(false);
  const mutationRef = useRef(false);
  const taskRef = useRef<CliBatchView | undefined>(undefined);
  const requestRef = useRef<{ operationId: string; executableList: CliExecutable[] } | undefined>(undefined);
  const locked = busy || Boolean(action);
  const operation = selected?.operation;
  const isActive = operation && ["running", "cancel_requested"].includes(operation.status);
  const readyList = selected?.itemList.filter(item => item.status === "ready") ?? [];
  const expired = readyList.some(item => !item.task || now >= item.task.reviewExpiresAt);

  useEffect(() => () => { generationRef.current += 1; epochRef.current += 1; historyEpochRef.current += 1; }, []);
  useEffect(() => { onDirty(!hasOperation && selectedToolList.length > 0); return () => onDirty(false); }, [hasOperation, selectedToolList, onDirty]);
  useEffect(() => {
    let disposed = false; let timer: ReturnType<typeof setTimeout> | undefined;
    if (taskRef.current?.operation.operationId !== operationID) taskRef.current = undefined;
    setSelected(undefined); setConfirmation(undefined); setStatusError("");
    if (!connected || !hasOperation || !isValidAddress) { setIsLoading(false); return; }
    setIsLoading(true);
    const poll = async () => {
      const epoch = ++epochRef.current;
      try {
        const view = await api.cliBatchStatus(operationID);
        if (disposed || epoch !== epochRef.current || mutationRef.current) return;
        validateCliBatch(view, operationID, taskRef.current);
        const request = requestRef.current;
        if (request?.operationId === operationID && (view.itemList.length !== request.executableList.length || view.itemList.some((item, index) => item.executable !== request.executableList[index]))) throw Error("批次工具顺序与原请求不同。");
        taskRef.current = view; setSelected(view); setStatusError(""); setNow(Date.now());
        if (["running", "cancel_requested", "accepted"].includes(view.operation.status)) timer = setTimeout(() => void poll(), 1200);
      } catch (error) { if (!disposed && epoch === epochRef.current && !mutationRef.current) { setSelected(undefined); setConfirmation(undefined); setStatusError(errorMessage(error)); } }
      finally { if (!disposed && epoch === epochRef.current) setIsLoading(false); }
    };
    timer = setTimeout(() => void poll(), mutationRef.current ? 250 : 0);
    return () => { disposed = true; epochRef.current += 1; if (timer) clearTimeout(timer); };
  }, [connected, hasOperation, isValidAddress, operationID, reloadVersion]);
  useEffect(() => { const timer = setInterval(() => setNow(Date.now()), 1000); return () => clearInterval(timer); }, []);
  useEffect(() => {
    const epoch = ++historyEpochRef.current;
    setHistory(undefined); setHistoryError(""); historyLoadingRef.current = false;
    if (!connected || hasOperation) { setIsHistoryLoading(false); return; }
    setIsHistoryLoading(true); historyLoadingRef.current = true;
    void (async () => {
      try { const page = await api.cliBatchList(null, pendingOnly); validateHistory(page); if (epoch === historyEpochRef.current) setHistory(page); }
      catch (error) { if (epoch === historyEpochRef.current) setHistoryError(errorMessage(error)); }
      finally { if (epoch === historyEpochRef.current) { setIsHistoryLoading(false); historyLoadingRef.current = false; } }
    })();
    return () => { historyEpochRef.current += 1; };
  }, [connected, hasOperation, pendingOnly, reloadVersion]);

  function validateHistory(page: Page<CliBatchView>, previous?: Page<CliBatchView>) {
    if (!page || !Array.isArray(page.items) || page.items.length > 20 || typeof page.hasMore !== "boolean" || page.hasMore && (page.items.length !== 20 || page.nextCursor !== page.items[page.items.length - 1]?.operation.operationId) || !page.hasMore && page.nextCursor != null) throw Error("CLI 批次列表游标无效。");
    const idSet = new Set(previous?.items.map(view => view.operation.operationId));
    for (const view of page.items) { validateCliBatch(view, view.operation.operationId); if (idSet.has(view.operation.operationId)) throw Error("批次列表包含重复记录。"); if (pendingOnly && !pendingStatusList.includes(view.operation.status)) throw Error("待处理批次包含已终止记录，请刷新列表。"); idSet.add(view.operation.operationId); }
  }
  const loadMore = async () => {
    if (!connected || !history?.nextCursor || historyLoadingRef.current || locked) return;
    const epoch = historyEpochRef.current; setIsHistoryLoading(true); historyLoadingRef.current = true; setHistoryError("");
    try { const page = await api.cliBatchList(history.nextCursor, pendingOnly); validateHistory(page, history); if (epoch === historyEpochRef.current) setHistory({ ...page, items: [...history.items, ...page.items] }); }
    catch (error) { if (epoch === historyEpochRef.current) setHistoryError(errorMessage(error)); }
    finally { if (epoch === historyEpochRef.current) { setIsHistoryLoading(false); historyLoadingRef.current = false; } }
  };
  const mutate = async (kind: Action) => {
    if (!connected || locked || mutationRef.current || !isValidAddress) return;
    const original = selected;
    if (kind === "review" ? hasOperation || !selectedToolList.length : !original || isLoading || Boolean(statusError)) return;
    if (kind !== "review" && (confirmation?.kind !== kind || confirmation.view.operation.operationId !== operationID || confirmation.view.operation.status !== operation?.status || confirmation.view.operation.cancelRequested !== operation?.cancelRequested || kind === "start" && (operation?.status !== "accepted" || expired) || kind === "resume" && (operation?.status !== "recovery_required" || operation.cancelRequested) || kind === "cancel" && (!operation?.cancellable && !["recovery_required", "cancel_requested"].includes(operation?.status ?? "") || operation?.cancelRequested && !["recovery_required", "cancel_requested"].includes(operation.status)))) { setConfirmation(undefined); return; }
    const generation = generationRef.current;
    const id = kind === "review" ? crypto.randomUUID() : operationID;
    const request = { operationId: id, executableList: [...selectedToolList] };
    if (kind === "review") {
      requestRef.current = request; onDirty(false);
      const next = new URLSearchParams(query); next.set("operationId", id);
      setQuery(next, { replace: true, state: { navigationIntent: "record-operation" } });
    }
    mutationRef.current = true; epochRef.current += 1; setAction(kind); setConfirmation(undefined); onBusyChange(true); setNotice(""); setStatusError("");
    try {
      let view: CliBatchView;
      if (kind === "review") view = await api.cliBatchReview(request);
      else if (kind === "cancel") view = await api.cliBatchCancel(id);
      else { if (!original) return; view = await api.cliBatchStart({ operationId: id, expectedRevision: original.revision, confirm: true }, kind === "resume"); }
      if (generation !== generationRef.current) return;
      validateCliBatch(view, id, original);
      if (kind === "review" && (view.itemList.length !== request.executableList.length || view.itemList.some((item, index) => item.executable !== request.executableList[index]))) throw Error("审查结果与原工具顺序不同。");
      taskRef.current = view; setSelected(view);
      setNotice(kind === "cancel" ? "取消意图已登记，等待当前任务的安全边界。" : kind === "review" ? "批次已登记；审查完成后还需确认升级。" : "已交给后台串行处理，可离开页面后查看原批次。");
    } catch (error) {
      if (generation === generationRef.current) { setSelected(undefined); setNotice(errorMessage(error) + "（操作 ID：" + id + "）。只重读原批次，不自动重发；若从未登记成功，可返回创建新批次。"); }
    } finally {
      mutationRef.current = false;
      if (generation === generationRef.current) { setAction(undefined); onBusyChange(false); setReloadVersion(version => version + 1); }
    }
  };

  return <div className="max-w-5xl space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3"><div><h2 className="text-2xl font-semibold">CLI 批量升级</h2><p className="mt-2 max-w-3xl text-sm leading-6 text-muted-foreground">先审查，再确认，逐工具保存结果。运行任务不因离页取消；中断后从原批次核对恢复。</p></div><Button variant="outline" disabled={locked} onClick={onBack}><ArrowLeft aria-hidden="true" />返回 CLI 管理</Button></div>
    {!connected && <Alert><AlertTitle>尚未连接桌面程序</AlertTitle><AlertDescription>连接本地数据库后读取批次或审查升级。</AlertDescription></Alert>}
    {!isValidAddress && <Alert><AlertTitle>批次地址无效</AlertTitle><AlertDescription>操作 ID 必须是单个 UUID v4，请从历史记录重新打开。</AlertDescription></Alert>}
    {notice && <Alert aria-live="polite"><AlertTitle>批次反馈</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    {!hasOperation ? <>
      <Card><CardHeader><CardTitle>选择待审查工具</CardTitle><CardDescription>当前仅支持 Windows x86_64 受管 Codex。Claude Code 和 Gemini CLI 将逐项显示尚不支持；不会执行外部包管理器或接管 PATH 安装。</CardDescription></CardHeader><CardContent className="space-y-4"><fieldset disabled={!connected || locked} className="space-y-2"><legend className="sr-only">CLI 工具</legend>{toolList.map(tool => <label key={tool} className="flex min-h-14 cursor-pointer items-center gap-4 rounded-lg border px-4 py-3"><Checkbox aria-label={toolLabelMap[tool]} checked={selectedToolList.includes(tool)} onCheckedChange={checked => setSelectedToolList(current => toolList.filter(item => item === tool ? checked === true : current.includes(item)))} /><span className="flex-1 text-sm font-medium">{toolLabelMap[tool]}</span><Badge variant="secondary">{tool === "codex" ? "受管升级" : "尚不支持"}</Badge></label>)}</fieldset><Button disabled={!connected || locked || !selectedToolList.length} onClick={() => void mutate("review")}>{action === "review" ? "正在登记…" : "审查所选工具（" + selectedToolList.length + "）"}</Button></CardContent></Card>
      <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><div><CardTitle>批次历史</CardTitle><CardDescription className="mt-2">重新打开和刷新只读取持久状态。</CardDescription></div><div className="flex flex-wrap gap-2"><Button variant="outline" disabled={!connected || locked} aria-pressed={pendingOnly} onClick={() => { historyEpochRef.current += 1; setHistory(undefined); setHistoryError(""); setPendingOnly(value => !value); }}>{pendingOnly ? "查看全部批次" : "只看待处理"}</Button><Button variant="outline" disabled={!connected || locked || isHistoryLoading} onClick={() => setReloadVersion(version => version + 1)}><RefreshCw aria-hidden="true" />刷新批次列表</Button></div></div></CardHeader><CardContent className="space-y-3" aria-busy={isHistoryLoading}>{historyError && <Alert><AlertTitle>批次历史暂不可读</AlertTitle><AlertDescription>{historyError}</AlertDescription></Alert>}{isHistoryLoading && <p role="status" className="text-sm text-muted-foreground">正在读取记录…</p>}{history?.items.length === 0 && <p className="rounded-lg border border-dashed p-6 text-sm text-muted-foreground">{pendingOnly ? "暂无待处理批次，可查看全部批次。" : "暂无批次记录，选择工具后开始审查。"}</p>}<ul className="space-y-2" aria-label="批次历史">{history?.items.map(view => <li key={view.operation.operationId} className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg border p-3"><div className="min-w-0 flex-1 basis-48"><p className="text-sm font-medium">{view.itemList.map(item => toolLabelMap[item.executable]).join("、")} · {statusLabelMap[view.operation.status]}</p><p className="mt-1 break-all font-mono text-xs text-muted-foreground">{view.operation.operationId}</p></div><Button variant="outline" disabled={!connected || locked} onClick={() => setQuery({ operationId: view.operation.operationId })} aria-label={"查看批次 " + view.operation.operationId}>查看批次</Button></li>)}</ul>{history?.hasMore && <Button variant="outline" disabled={locked || isHistoryLoading} onClick={() => void loadMore()}>加载更多批次</Button>}</CardContent></Card>
    </> : isValidAddress && <Card><CardHeader><CardTitle>原批次状态</CardTitle><CardDescription className="break-all font-mono">操作 ID：{operationID}</CardDescription></CardHeader><CardContent className="space-y-4" aria-busy={isLoading}>
      {isLoading && <p role="status" className="text-sm text-muted-foreground">正在读取原批次…</p>}{statusError && <Alert><AlertTitle>原批次暂不可读</AlertTitle><AlertDescription className="break-words">{statusError}</AlertDescription></Alert>}
      {selected && operation && <><div className="flex flex-wrap items-center justify-between gap-3"><p className="text-sm">阶段：{selected.stage === "review" ? "审查版本" : "确认后执行"}</p><Badge variant="secondary">{statusLabelMap[operation.status]}</Badge></div><Progress value={operation.progressCurrent / selected.itemList.length * 100} aria-label="批次已处理工具比例" /><p role="status" className="text-sm leading-6 text-muted-foreground">{isActive ? operation.cancelRequested ? "正在等待安全取消；原子选用不会被强行中断。" : "后台正在处理，可离开此页面；退出前请等待任务完成或取消。" : operation.status === "completed" ? "各项均已完成升级或经审查无需升级。历史结果不代表当前选用状态。" : operation.status === "accepted" ? "审查已完成，可确认执行可升级项。未支持项仍会保留。" : operation.status === "recovery_required" ? "中断依据已保留，继续前会核对原计划；已完成项不会再次执行。" : "查看逐项结果；未成功项不会算作升级完成。"}</p>
      <ul className="space-y-3" aria-label="批次逐项结果">{selected.itemList.map(item => <li key={item.operationId} className="min-w-0 space-y-2 rounded-lg border p-4"><div className="flex flex-wrap justify-between gap-2"><h3 className="font-medium">{toolLabelMap[item.executable]}</h3><Badge variant="secondary">{statusLabelMap[item.status]}</Badge></div><p className="break-all font-mono text-xs leading-5 text-muted-foreground">子任务 ID：{item.operationId}</p>{item.errorCode && <p className="text-sm">错误码：{item.errorCode}{item.status === "unsupported" ? " · 当前工具或平台尚未开放受管升级。" : " · 原计划和恢复依据保留，请核对后处理。"}</p>}{item.noUpdate && <p className="text-sm leading-6">当前声明 {item.noUpdate.currentVersion} · 官方 latest {item.noUpdate.latestVersion} · 核对时间 {formatUTC(item.noUpdate.checkedAt)}。仅代表该次审查。</p>}{item.task && <><p className="text-sm">当前声明 {item.task.currentDeclaredVersion} → 目标 {item.task.release.version} · Windows x86_64</p><p className="text-sm text-muted-foreground">官方来源 github.com/openai/codex · 审查有效期 {formatUTC(item.task.reviewExpiresAt)}</p><details><summary className="min-h-11 cursor-pointer py-3 text-sm font-medium">查看冻结发行清单与子任务状态</summary><p className="mb-2 text-sm">状态：{statusLabelMap[item.task.operation.status] ?? item.task.operation.status} · 已接收/核对 {item.task.operation.progressCurrent.toLocaleString()} 字节</p><ul className="space-y-2">{item.task.release.artifactList.map(artifact => <li key={artifact.kind} className="break-all font-mono text-xs leading-5">{artifact.kind} · {artifact.size.toLocaleString()} 字节<br />SHA256 {artifact.sha256}</li>)}</ul></details></>}</li>)}</ul>
      {expired && operation.status === "accepted" && <Alert><AlertTitle>升级审查已到期</AlertTitle><AlertDescription>请取消原批次并重新审查，过期清单不能授权升级。</AlertDescription></Alert>}
      <div className="flex flex-wrap gap-2">{operation.status === "accepted" && <Button disabled={locked || isLoading || expired || !readyList.length} onClick={() => setConfirmation({ kind: "start", view: selected })}>核对并开始批量升级</Button>}{operation.status === "recovery_required" && !operation.cancelRequested && <Button disabled={locked || isLoading} onClick={() => setConfirmation({ kind: "resume", view: selected })}>{selected.stage === "review" ? "核对并继续原审查" : "核对并继续原升级"}</Button>}{(operation.cancellable && !operation.cancelRequested || ["recovery_required", "cancel_requested"].includes(operation.status)) && <Button variant="destructive" disabled={locked || isLoading} onClick={() => setConfirmation({ kind: "cancel", view: selected })}>{operation.status === "cancel_requested" ? "核对并完成取消" : "取消批次"}</Button>}</div></>}
      <div className="flex flex-wrap gap-2"><Button variant="outline" disabled={!connected || locked || isLoading} onClick={() => setReloadVersion(version => version + 1)}><RefreshCw aria-hidden="true" />重新读取原批次</Button><Button variant="outline" disabled={locked} onClick={() => setQuery({})}>返回批次列表</Button></div>
    </CardContent></Card>}
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={open => { if (!open && !locked) setConfirmation(undefined); }}><DialogContent><DialogHeader><DialogTitle>{confirmation?.kind === "cancel" ? "确认取消批次" : confirmation?.kind === "resume" ? "确认继续原批次" : "确认批量升级"}</DialogTitle><DialogDescription>操作 ID：<span className="break-all font-mono">{operationID}</span></DialogDescription></DialogHeader><p className="text-sm leading-6">{confirmation?.kind === "cancel" ? "尚未执行的项目将停止；当前原子选用等待安全结束。已完成项与恢复依据保留。" : confirmation?.kind === "resume" && selected?.stage === "review" ? "继续原审查可能访问官方网络，但不会自动升级；完成审查后仍需确认。" : "仅串行处理原清单中的可升级项目，下载并核实官方三件套后才选用。不支持与失败项会明确保留，已完成项不会重做。"}</p><DialogFooter><Button variant="outline" disabled={locked} onClick={() => setConfirmation(undefined)}>返回核对</Button><Button disabled={locked || isLoading || !selected || confirmation?.kind === "start" && expired} onClick={() => confirmation && void mutate(confirmation.kind)}>{confirmation?.kind === "cancel" ? "确认取消" : confirmation?.kind === "resume" ? "确认继续" : "确认升级并选用"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
