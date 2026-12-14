import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type SessionIndexRequest, type SessionIndexTaskView } from "../api";
import { indexOperationIDPattern, indexTerminalStatusList, indexToolList, validateIndexResult, validateIndexTask } from "../lib/session-index";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Progress } from "./ui/progress";

const statusLabelMap: Record<string, string> = { accepted: "已接受", running: "索引中", cancel_requested: "已请求取消", completed: "本批已提交", failed: "本批失败", cancelled: "本批已取消" };

export function SessionIndexPage({ connected, busy, onBusyChange, onDirty, onLeave, onBack }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onLeave: (action: () => void) => void; onBack: () => void }) {
  const [searchParams, setSearchParams] = useSearchParams();
  const filePath = searchParams.get("filePath") ?? "";
  const toolValue = searchParams.get("toolId") ?? "";
  const toolID = indexToolList.find(item => item === toolValue);
  const operationID = searchParams.get("operationId") ?? "";
  const sourceValid = Boolean(filePath && filePath.length <= 4096 && !/[\r\n\u0000]/.test(filePath) && toolID && searchParams.getAll("filePath").length === 1 && searchParams.getAll("toolId").length === 1 && searchParams.getAll("operationId").length <= 1);
  const [task, setTask] = useState<SessionIndexTaskView>();
  const [latestTask, setLatestTask] = useState<SessionIndexTaskView>();
  const [isLoading, setIsLoading] = useState(true);
  const [isRunning, setIsRunning] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const [notice, setNotice] = useState("");
  const [failure, setFailure] = useState("");
  const [statusFailure, setStatusFailure] = useState("");
  const [reloadVersion, setReloadVersion] = useState(0);
  const mountedRef = useRef(false);
  const runningRef = useRef(false);
  const runVersionRef = useRef(0);
  const stopRef = useRef(false);
  const activeOperationIDRef = useRef("");
  const queryRef = useRef(searchParams);
  const onBusyChangeRef = useRef(onBusyChange);
  queryRef.current = searchParams; onBusyChangeRef.current = onBusyChange;
  useEffect(() => {
    mountedRef.current = true;
    setIsRunning(false);
    return () => {
      mountedRef.current = false; stopRef.current = true; runVersionRef.current += 1;
      if (runningRef.current) onBusyChangeRef.current(false);
      runningRef.current = false;
    };
  }, [connected, filePath, toolID]);
  useEffect(() => { onDirty(confirmed); return () => onDirty(false); }, [confirmed, onDirty]);
  useEffect(() => { setConfirmed(false); setIsCancelling(false); }, [filePath, toolValue, operationID]);
  useEffect(() => { setNotice(""); }, [filePath, toolValue]);
  useEffect(() => {
    let current = true;
    setLatestTask(undefined); setTask(undefined); setFailure(""); setIsLoading(true);
    if (!connected || !sourceValid || !toolID) { setIsLoading(false); return () => { current = false; }; }
    void (async () => {
      try { const view = await api.sessionIndexLatest(toolID, filePath); if (view) validateIndexTask(view, filePath, toolID); if (current) setLatestTask(view ?? undefined); }
      catch (error) { if (current) setFailure("最近索引任务未确认：" + errorMessage(error)); }
      finally { if (current) setIsLoading(false); }
    })();
    return () => { current = false; };
  }, [connected, filePath, toolID, sourceValid, reloadVersion]);
  useEffect(() => {
    let current = true; let timer: ReturnType<typeof setTimeout> | undefined;
    setTask(undefined); setStatusFailure("");
    if (!connected || !sourceValid || !operationID || !toolID) return () => { current = false; };
    if (!indexOperationIDPattern.test(operationID)) { setStatusFailure("索引操作 ID 无效。"); return () => { current = false; }; }
    const read = async () => {
      try {
        const view = validateIndexTask(await api.sessionIndexStatus(operationID), filePath, toolID, operationID);
        if (!current) return;
        setTask(view); setLatestTask(previous => previous?.request.operationId === view.request.operationId ? view : previous); setStatusFailure("");
        if (!indexTerminalStatusList.includes(view.status.status)) timer = setTimeout(() => void read(), 750);
      } catch (error) {
        if (!current) return;
        if (runningRef.current && activeOperationIDRef.current === operationID) timer = setTimeout(() => void read(), 750);
        else setStatusFailure("原批次状态未确认：" + errorMessage(error) + "。重新读取不会重新索引。");
      }
    };
    void read();
    return () => { current = false; if (timer) clearTimeout(timer); };
  }, [connected, sourceValid, filePath, toolID, operationID, reloadVersion]);
  const recordOperation = (id: string) => { const query = new URLSearchParams(queryRef.current); query.set("operationId", id); setSearchParams(query, { replace: true, state: { navigationIntent: "record-operation" } }); };
  const latestActive = Boolean(latestTask && !indexTerminalStatusList.includes(latestTask.status.status));
  const taskActive = Boolean(task && !indexTerminalStatusList.includes(task.status.status));
  const hasBlockingLatest = Boolean(latestTask && latestTask.request.operationId !== operationID && latestActive);
  const canStart = connected && !busy && !isRunning && !isLoading && sourceValid && !failure && !statusFailure && !hasBlockingLatest && !taskActive && (!operationID || Boolean(task));
  const retryOriginal = Boolean(task && !task.result && task.status.status === "failed");
  const resultStatus = task?.result?.status;
  const nextBatchLabel = resultStatus === "error" ? "解析失败，已停止后续批次" : resultStatus === "missing" ? "来源缺失，请重新发现" : task?.status.status === "cancelled" ? "已取消，需重新确认" : task?.status.status === "failed" ? "本批失败，需核对后重试" : task?.result ? task.result.hasMore ? "需要明确继续" : "无待处理完整批次" : "等待原批次终态";
  const canWrite = canStart && (!operationID || retryOriginal || task?.status.status === "cancelled" || task?.result?.hasMore || task?.result?.status === "error");
  const start = async () => {
    if (!canWrite || !confirmed || !toolID || runningRef.current) return;
    const runVersion = ++runVersionRef.current;
    runningRef.current = true; stopRef.current = false; setIsRunning(true); onBusyChangeRef.current(true); setFailure(""); setNotice("");
    let nextOperationID = retryOriginal ? operationID : crypto.randomUUID();
    let addedCount = 0;
    let previousOffset = task?.result?.byteOffset;
    try {
      do {
        activeOperationIDRef.current = nextOperationID;
        recordOperation(nextOperationID); setConfirmed(false);
        const request: SessionIndexRequest = { operationId: nextOperationID, toolId: toolID, relativePath: filePath, confirm: true };
        const result = validateIndexResult(await api.indexSession(request), nextOperationID, filePath);
        if (!mountedRef.current || runVersion !== runVersionRef.current) return;
        const view = validateIndexTask(await api.sessionIndexStatus(nextOperationID), filePath, toolID, nextOperationID);
        const receipt = view.result;
        if (!receipt || receipt.operationId !== result.operationId || receipt.filePath !== result.filePath || receipt.status !== result.status || receipt.indexedMessageCount !== result.indexedMessageCount || receipt.byteOffset !== result.byteOffset || receipt.hasMore !== result.hasMore || (receipt.errorOffset ?? null) !== (result.errorOffset ?? null)) throw Error("索引返回结果与持久收据不一致。");
        if (!mountedRef.current || runVersion !== runVersionRef.current) return;
        setTask(view); setLatestTask(view); addedCount += result.indexedMessageCount;
        if (result.status === "error" || result.status === "missing") {
          setNotice("");
          break;
        }
        // 控制记录可能推进游标却不生成消息；只有游标与事件均无进展才等待末行。
        const stalled = result.indexedMessageCount === 0 && (result.byteOffset === 0 || result.byteOffset === previousOffset);
        previousOffset = result.byteOffset;
        if (stopRef.current || !result.hasMore || stalled) {
          setNotice(stopRef.current ? "已停止后续批次；已提交索引保持不变。" : result.hasMore ? "日志末行尚未完整写入，请等待工具保存后明确继续。" : "当前日志索引完成。本轮提交 " + addedCount + " 条事件。");
          break;
        }
        nextOperationID = crypto.randomUUID();
      } while (!stopRef.current);
    } catch (error) {
      if (!mountedRef.current || runVersion !== runVersionRef.current) return;
      // 失败调用可能已提交有效前缀，只查询原收据，不因异常自动重发。
      let view: SessionIndexTaskView | undefined;
      try { view = validateIndexTask(await api.sessionIndexStatus(nextOperationID), filePath, toolID, nextOperationID); }
      catch { /* 无法核对时保留原操作 ID，交由显式重新读取。 */ }
      if (!mountedRef.current || runVersion !== runVersionRef.current) return;
      if (view) { setTask(view); setLatestTask(view); }
      if (view?.result?.status === "error" || view?.result?.status === "missing") setNotice("");
      else if (view?.status.status === "cancelled") setNotice("原批次已确认取消；已停止后续批次，既有提交保持不变。");
      else if (view?.status.status === "failed") setNotice("原批次已确认失败；已停止后续批次。请核对错误码后明确重试，不会自动重发。");
      else if (view?.result) setNotice("原批次提交已核实；已停止自动续批。请核对原收据，后续扫描仍需明确确认。");
      else setNotice("索引结果尚需核对：" + errorMessage(error) + "。已停止自动续批，请读取原操作；不会自动重发。");
      setReloadVersion(value => value + 1);
    } finally {
      if (mountedRef.current && runVersion === runVersionRef.current) { runningRef.current = false; setIsRunning(false); onBusyChangeRef.current(false); }
    }
  };
  const cancel = async () => {
    stopRef.current = true;
    if (isCancelling || !toolID) return;
    const runVersion = runVersionRef.current;
    const id = runningRef.current ? activeOperationIDRef.current : operationID;
    if (!indexOperationIDPattern.test(id)) return;
    setIsCancelling(true);
    try {
      const view = validateIndexTask(await api.sessionIndexStatus(id), filePath, toolID, id);
      if (!mountedRef.current || runVersion !== runVersionRef.current || queryRef.current.get("filePath") !== filePath || queryRef.current.get("toolId") !== toolID || queryRef.current.get("operationId") !== id) return;
      if (!view.status.cancellable || view.status.cancelRequested) { setNotice("已停止后续批次，当前提交将按原子边界完成。"); return; }
      const status = await api.cancelOperation(id);
      if (status.operationId !== id || status.operationKind !== "session_index" || status.ownerKind !== "session" || status.ownerId != null) throw Error("取消索引任务归属不一致。");
      if (mountedRef.current && runVersion === runVersionRef.current && queryRef.current.get("filePath") === filePath && queryRef.current.get("toolId") === toolID && queryRef.current.get("operationId") === id) setReloadVersion(value => value + 1);
    }
    catch (error) { if (mountedRef.current && runVersion === runVersionRef.current && queryRef.current.get("filePath") === filePath && queryRef.current.get("toolId") === toolID && queryRef.current.get("operationId") === id) setNotice("取消未确认：" + errorMessage(error) + "。后续批次已停止。"); }
    finally { if (mountedRef.current && runVersion === runVersionRef.current && queryRef.current.get("filePath") === filePath && queryRef.current.get("toolId") === toolID && queryRef.current.get("operationId") === id) setIsCancelling(false); }
  };
  const reload = () => onLeave(() => { setConfirmed(false); setReloadVersion(value => value + 1); });
  const beginNew = () => onLeave(() => { const query = new URLSearchParams(searchParams); query.delete("operationId"); setConfirmed(false); setNotice(""); setReloadVersion(value => value + 1); setSearchParams(query); });
  return <section className="space-y-5 [--destructive:oklch(0.52_0.245_27.325)] dark:[--destructive:oklch(0.80_0.191_22.216)]">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">会话日志索引</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">逐批写入本地索引；原始日志始终只读。重新进入只查看任务，确认后才继续。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-11" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回会话列表</Button><Button variant="outline" className="min-h-11" disabled={busy || !connected || isLoading} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新读取</Button></div></div>
    {!sourceValid && <Alert variant="destructive"><AlertTitle>索引来源无效</AlertTitle><AlertDescription className="text-destructive">请从会话日志文件列表选择已核实的工具和来源。</AlertDescription></Alert>}
    {!connected && <Alert><AlertTitle>后端未连接</AlertTitle><AlertDescription>请连接桌面后端后再读取索引状态。</AlertDescription></Alert>}
    {(failure || statusFailure) && <Alert variant="destructive"><AlertTitle>索引状态未确认</AlertTitle><AlertDescription className="break-all text-destructive">{failure || statusFailure}</AlertDescription></Alert>}
    {notice && <Alert><AlertTitle>索引提示</AlertTitle><AlertDescription>{notice}</AlertDescription></Alert>}
    {resultStatus === "error" && <Alert variant="destructive"><AlertTitle>日志解析失败</AlertTitle><AlertDescription className="text-destructive">已保留有效前缀，提交至字节偏移 {task?.result?.byteOffset}；错误位于字节偏移 {task?.result?.errorOffset}。后续批次已停止，请修复来源后重新确认继续，不会自动重发。</AlertDescription></Alert>}
    {resultStatus === "missing" && <Alert variant="destructive"><AlertTitle>日志来源缺失</AlertTitle><AlertDescription className="text-destructive">本批收据报告来源缺失，不能确认当前日志索引完成。请返回日志列表重新发现来源；既有索引保持不变。</AlertDescription></Alert>}
    <Card><CardHeader><CardTitle>索引来源</CardTitle><CardDescription className="break-all font-mono">{filePath || "未选择文件"}</CardDescription></CardHeader><CardContent><p className="text-sm">工具：{toolID ?? "不支持"}</p><p className="mt-2 text-sm leading-6 text-muted-foreground">支持范围沿用已核实的 CLI 版本和原生日志格式。每批原子提交，取消不会撤回已经提交的消息或用量；格式错误保留有效前缀与错误偏移。</p>{isLoading && <p className="mt-3 text-sm" role="status">正在读取最近任务…</p>}{latestTask && latestTask.request.operationId !== operationID && <div className="mt-4 space-y-2"><p className="text-sm">最近批次：{statusLabelMap[latestTask.status.status]}</p><Button variant="outline" className="min-h-11" disabled={busy} onClick={() => onLeave(() => recordOperation(latestTask.request.operationId))}>查看最近原批次</Button></div>}<label className="mt-5 flex min-h-11 cursor-pointer items-center gap-3 text-sm"><Checkbox checked={confirmed} disabled={!canWrite} onCheckedChange={value => setConfirmed(value === true)} />确认读取此日志并更新本地索引，连续处理至当前末尾</label><Button className="mt-3 min-h-11" disabled={!canWrite || !confirmed} onClick={() => void start()}>{retryOriginal ? "重试原批次" : operationID ? "继续索引" : "开始索引"}</Button>{canStart && task?.status.status === "completed" && resultStatus === "indexed" && <Button variant="outline" className="ml-3 mt-3 min-h-11" onClick={beginNew}>准备重新扫描</Button>}</CardContent></Card>
    {(task || operationID) && <Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>原批次状态</CardTitle>{task && <Badge variant="outline">{statusLabelMap[task.status.status]}</Badge>}</div><CardDescription className="break-all font-mono">{operationID}</CardDescription></CardHeader><CardContent>{(isRunning || taskActive) && <div className="mb-4 space-y-2"><Progress aria-label="会话索引批次进度" /><p className="text-sm text-muted-foreground">批次处理期间保留原操作 ID；提交完成后核对收据。</p></div>}{task && <><dl className="grid gap-4 text-sm sm:grid-cols-3"><div><dt className="text-muted-foreground">本批新增事件</dt><dd className="mt-1 font-semibold">{task.result?.indexedMessageCount ?? "尚未确认"}</dd></div><div><dt className="text-muted-foreground">已提交字节偏移</dt><dd className="mt-1 font-semibold">{task.result?.byteOffset ?? "尚未确认"}</dd></div><div><dt className="text-muted-foreground">下一批</dt><dd className="mt-1 font-semibold">{nextBatchLabel}</dd></div></dl>{task.result?.errorOffset != null && <p className="mt-4 text-sm">解析错误偏移：{task.result.errorOffset}</p>}{task.status.errorCode && <p className="mt-4 break-all text-sm">错误码：{task.status.errorCode}</p>}</>}{(isRunning || task?.status.cancellable) && <Button variant="outline" className="mt-4 min-h-11" disabled={isCancelling || task?.status.cancelRequested} onClick={() => void cancel()}>{isRunning ? "停止后续批次并尝试取消当前批次" : "取消原批次"}</Button>}</CardContent></Card>}
  </section>;
}
