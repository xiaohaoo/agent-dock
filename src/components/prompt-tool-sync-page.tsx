import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, FileText, RefreshCw } from "lucide-react";
import { api, errorMessage } from "../api";
import type { OperationStatusResponse, PromptSyncPreview, PromptSyncSelection, ToolPendingOperationView } from "../api";
import { PromptTargetPicker, promptTargetList } from "./prompt-target-picker";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Alert, AlertDescription } from "./ui/alert";
import { Progress } from "./ui/progress";

type Props = { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void };
type SyncTask = { operationID: string; status?: OperationStatusResponse; receipt?: string };
const uuidPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const hashPattern = /^[a-f0-9]{64}$/;
const terminalList = ["committed", "completed", "rolled_back", "not_published", "failed", "cancelled"];
const actionLabelMap = { add: "新增受管段落", update: "更新受管段落", remove: "移除受管段落", unchanged: "段落内容一致" };
const phaseLabelMap: Record<string, string> = { preparing: "准备加密恢复点", publishing: "原子发布文件", files_published: "核实文件并提交收据", completed: "操作已结束", recovery_required: "需要确认恢复", rolling_back: "正在恢复原文件" };

function checkStatus(status: OperationStatusResponse, operationID: string) {
  if (status.operationId !== operationID || status.operationKind !== "prompt_sync" || status.ownerKind !== "tool" || status.ownerId !== null) throw new Error("同步状态归属不符，请保留原操作 ID 重新核实。");
  return status;
}

export function PromptToolSyncPage({ connected, busy, onBusyChange, onDirty, onBack }: Props) {
  const [searchParams, setSearchParams] = useSearchParams();
  const target = promptTargetList.find((item) => item.selection.toolId === (searchParams.get("toolId") ?? "claude_code")) ?? promptTargetList[0];
  const selection: PromptSyncSelection = target.selection;
  const supportedTarget = !searchParams.has("toolId") || searchParams.get("toolId") === selection.toolId;
  const operationID = searchParams.get("operationId");
  const validTarget = supportedTarget && (!operationID || uuidPattern.test(operationID));
  const [preview, setPreview] = useState<PromptSyncPreview>();
  const [pendingList, setPendingList] = useState<ToolPendingOperationView[]>([]);
  const [task, setTask] = useState<SyncTask | undefined>(() => operationID && uuidPattern.test(operationID) ? { operationID } : undefined);
  const [notice, setNotice] = useState("");
  const [statusNotice, setStatusNotice] = useState("");
  const [missingRecord, setMissingRecord] = useState(false);
  const [working, setWorking] = useState(false);
  const [readReady, setReadReady] = useState(false);
  const [readRequest, setReadRequest] = useState(0);
  const [confirmation, setConfirmation] = useState<"publish" | "rollback">();
  const mountedRef = useRef(true);
  const activeRef = useRef(false);
  const generationRef = useRef(0);
  const taskRef = useRef(task);
  taskRef.current = task;
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const baseUnavailable = !connected || busy || working;
  const unavailable = baseUnavailable || !readReady;
  const status = task?.receipt ?? task?.status?.status;
  const unresolved = Boolean(task && !missingRecord && (!status || !terminalList.includes(status)));

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(Boolean(preview)); return () => onDirty(false); }, [preview, onDirty]);
  useEffect(() => { if (preview) headingRef.current?.focus(); }, [preview]);
  useEffect(() => {
    if (operationID === taskRef.current?.operationID || activeRef.current) return;
    setTask(operationID && uuidPattern.test(operationID) ? { operationID } : undefined);
    setMissingRecord(false); setStatusNotice(""); setPreview(undefined);
  }, [operationID]);
  useEffect(() => {
    if (!connected) { setReadReady(false); return; }
    let active = true;
    const generation = generationRef.current;
    setReadReady(false);
    void api.toolPendingOperations().then((entryList) => {
      if (active && generation === generationRef.current) { setPendingList(entryList.filter((entry) => entry.toolId === selection.toolId && ["prompt_tool_sync", "prompt_native_import"].includes(entry.operationType))); setReadReady(true); }
    }).catch((error: unknown) => { if (active && generation === generationRef.current) { setReadReady(false); setNotice(`待恢复操作读取失败：${errorMessage(error)}`); } });
    return () => { active = false; };
  }, [connected, selection.toolId, readRequest]);
  useEffect(() => {
    if (!connected || !task) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const current = checkStatus(await api.promptOperationStatus(task.operationID, selection, "tool_sync"), task.operationID);
        if (!active || taskRef.current?.operationID !== task.operationID) return;
        setTask((previous) => previous?.operationID === task.operationID ? { ...previous, status: current } : previous);
        setStatusNotice(""); setMissingRecord(false);
        if (terminalList.includes(current.status) || current.status === "recovery_required") return;
      } catch (error) {
        if (!active) return;
        setStatusNotice("状态暂不可用，请保留原操作 ID，刷新后核实。");
        if (!activeRef.current && typeof error === "object" && error !== null && "code" in error && error.code === "not_found") {
          setMissingRecord(true); setStatusNotice("未找到持久记录，尚不能认定同步成功；可以重新预览。"); return;
        }
      }
      if (active) timer = setTimeout(() => void poll(), 500);
    };
    timer = setTimeout(() => void poll(), working ? 150 : 0);
    return () => { active = false; clearTimeout(timer); };
  }, [connected, task?.operationID, working]);

  const start = (allowUnread = false) => {
    if ((allowUnread ? baseUnavailable : unavailable) || activeRef.current) return false;
    activeRef.current = true; generationRef.current += 1; setWorking(true); onBusyChange(true); setNotice(""); setStatusNotice(""); return true;
  };
  const finish = () => { activeRef.current = false; if (mountedRef.current) { setWorking(false); onBusyChange(false); } };
  const refreshStatus = async (current: SyncTask) => {
    const persisted = checkStatus(await api.promptOperationStatus(current.operationID, selection, "tool_sync"), current.operationID);
    if (mountedRef.current && taskRef.current?.operationID === current.operationID) {
      setTask((previous) => previous?.operationID === current.operationID ? { ...previous, status: persisted } : previous); setMissingRecord(false);
    }
    return persisted;
  };
  const review = async () => {
    if (!validTarget || unresolved || !start()) return;
    setPreview(undefined);
    try {
      const projected = await api.promptToolSyncPreview(selection);
      if (projected.selection.toolId !== selection.toolId || projected.selection.targetPath !== selection.targetPath || !hashPattern.test(projected.sourceHash) || !hashPattern.test(projected.configHash) || projected.observedVersion !== target.version || (projected.cliRevision !== null && (!Number.isSafeInteger(projected.cliRevision) || projected.cliRevision < 1)) || typeof projected.hasChange !== "boolean" || typeof projected.orderChanged !== "boolean" || !Array.isArray(projected.changeList) || projected.changeList.length > 400) throw new Error("Prompt 同步预览归属不符，请重新加载。");
      const idSet = new Set<string>();
      for (const item of projected.changeList) {
        if (!uuidPattern.test(item.promptId) || idSet.has(item.promptId) || (item.name !== null && typeof item.name !== "string") || !Object.prototype.hasOwnProperty.call(actionLabelMap, item.action)) throw new Error("Prompt 预览项目不一致，请重新加载。");
        idSet.add(item.promptId);
      }
      if (mountedRef.current) setPreview(projected);
    } catch (error) { if (mountedRef.current) setNotice(errorMessage(error)); }
    finally { finish(); }
  };
  const publish = async () => {
    if (!preview || unresolved || !readReady || !start()) return;
    const reviewed = preview;
    const current: SyncTask = { operationID: crypto.randomUUID() };
    taskRef.current = current; setTask(current); setMissingRecord(false); setConfirmation(undefined); setPreview(undefined);
    const query = new URLSearchParams(searchParams); query.set("operationId", current.operationID);
    setSearchParams(query, { replace: true, state: { navigationIntent: "record-operation" } });
    try {
      const receipt = await api.promptToolSyncExecute({ operationId: current.operationID, selection: reviewed.selection, expectedSourceHash: reviewed.sourceHash, expectedConfigHash: reviewed.configHash, expectedCliRevision: reviewed.cliRevision, confirm: true });
      if (receipt.operationId !== current.operationID || !["committed", "not_published", "rolled_back"].includes(receipt.status)) throw new Error("同步回执不一致，请按原操作 ID 核实。");
      const persisted = await refreshStatus(current);
      if (persisted.status !== receipt.status) throw new Error("同步回执与持久状态不一致，请按原操作核实。");
      if (mountedRef.current) { setTask((previous) => previous?.operationID === current.operationID ? { ...previous, receipt: receipt.status } : previous); setNotice(receipt.status === "committed" ? "Prompt 同步已提交。新会话将读取更新后的用户指令。" : "原操作已经结束，请重新预览。"); }
    } catch (error) {
      if (mountedRef.current) setNotice(`同步未能确认完成（文件可能已发布，请按原操作核实或恢复）：${errorMessage(error)}`);
      try { await refreshStatus(current); } catch { if (mountedRef.current) setStatusNotice("请保留原操作 ID 并刷新状态，避免重复提交。"); }
    } finally { finish(); }
  };
  const reload = async () => {
    if (!start(true)) return;
    setReadReady(false);
    try {
      const entryList = await api.toolPendingOperations();
      if (mountedRef.current) { setPendingList(entryList.filter((entry) => ["prompt_tool_sync", "prompt_native_import"].includes(entry.operationType))); setReadReady(true); }
      if (taskRef.current) await refreshStatus(taskRef.current);
    } catch (error) { if (mountedRef.current) { setReadReady(false); setStatusNotice(errorMessage(error)); } }
    finally { finish(); }
  };
  const rollback = async () => {
    const current = taskRef.current;
    if (!current || current.status?.status !== "recovery_required" || !readReady || !start()) return;
    setConfirmation(undefined);
    try {
      const receipt = await api.toolRecoverPending(current.operationID);
      if (receipt.operationId !== current.operationID || !["rolled_back", "not_published"].includes(receipt.status)) throw new Error("恢复回执不一致，请重新核实原操作。");
      const persisted = await refreshStatus(current);
      if (persisted.status !== receipt.status) throw new Error("恢复回执与持久状态不一致，请重新核实原操作。");
      if (mountedRef.current) { setTask((previous) => previous?.operationID === current.operationID ? { ...previous, receipt: receipt.status } : previous); setNotice("原操作已恢复，可以重新预览同步。"); }
      const entryList = await api.toolPendingOperations();
      if (mountedRef.current) setPendingList(entryList.filter((entry) => ["prompt_tool_sync", "prompt_native_import"].includes(entry.operationType)));
    } catch (error) { if (mountedRef.current) setNotice(errorMessage(error)); }
    finally { finish(); }
  };

  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3"><div><h2 className="text-2xl font-semibold">Prompt 工具同步</h2><p className="mt-1 text-sm text-muted-foreground">预览目标文件中的全部 Prompt，再确认发布。</p></div><Button variant="outline" className="min-h-11" disabled={baseUnavailable} onClick={onBack}><ArrowLeft size={16} />返回 Prompt</Button></div>
    <PromptTargetPicker toolID={selection.toolId} disabled={unavailable} onChange={(toolID) => setSearchParams(new URLSearchParams({ toolId: toolID }))} />
    {!connected && <Alert><AlertDescription>请在桌面应用中连接本地服务后执行同步。</AlertDescription></Alert>}
    {!validTarget && <Alert variant="destructive"><AlertDescription>同步目标或操作 ID 无效，请从 Prompt 列表重新进入。</AlertDescription></Alert>}
    {notice && <Alert variant={!readReady ? "destructive" : "default"}><AlertDescription>{notice}</AlertDescription>{!readReady && <Button variant="outline" className="mt-3 min-h-11" disabled={baseUnavailable} onClick={() => setReadRequest((current) => current + 1)}>重试读取</Button>}</Alert>}
    <Card><CardHeader><CardTitle className="flex items-center gap-2"><FileText size={18} />{target.label} · {selection.targetPath}</CardTitle><CardDescription>Windows · {target.version} · 显式 {target.directory} 中已存在的用户指令文件。</CardDescription></CardHeader><CardContent className="space-y-4">
      <p className="text-sm leading-6 text-muted-foreground">同步此目标的全部已启用 Prompt，按绑定顺序排列。禁用或删除的段落会移除；其他用户正文保留。同步前会创建加密恢复点，原子提交期间请等待完成。</p>
      <Button className="min-h-11" disabled={unavailable || unresolved || !validTarget || Boolean(preview)} onClick={() => void review()}>{working ? "处理中…" : "预览同步变更"}</Button>
      {preview && <div className="space-y-4 rounded-lg border p-4"><h3 ref={headingRef} tabIndex={-1} className="font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring">Prompt 同步预览</h3><div className="flex flex-wrap gap-2"><Badge variant="outline">{preview.hasChange ? "文件将更新" : "文件内容一致"}</Badge>{preview.orderChanged && <Badge variant="secondary">段落集合或顺序变化</Badge>}<Badge variant="outline">{preview.observedVersion}</Badge></div>
        {preview.changeList.length ? <ul className="space-y-3">{preview.changeList.map((item) => <li key={item.promptId} className="flex flex-wrap items-center justify-between gap-2 text-sm"><span className="min-w-0 break-all">{item.name ?? item.promptId}</span><Badge variant="outline">{actionLabelMap[item.action]}</Badge></li>)}</ul> : <p className="text-sm text-muted-foreground">没有已启用段落或待移除段落，核实后可记录一致状态。</p>}
        <div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={unavailable} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation("publish"); }}>确认同步</Button><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => setPreview(undefined)}>取消预览</Button></div>
      </div>}
    </CardContent></Card>
    {task && <Card><CardHeader><CardTitle>同步操作</CardTitle><CardDescription className="break-all font-mono text-xs">{task.operationID}</CardDescription></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{status ? (status === "committed" ? "已提交" : status === "rolled_back" ? "已回滚" : status === "not_published" ? "未发布" : phaseLabelMap[task.status?.phase ?? ""] ?? status) : "正在核实持久记录"}</p><Progress aria-label="Prompt 同步进度" value={task.status?.progressTotal && task.status.progressTotal > 0 ? Math.min(100, Math.max(0, task.status.progressCurrent / task.status.progressTotal * 100)) : undefined} />{task.status?.progressTotal && task.status.progressTotal > 0 ? <p className="text-xs text-muted-foreground">阶段 {Math.min(task.status.progressCurrent, task.status.progressTotal)} / {task.status.progressTotal}</p> : <p className="text-xs text-muted-foreground">阶段进度待服务端核实</p>}{working && <p className="text-sm text-muted-foreground">正在执行；原子提交阶段不可取消。</p>}{statusNotice && <Alert variant="destructive"><AlertDescription>{statusNotice}</AlertDescription></Alert>}<div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-11" disabled={baseUnavailable} onClick={() => void reload()}><RefreshCw size={16} />刷新状态</Button>{task.status?.status === "recovery_required" && !task.receipt && <Button variant="destructive" className="min-h-11" disabled={unavailable} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation("rollback"); }}>恢复原文件</Button>}</div></CardContent></Card>}
    <Card><CardHeader><CardTitle>待恢复同步</CardTitle><CardDescription>中断操作保留原 ID；核实后确认回滚。</CardDescription></CardHeader><CardContent className="space-y-3">{pendingList.length ? pendingList.map((entry) => <div key={entry.operation.operationId} className="flex flex-wrap items-center justify-between gap-3 rounded-md border p-3"><span className="break-all font-mono text-xs">{entry.operation.operationId}</span><Button variant="outline" className="min-h-11" disabled={unavailable || Boolean(preview)} onClick={() => setSearchParams(new URLSearchParams({ toolId: entry.toolId, operationId: entry.operation.operationId }))}>查看并恢复</Button></div>) : <p className="text-sm text-muted-foreground">暂无待恢复同步。</p>}<Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => void reload()}>刷新恢复记录</Button></CardContent></Card>
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open && !working) setConfirmation(undefined); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>{confirmation === "rollback" ? "恢复此操作之前的文件？" : "同步 Prompt 到工具文件？"}</DialogTitle><DialogDescription>{confirmation === "rollback" ? "将核对原操作文件哈希并使用加密恢复点回滚。检测到外部修改会停止恢复。" : "将发布预览中的全部受管段落。其他用户正文保留，禁用或已删除段落会移除。提交期间请等待完成。"}</DialogDescription></DialogHeader><DialogFooter><Button variant="outline" className="min-h-11" disabled={working} onClick={() => setConfirmation(undefined)}>取消</Button><Button className="min-h-11" variant={confirmation === "rollback" ? "destructive" : "default"} disabled={unavailable} onClick={() => void (confirmation === "rollback" ? rollback() : publish())}>{confirmation === "rollback" ? "确认恢复" : "确认执行"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
