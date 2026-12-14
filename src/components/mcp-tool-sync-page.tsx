import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, RefreshCw, ShieldCheck } from "lucide-react";
import { api, errorMessage } from "../api";
import type { Mcp, McpToolBatchPreview, McpToolBatchSelection, McpToolSyncPreview, OperationStatusResponse, ToolPendingOperationView } from "../api";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Checkbox } from "./ui/checkbox";
import { Input } from "./ui/input";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Alert, AlertDescription } from "./ui/alert";
import { Progress } from "./ui/progress";

type Props = { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void };
type SyncTask = { operationID: string; ownerID: string | null; ownerKind?: "mcp" | "tool"; status?: OperationStatusResponse; receipt?: string };
const uuidPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const mcpTargetList = [
  { toolID: "claude_code" as const, label: "Claude Code", version: "2.1.220", directory: "CLAUDE_CONFIG_DIR", pathID: "claude_code.mcp_user" },
  { toolID: "gemini_cli" as const, label: "Gemini CLI", version: "0.64.0", directory: "GEMINI_CLI_HOME/.gemini", pathID: "gemini_cli.auth_settings" },
  { toolID: "codex" as const, label: "Codex", version: "0.162.1", directory: "CODEX_HOME", pathID: "codex.config" },
];
const terminalList = ["committed", "completed", "rolled_back", "not_published", "failed", "cancelled"];
const actionLabelMap = { add: "新增受管节点", update: "更新受管节点", remove: "移除受管节点", unchanged: "内容一致，无需改写" };
const phaseLabelMap: Record<string, string> = { preparing: "准备加密恢复点", publishing: "原子发布配置", files_published: "核实文件并提交收据", completed: "操作已结束", recovery_required: "需要确认恢复", rolling_back: "正在恢复原始配置" };

function checkStatus(status: OperationStatusResponse, task: SyncTask) {
  if (status.operationId !== task.operationID || status.operationKind !== "mcp_sync" || status.ownerKind !== (task.ownerKind ?? "mcp") || status.ownerId !== task.ownerID) throw new Error("同步状态归属不符，请保留原操作 ID 重新核实。");
  return status;
}

export function McpToolSyncPage({ connected, busy, onBusyChange, onDirty, onBack }: Props) {
  const [searchParams, setSearchParams] = useSearchParams();
  const isBatch = searchParams.get("mode") === "batch";
  const mcpID = searchParams.get("mcpId") ?? "";
  const toolID = searchParams.get("toolId") ?? "claude_code";
  const target = mcpTargetList.find((entry) => entry.toolID === toolID);
  const [mcp, setMcp] = useState<Mcp>();
  const [batchMcpList, setBatchMcpList] = useState<Mcp[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>();
  const [selectedIDSet, setSelectedIDSet] = useState<Set<string>>(new Set());
  const [batchEnabled, setBatchEnabled] = useState(true);
  const [batchQuery, setBatchQuery] = useState("");
  const [batchPreview, setBatchPreview] = useState<McpToolBatchPreview>();
  const [preview, setPreview] = useState<McpToolSyncPreview>();
  const [pendingList, setPendingList] = useState<ToolPendingOperationView[]>([]);
  const [notice, setNotice] = useState("");
  const [statusNotice, setStatusNotice] = useState("");
  const [working, setWorking] = useState(false);
  const [readReady, setReadReady] = useState(false);
  const [missingRecord, setMissingRecord] = useState(false);
  const [confirmation, setConfirmation] = useState<"publish" | "rollback">();
  const [task, setTask] = useState<SyncTask | undefined>(() => {
    const operationID = searchParams.get("operationId");
    return operationID && uuidPattern.test(operationID) && (isBatch || uuidPattern.test(mcpID)) ? { operationID, ownerID: isBatch ? null : mcpID, ownerKind: isBatch ? "tool" : "mcp" } : undefined;
  });
  const activeRef = useRef(false);
  const mountedRef = useRef(true);
  const generationRef = useRef(0);
  const taskRef = useRef(task);
  taskRef.current = task;
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const previewHeadingRef = useRef<HTMLHeadingElement>(null);
  const binding = mcp?.bindingList.find((item) => item.toolId === toolID);
  const baseUnavailable = !connected || busy || working;
  const unavailable = baseUnavailable || !readReady;
  const status = task?.receipt ?? task?.status?.status;
  const unresolved = Boolean(task && !missingRecord && (!status || !terminalList.includes(status)));

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(Boolean(preview || batchPreview || selectedIDSet.size)); return () => onDirty(false); }, [preview, batchPreview, selectedIDSet, onDirty]);
  useEffect(() => { if (preview || batchPreview) previewHeadingRef.current?.focus(); }, [preview, batchPreview]);
  useEffect(() => {
    if (!connected) { setReadReady(false); return; }
    let active = true;
    const generation = generationRef.current;
    setReadReady(false);
    const readMcp = isBatch
      ? Promise.resolve({ value: undefined as Mcp | undefined })
      : uuidPattern.test(mcpID)
        ? api.mcp(mcpID).then((value) => ({ value }), (error: unknown) => ({ error }))
        : Promise.resolve({ error: new Error("MCP ID 无效，无法核实同步目标。") });
    const readBatch = isBatch
      ? api.mcps().then((value) => ({ value }), (error: unknown) => ({ error }))
      : Promise.resolve({ value: undefined as Awaited<ReturnType<typeof api.mcps>> | undefined });
    void Promise.all([
      readMcp,
      api.toolPendingOperations().then((value) => ({ value }), (error: unknown) => ({ error })),
      readBatch,
    ]).then(([mcpResult, pendingResult, batchResult]) => {
      if (!active || generation !== generationRef.current) return;
      const errorList: string[] = [];
      if ("value" in mcpResult) {
        const item = mcpResult.value;
        if (item && item.mcpId !== mcpID) errorList.push("MCP 读取归属不符");
        else if (!isBatch) setMcp(item);
      } else errorList.push(`MCP：${errorMessage(mcpResult.error)}`);
      if ("value" in pendingResult) setPendingList(pendingResult.value.filter((entry) => ["mcp_tool_sync", "mcp_tool_batch_sync"].includes(entry.operationType)));
      else errorList.push(`待恢复操作：${errorMessage(pendingResult.error)}`);
      if (isBatch) {
        if ("value" in batchResult && batchResult.value) { setBatchMcpList(batchResult.value.items); setNextCursor(batchResult.value.nextCursor); }
        else if ("error" in batchResult) errorList.push(`MCP 列表：${errorMessage(batchResult.error)}`);
      }
      if (errorList.length) { setNotice(`读取未完成：${errorList.join("；")}。已保留成功读取的数据，确认全部读取成功后才能预览、发布或恢复。`); return; }
      setReadReady(true);
    }).catch((error: unknown) => { if (active && generation === generationRef.current) setNotice(errorMessage(error)); });
    return () => { active = false; };
  }, [connected, mcpID, isBatch]);
  useEffect(() => {
    if (!connected || !task) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        if (!target) throw new Error("此工具的 MCP 状态归属尚未核实");
        const current = checkStatus(await api.mcpToolOperationStatus(task.operationID, target.toolID, task.ownerID), task);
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
    activeRef.current = true; generationRef.current += 1;
    setWorking(true); onBusyChange(true); setNotice(""); setStatusNotice(""); return true;
  };
  const finish = () => { activeRef.current = false; if (mountedRef.current) { setWorking(false); onBusyChange(false); } };
  const recordTask = (next: SyncTask) => {
    taskRef.current = next; setTask(next); setMissingRecord(false);
    const query = new URLSearchParams(searchParams); query.set("operationId", next.operationID);
    setSearchParams(query, { replace: true, state: { navigationIntent: "record-operation" } });
  };
  const refreshStatus = async (current: SyncTask) => {
    if (!target) throw new Error("此工具的 MCP 状态归属尚未核实");
    const result = checkStatus(await api.mcpToolOperationStatus(current.operationID, target.toolID, current.ownerID), current);
    if (mountedRef.current && taskRef.current?.operationID === current.operationID) {
      setTask((previous) => previous?.operationID === current.operationID ? { ...previous, status: result } : previous);
      setMissingRecord(false);
    }
    return result;
  };
  const review = async () => {
    if (!mcp || !binding || !target || unresolved || !start()) return;
    setPreview(undefined);
    try {
      const latest = await api.mcp(mcp.mcpId);
      if (latest.mcpId !== mcp.mcpId) throw new Error("MCP 读取归属不符");
      const latestBinding = latest.bindingList.find((item) => item.toolId === binding.toolId);
      if (!latestBinding) throw new Error("MCP 工具绑定已移除，请返回列表重新选择。");
      const selection = { mcpId: latest.mcpId, toolId: latestBinding.toolId, expectedMcpRevision: latest.revision, expectedBindingRevision: latestBinding.revision };
      const result = await api.mcpToolSyncPreview(selection);
      if (result.selection.mcpId !== selection.mcpId || result.selection.toolId !== selection.toolId || result.selection.expectedMcpRevision !== selection.expectedMcpRevision || result.selection.expectedBindingRevision !== selection.expectedBindingRevision || result.pathId !== target.pathID || result.observedVersion !== target.version || !/^[a-f0-9]{64}$/.test(result.configHash) || result.nodeName !== `agent-dock-${latest.mcpId}` || !Object.prototype.hasOwnProperty.call(actionLabelMap, result.action)) throw new Error("同步预览归属不符，请重新加载。");
      if (mountedRef.current) { setMcp(latest); setPreview(result); }
    } catch (error) { if (mountedRef.current) setNotice(errorMessage(error)); }
    finally { finish(); }
  };
  const reviewBatch = async () => {
    if (!selectedIDSet.size || selectedIDSet.size > 32 || unresolved || !target || !start()) return;
    setBatchPreview(undefined);
    try {
      const idList = [...selectedIDSet];
      const latestList = await Promise.all(idList.map((id) => api.mcp(id)));
      const selection: McpToolBatchSelection = { toolId: target.toolID, itemList: latestList.map((item, index) => {
        const binding = item.bindingList.find((entry) => entry.toolId === toolID);
        if (item.mcpId !== idList[index] || !binding) throw new Error("MCP 或工具绑定已变化，请重新选择。");
        return { mcpId: item.mcpId, expectedMcpRevision: item.revision, expectedBindingRevision: binding.revision, enabled: batchEnabled };
      }) };
      const result = await api.mcpToolBatchPreview(selection);
      if (result.selection.toolId !== selection.toolId || result.selection.itemList.length !== selection.itemList.length || result.itemList.length !== selection.itemList.length || result.observedVersion !== target.version || !/^[a-f0-9]{64}$/.test(result.configHash)) throw new Error("批量预览归属不符，请重新加载。");
      for (const [index, item] of selection.itemList.entries()) {
        const returned = result.selection.itemList[index]; const projected = result.itemList[index];
        if (returned.mcpId !== item.mcpId || returned.expectedMcpRevision !== item.expectedMcpRevision || returned.expectedBindingRevision !== item.expectedBindingRevision || returned.enabled !== item.enabled || projected.selection.mcpId !== item.mcpId || projected.selection.toolId !== selection.toolId || projected.selection.expectedMcpRevision !== item.expectedMcpRevision || projected.selection.expectedBindingRevision !== item.expectedBindingRevision || projected.configHash !== result.configHash || projected.pathId !== target.pathID || projected.observedVersion !== target.version || projected.nodeName !== `agent-dock-${item.mcpId}` || !Object.prototype.hasOwnProperty.call(actionLabelMap, projected.action)) throw new Error("批量预览项目不一致，请重新加载。");
      }
      if (mountedRef.current) { setBatchMcpList((previous) => previous.map((item) => latestList.find((latest) => latest.mcpId === item.mcpId) ?? item)); setBatchPreview(result); }
    } catch (error) { if (mountedRef.current) setNotice(errorMessage(error)); }
    finally { finish(); }
  };
  const loadMore = async () => {
    if (!nextCursor || !start()) return;
    try {
      const page = await api.mcps(undefined, nextCursor);
      if (mountedRef.current) { setBatchMcpList((previous) => [...previous, ...page.items.filter((item) => !previous.some((entry) => entry.mcpId === item.mcpId))]); setNextCursor(page.nextCursor); }
    } catch (error) { if (mountedRef.current) setNotice(errorMessage(error)); }
    finally { finish(); }
  };
  const publish = async () => {
    if ((!preview && !batchPreview) || unresolved || !readReady || !start()) return;
    const reviewed = preview; const reviewedBatch = batchPreview;
    const current: SyncTask = { operationID: crypto.randomUUID(), ownerID: reviewedBatch ? null : reviewed?.selection.mcpId ?? "", ownerKind: reviewedBatch ? "tool" : "mcp" };
    setConfirmation(undefined); setPreview(undefined); setBatchPreview(undefined); setSelectedIDSet(new Set()); recordTask(current);
    try {
      const receipt = reviewedBatch ? await api.mcpToolBatchExecute({ operationId: current.operationID, selection: reviewedBatch.selection, expectedConfigHash: reviewedBatch.configHash, expectedCliRevision: reviewedBatch.cliRevision, confirm: true }) : reviewed ? await api.mcpToolSyncExecute({ operationId: current.operationID, selection: reviewed.selection, expectedConfigHash: reviewed.configHash, expectedCliRevision: reviewed.cliRevision, confirm: true }) : (() => { throw new Error("预览已失效"); })();
      if (receipt.operationId !== current.operationID || !["committed", "not_published", "rolled_back"].includes(receipt.status)) throw new Error("同步回执不一致，请按原操作 ID 核实。");
      const persisted = await refreshStatus(current);
      if (persisted.status !== receipt.status) throw new Error("同步回执与持久状态不一致，请按原操作核实。");
      if (mountedRef.current) { setTask((previous) => previous?.operationID === current.operationID ? { ...previous, receipt: receipt.status } : previous); setNotice(receipt.status === "committed" ? `同步已提交。请在 ${target?.label ?? "原工具"} 中核实服务状态。` : "原操作已经结束，请重新预览当前配置。"); }
      if (reviewedBatch && mountedRef.current) {
        try { const page = await api.mcps(); if (mountedRef.current) { setBatchMcpList(page.items); setNextCursor(page.nextCursor); } }
        catch { if (mountedRef.current) setStatusNotice("操作状态已核实；服务列表刷新失败，请重新进入页面加载绑定。"); }
      }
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
      if (mountedRef.current) { setPendingList(entryList.filter((entry) => ["mcp_tool_sync", "mcp_tool_batch_sync"].includes(entry.operationType))); setReadReady(true); }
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
      if (mountedRef.current) setTask((previous) => previous?.operationID === current.operationID ? { ...previous, receipt: receipt.status } : previous);
      const entryList = await api.toolPendingOperations();
      if (mountedRef.current) { setPendingList(entryList.filter((entry) => ["mcp_tool_sync", "mcp_tool_batch_sync"].includes(entry.operationType))); setNotice("原操作已恢复，可以重新预览同步。"); }
    } catch (error) { if (mountedRef.current) setNotice(errorMessage(error)); }
    finally { finish(); }
  };

  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3"><div><h2 className="text-2xl font-semibold">{isBatch ? "MCP 批量启停" : "MCP 工具同步"}</h2><p className="mt-1 text-sm text-muted-foreground">先预览变更，再写入工具原生配置。</p></div><Button variant="outline" className="min-h-11" disabled={baseUnavailable} onClick={onBack}><ArrowLeft size={16} />返回 MCP</Button></div>
    <div className="space-y-2"><label htmlFor="mcp-sync-tool" className="text-sm font-medium">目标工具</label><Select value={toolID} disabled={unavailable || unresolved} onValueChange={(value) => { const query = new URLSearchParams(searchParams); query.set("toolId", value); query.delete("operationId"); setSearchParams(query); }}><SelectTrigger id="mcp-sync-tool" className="min-h-11 w-full sm:w-80"><SelectValue placeholder="选择已核实工具" /></SelectTrigger><SelectContent>{mcpTargetList.map((entry) => <SelectItem key={entry.toolID} value={entry.toolID}>{entry.label} · {entry.version}</SelectItem>)}</SelectContent></Select><p className="text-xs leading-5 text-muted-foreground">原生策略、信任和允许名单仍由目标工具执行；配置提交后请在原工具核实状态。</p></div>
    <Card><CardHeader><CardTitle className="flex items-center gap-2"><ShieldCheck size={18} />同步范围</CardTitle><CardDescription>{target ? `Windows · ${target.label} ${target.version} · 显式 ${target.directory} 中已存在的用户配置。` : "此工具的 MCP 原生同步尚未核实。"}</CardDescription></CardHeader><CardContent className="space-y-2 text-sm text-muted-foreground"><p>只更新本应用创建且未经外部修改的节点，保留其他服务与设置。手工无凭据 URL 采用 HTTP；含凭据配置须先完成原生导入映射。</p><p>修改凭据前，请先禁用绑定并同步移除受管节点。批量模式将同一工具的多个服务一次发布，并在成功后统一提交绑定。</p><p>执行期间会准备加密恢复点并原子提交，不能强制中断。失败后使用原操作恢复。</p></CardContent></Card>
    {notice && <Alert className="break-words"><AlertDescription>{notice}</AlertDescription></Alert>}
    {isBatch && <Card><CardHeader><CardTitle>{target?.label ?? "目标工具"} · 批量选择</CardTitle><CardDescription>选择已绑定的服务（最多 32 个），审查后一次写入。只有提交成功，目标绑定才会改变。</CardDescription></CardHeader><CardContent className="space-y-4">
      {!target ? <p role="status">此工具的批量原生启停尚未开放。</p> : <>
        <div className="flex flex-wrap items-center gap-2"><Button variant={batchEnabled ? "default" : "outline"} className="min-h-11" aria-pressed={batchEnabled} disabled={unavailable || unresolved || Boolean(batchPreview)} onClick={() => setBatchEnabled(true)}>批量启用</Button><Button variant={!batchEnabled ? "default" : "outline"} className="min-h-11" aria-pressed={!batchEnabled} disabled={unavailable || unresolved || Boolean(batchPreview)} onClick={() => setBatchEnabled(false)}>批量禁用</Button><Badge variant="outline">已选 {selectedIDSet.size} / 32</Badge></div>
        <Input aria-label="筛选已加载的 MCP" placeholder="筛选已加载的 MCP" value={batchQuery} onChange={(event) => setBatchQuery(event.target.value)} />
        <div className="max-h-80 space-y-2 overflow-y-auto">{batchMcpList.filter((item) => item.bindingList.some((entry) => entry.toolId === toolID) && (item.name + item.mcpId).toLowerCase().includes(batchQuery.toLowerCase())).map((item) => <label key={item.mcpId} className="flex min-h-11 cursor-pointer items-center gap-4 rounded-md border p-3"><Checkbox aria-label={`选择 ${item.name}`} checked={selectedIDSet.has(item.mcpId)} disabled={unavailable || unresolved || Boolean(batchPreview) || (!selectedIDSet.has(item.mcpId) && selectedIDSet.size >= 32)} onCheckedChange={(checked) => setSelectedIDSet((previous) => { const next = new Set(previous); if (checked === true) next.add(item.mcpId); else next.delete(item.mcpId); return next; })} /><span className="min-w-0 flex-1 break-words text-sm">{item.name}</span><Badge variant="outline">{item.bindingList.find((entry) => entry.toolId === toolID)?.enabled ? "绑定已启用" : "绑定已禁用"}</Badge></label>)}</div>
        {nextCursor && <Button variant="outline" className="min-h-11" disabled={unavailable || unresolved || Boolean(batchPreview)} onClick={() => void loadMore()}>加载更多 MCP</Button>}
        {!batchMcpList.some((item) => item.bindingList.some((entry) => entry.toolId === toolID)) && <p className="text-sm text-muted-foreground">已加载的服务没有当前工具绑定，请先在 MCP 编辑中添加绑定。</p>}
        <div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={unavailable || unresolved || !selectedIDSet.size || Boolean(batchPreview)} onClick={() => void reviewBatch()}>预览批量变更</Button><Button variant="outline" className="min-h-11" disabled={unavailable || !selectedIDSet.size} onClick={() => { setSelectedIDSet(new Set()); setBatchPreview(undefined); }}>清空选择</Button></div>
      </>}
      {batchPreview && <div className="space-y-3 rounded-md border p-4"><h3 ref={previewHeadingRef} tabIndex={-1} className="font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring">批量同步预览</h3><p className="text-sm text-muted-foreground">{batchPreview.observedVersion} · {batchPreview.itemList.length} 个服务 · {batchEnabled ? "启用" : "禁用"} · 凭据正文已隐藏</p><ul className="space-y-2">{batchPreview.itemList.map((item) => <li key={item.selection.mcpId} className="flex flex-wrap items-center justify-between gap-2 text-sm"><span className="min-w-0 break-all">{batchMcpList.find((entry) => entry.mcpId === item.selection.mcpId)?.name ?? item.nodeName}</span><Badge variant="outline">{actionLabelMap[item.action]}</Badge></li>)}</ul><div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={unavailable} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation("publish"); }}>确认批量{batchEnabled ? "启用" : "禁用"}</Button><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => setBatchPreview(undefined)}>取消预览</Button></div></div>}
    </CardContent></Card>}
    {!isBatch && <Card><CardHeader><CardTitle>{mcp?.name ?? "选择 MCP 服务"}</CardTitle><CardDescription>{binding ? `${binding.toolId} · ${binding.enabled ? "启用：新增或更新受管节点" : "禁用：移除受管节点"}` : "请从 MCP 列表的「按工具同步」进入。"}</CardDescription></CardHeader><CardContent className="space-y-4">
      {binding && <Button className="min-h-11" disabled={unavailable || unresolved} onClick={() => void review()}>{working ? "处理中…" : "预览同步变更"}</Button>}
      {preview && <div className="space-y-3 rounded-lg border p-4"><h3 ref={previewHeadingRef} tabIndex={-1} className="font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring">同步预览</h3><Badge variant="outline">{actionLabelMap[preview.action]}</Badge><dl className="grid gap-3 text-sm sm:grid-cols-[7rem_1fr]"><dt className="text-muted-foreground">原生节点</dt><dd className="break-all font-mono text-xs">{preview.nodeName}</dd><dt className="text-muted-foreground">目标配置</dt><dd>{preview.pathId}</dd><dt className="text-muted-foreground">凭据槽位</dt><dd>{preview.credentialCount} 个，正文已隐藏</dd><dt className="text-muted-foreground">工具版本</dt><dd>{preview.observedVersion}</dd></dl><div className="flex flex-wrap gap-2"><Button className="min-h-11" disabled={unavailable} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation("publish"); }}>{preview.action === "remove" ? "确认移除节点" : "确认同步"}</Button><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => setPreview(undefined)}>取消预览</Button></div></div>}
    </CardContent></Card>}
    {task && <Card><CardHeader><CardTitle>同步操作</CardTitle><CardDescription className="break-all font-mono text-xs">{task.operationID}</CardDescription></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm">{status ? (status === "committed" ? "已提交" : status === "rolled_back" ? "已回滚" : status === "not_published" ? "未发布" : phaseLabelMap[task.status?.phase ?? ""] ?? status) : "正在核实持久记录"}</p><Progress aria-label="MCP 同步进度" value={task.status?.progressTotal && task.status.progressTotal > 0 ? Math.min(100, Math.max(0, task.status.progressCurrent / task.status.progressTotal * 100)) : undefined} />{task.status?.progressTotal && task.status.progressTotal > 0 ? <p className="text-xs text-muted-foreground">阶段 {Math.min(task.status.progressCurrent, task.status.progressTotal)} / {task.status.progressTotal}</p> : <p className="text-xs text-muted-foreground">阶段进度待服务端核实</p>}{working && <p className="text-sm text-muted-foreground">正在执行；原子提交阶段不可取消。</p>}{statusNotice && <Alert variant="destructive"><AlertDescription>{statusNotice}</AlertDescription></Alert>}<div className="flex flex-wrap gap-2"><Button className="min-h-11" variant="outline" disabled={baseUnavailable} onClick={() => void reload()}><RefreshCw size={16} />刷新状态</Button>{task.status?.status === "recovery_required" && !task.receipt && <Button variant="destructive" className="min-h-11" disabled={unavailable} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation("rollback"); }}>恢复原配置</Button>}</div></CardContent></Card>}
    <Card><CardHeader><CardTitle>待恢复同步</CardTitle><CardDescription>中断操作保留原 ID。核实文件状态后，再确认回滚。</CardDescription></CardHeader><CardContent className="space-y-3">{pendingList.length ? pendingList.map((entry) => <div key={entry.operation.operationId} className="flex flex-wrap items-center justify-between gap-3 rounded-md border p-3"><span className="break-all font-mono text-xs">{entry.operation.operationId}</span><Button variant="outline" className="min-h-11" disabled={unavailable || Boolean(preview || batchPreview || selectedIDSet.size)} onClick={() => { const query = entry.operationType === "mcp_tool_batch_sync" ? new URLSearchParams({ mode: "batch", toolId: entry.toolId, operationId: entry.operation.operationId }) : new URLSearchParams({ mcpId: entry.operation.ownerId ?? "", toolId: entry.toolId, operationId: entry.operation.operationId }); setSearchParams(query); }}>查看并恢复</Button></div>) : <p className="text-sm text-muted-foreground">暂无待恢复同步。</p>}<Button variant="outline" className="min-h-11" disabled={baseUnavailable} onClick={() => void reload()}>刷新恢复记录</Button></CardContent></Card>
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open && !working) setConfirmation(undefined); }}><DialogContent onCloseAutoFocus={(event) => { event.preventDefault(); triggerRef.current?.focus(); }}><DialogHeader><DialogTitle>{confirmation === "rollback" ? "恢复此操作之前的配置？" : preview?.action === "remove" ? "移除此工具中的受管节点？" : "同步到工具原生配置？"}</DialogTitle><DialogDescription>{confirmation === "rollback" ? "将核对原操作文件哈希并使用加密恢复点回滚。检测到外部修改会停止恢复。" : "只修改预览中的受管节点。执行会创建加密恢复点；批量绑定将在文件发布后统一提交。提交期间请等待完成。"}</DialogDescription></DialogHeader><DialogFooter><Button variant="outline" className="min-h-11" disabled={working} onClick={() => setConfirmation(undefined)}>取消</Button><Button className="min-h-11" variant={confirmation === "rollback" || preview?.action === "remove" ? "destructive" : "default"} disabled={unavailable} onClick={() => void (confirmation === "rollback" ? rollback() : publish())}>{confirmation === "rollback" ? "确认恢复" : "确认执行"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
