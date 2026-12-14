import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, ArrowRight, FileCheck2, RefreshCw, ShieldCheck } from "lucide-react";
import { api, errorMessage } from "../api";
import type { DirectProviderPreview, OperationAccepted, OperationStatusResponse, Provider, ToolBinding, ToolDetection, ToolPendingOperationView } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogPrimitiveRoot, DialogTitle } from "./ui/dialog";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { Progress } from "./ui/progress";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";

type DirectTask = { restartRequired: boolean | null; operationID: string; status: OperationStatusResponse | null; receipt: OperationAccepted | null };
type Confirmation = { kind: "switch"; preview: DirectProviderPreview } | { kind: "rollback"; entry: ToolPendingOperationView };
const terminalStatusList = ["committed", "completed", "rolled_back", "not_published", "failed", "cancelled"];
const phaseLabelMap: Record<string, string> = { accepted: "等待执行", preparing: "正在准备", prepared: "恢复依据已就绪", publishing: "正在发布配置", files_published: "文件已发布，等待数据库提交", committing: "正在提交", running: "执行中", committed: "配置已提交", completed: "已结束", failed: "执行失败", recovery_required: "需要恢复", rolling_back: "正在回滚", rolled_back: "已回滚", not_published: "未发布", cancelled: "已取消" };
const toolLabel = (toolID: string) => ({ claude_code: "Claude Code", claude_desktop: "Claude Desktop", codex: "Codex", gemini_cli: "Gemini CLI", grok_build: "Grok Build", open_code: "OpenCode", open_claw: "OpenClaw", hermes: "Hermes", pi: "Pi", minimax_code: "MiniMax Code" })[toolID] ?? toolID;
const commandCode = (error: unknown) => typeof error === "object" && error !== null && "code" in error && typeof error.code === "string" ? error.code : undefined;

export function ProviderDirectPage({ connected, busy, onBusyChange, onDirty, onBack, onLeave }: { connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void; onLeave: (action: () => void) => void }) {
  const [searchParams, setSearchParams] = useSearchParams();
  const routeProviderID = searchParams.get("providerId") ?? "";
  const routeToolID = searchParams.get("toolId") ?? "";
  const [providerID, setProviderID] = useState(searchParams.get("providerId") ?? "");
  const [toolID, setToolID] = useState(searchParams.get("toolId") ?? "");
  const [modelID, setModelID] = useState("");
  const [providerList, setProviderList] = useState<Provider[]>([]);
  const [toolList, setToolList] = useState<ToolDetection[]>([]);
  const [pendingList, setPendingList] = useState<ToolPendingOperationView[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>();
  const [query, setQuery] = useState("");
  const [appliedQuery, setAppliedQuery] = useState("");
  const [preview, setPreview] = useState<DirectProviderPreview>();
  const [beforeBinding, setBeforeBinding] = useState<ToolBinding | null>(null);
  const [confirmed, setConfirmed] = useState(false);
  const [confirmation, setConfirmation] = useState<Confirmation>();
  const [hasDraft, setHasDraft] = useState(false);
  const [isLoaded, setIsLoaded] = useState(false);
  const [stage, setStage] = useState<"idle" | "loading" | "previewing" | "switching" | "rolling_back" | "checking">("idle");
  const [notice, setNotice] = useState("");
  const [statusNotice, setStatusNotice] = useState("");
  const [isLookupMissing, setIsLookupMissing] = useState(false);
  const [task, setTask] = useState<DirectTask | undefined>(() => {
    const operationID = searchParams.get("operationId");
    return operationID && /^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i.test(operationID) ? { operationID, status: null, receipt: null, restartRequired: null } : undefined;
  });
  const mountedRef = useRef(true);
  const activeRef = useRef(false);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const previewHeadingRef = useRef<HTMLHeadingElement>(null);
  const taskHeadingRef = useRef<HTMLHeadingElement>(null);
  const provider = providerList.find((item) => item.providerId === providerID);
  const tool = toolList.find((item) => item.toolId === toolID);
  const taskStatus = task?.receipt?.status ?? task?.status?.status;
  const isUnresolved = Boolean(task && !isLookupMissing && (!taskStatus || !terminalStatusList.includes(taskStatus)));
  const unavailable = !connected || busy || stage !== "idle";
  const selectedPending = pendingList.some((entry) => entry.toolId === toolID);
  const canPreview = isLoaded && provider?.enabled && provider.authType === "api_key" && provider.models.includes(modelID) && tool?.detected && !selectedPending && !isUnresolved;

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(hasDraft); return () => onDirty(false); }, [hasDraft, onDirty]);
  useEffect(() => {
    setProviderID(routeProviderID); setToolID(routeToolID); setModelID(""); setPreview(undefined); setConfirmation(undefined); setHasDraft(false);
  }, [routeProviderID, routeToolID]);
  useEffect(() => { if (connected) void load(routeProviderID); }, [connected, routeProviderID]);
  useEffect(() => { if (preview) previewHeadingRef.current?.focus(); }, [preview]);
  useEffect(() => { if (task && stage === "idle") taskHeadingRef.current?.focus(); }, [task?.operationID, stage]);
  useEffect(() => {
    if (!task || !connected || !(stage === "switching" || stage === "rolling_back")) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const status = await readStatus(task.operationID);
        if (disposed) return;
        setTask((current) => current?.operationID === status.operationId ? { ...current, status } : current);
        setStatusNotice("");
        if (terminalStatusList.includes(status.status) || status.status === "recovery_required") return;
      } catch (error) { if (!disposed) setStatusNotice(`状态暂不可读：${errorMessage(error)}。不会据此判断写入成功。`); }
      if (!disposed) timer = setTimeout(() => void poll(), 1000);
    };
    timer = setTimeout(() => void poll(), 250);
    return () => { disposed = true; clearTimeout(timer); };
  }, [task?.operationID, stage, connected]);

  async function readStatus(operationID: string) {
    const status = await api.operationStatus(operationID);
    if (status.operationId !== operationID || status.operationKind !== "config_publish" || status.ownerKind !== "tool") throw new Error("操作不是工具配置发布，请核对操作 ID。");
    return status;
  }
  async function load(requestedProviderID = providerID) {
    if (!connected || activeRef.current) return;
    activeRef.current = true; setStage("loading"); onBusyChange(true); setIsLoaded(false); setNotice(""); setPreview(undefined); setConfirmed(false);
    try {
      const [providerResult, toolResult, pendingResult] = await Promise.all([
        api.providers().then((value) => ({ value }), (error: unknown) => ({ error })),
        api.detectTools().then((value) => ({ value }), (error: unknown) => ({ error })),
        api.toolPendingOperations().then((value) => ({ value }), (error: unknown) => ({ error })),
      ]);
      if (!mountedRef.current) return;
      const errorList: string[] = [];
      if ("value" in providerResult) {
        const page = providerResult.value;
        let selected: Provider | undefined;
        if (requestedProviderID && !page.items.some((item) => item.providerId === requestedProviderID)) {
          try { selected = await api.getProvider(requestedProviderID).catch((error: unknown) => commandCode(error) === "not_found" ? undefined : Promise.reject(error)); }
          catch (error) { errorList.push(`指定 Provider：${errorMessage(error)}`); }
        }
        const itemList = selected ? [selected, ...page.items] : page.items;
        if (requestedProviderID && !itemList.some((item) => item.providerId === requestedProviderID) && !errorList.length) { setProviderID(""); setModelID(""); }
        setProviderList(itemList); setNextCursor(page.nextCursor); setAppliedQuery("");
        setModelID((current) => current || itemList.find((item) => item.providerId === requestedProviderID)?.models[0] || "");
      } else errorList.push(`Provider：${errorMessage(providerResult.error)}`);
      if ("value" in toolResult) setToolList(toolResult.value); else errorList.push(`工具发现：${errorMessage(toolResult.error)}`);
      if ("value" in pendingResult) setPendingList(pendingResult.value); else errorList.push(`待恢复操作：${errorMessage(pendingResult.error)}`);
      if (errorList.length) {
        setNotice(`读取未完成：${errorList.join("；")}。已保留成功读取的数据，确认全部读取成功后才能发布。`);
        return;
      }
      setIsLoaded(true);
      if (task) await lookup(task.operationID);
    } catch (error) { if (mountedRef.current) setNotice(`加载失败：${errorMessage(error)}`); }
    finally { activeRef.current = false; if (mountedRef.current) { setStage("idle"); onBusyChange(false); } }
  }
  async function lookup(operationID: string) {
    try {
      const status = await readStatus(operationID);
      if (mountedRef.current) { setTask((current) => ({ operationID, status, receipt: current?.operationID === operationID ? current.receipt : null, restartRequired: current?.operationID === operationID ? current.restartRequired : null })); setIsLookupMissing(false); setStatusNotice(""); }
    } catch (error) {
      if (mountedRef.current) { setIsLookupMissing(commandCode(error) === "not_found"); setStatusNotice(commandCode(error) === "not_found" ? "此操作 ID 当前没有已登记状态，未确认写入成功。可重新审查，写入前后端仍会核对目标和版本。" : `状态尚未确认：${errorMessage(error)}。请按原 ID 重新查询。`); }
    }
  }
  async function checkStatus() {
    if (unavailable || activeRef.current || !task) return;
    activeRef.current = true; setStage("checking"); onBusyChange(true);
    try { await lookup(task.operationID); const operationList = await api.toolPendingOperations(); if (mountedRef.current) setPendingList(operationList); }
    catch (error) { if (mountedRef.current) { setIsLoaded(false); setNotice(`待恢复列表刷新失败：${errorMessage(error)}`); } }
    finally { activeRef.current = false; if (mountedRef.current) { setStage("idle"); onBusyChange(false); } }
  }
  function discardPreview() { setPreview(undefined); setConfirmed(false); setConfirmation(undefined); setHasDraft(true); onDirty(true); }
  async function searchProviders(append: boolean) {
    if (unavailable || activeRef.current || append && !nextCursor) return;
    activeRef.current = true; setStage("loading"); onBusyChange(true); setNotice(""); discardPreview();
    try {
      const page = await api.providers(append ? appliedQuery : query, append ? nextCursor : undefined);
      if (!mountedRef.current) return;
      setProviderList((current) => {
        const selected = current.find((item) => item.providerId === providerID);
        const itemList = append ? [...current, ...page.items] : selected ? [selected, ...page.items] : page.items;
        return itemList.filter((item, index) => itemList.findIndex((other) => other.providerId === item.providerId) === index);
      });
      if (!append) setAppliedQuery(query);
      setNextCursor(page.nextCursor);
    } catch (error) { if (mountedRef.current) setNotice(`搜索失败：${errorMessage(error)}`); }
    finally { activeRef.current = false; if (mountedRef.current) { setStage("idle"); onBusyChange(false); } }
  }
  async function generatePreview() {
    if (unavailable || activeRef.current || !canPreview || !provider || !tool) return;
    activeRef.current = true; setStage("previewing"); onBusyChange(true); setNotice(""); discardPreview();
    try {
      const [config, binding] = await Promise.all([api.toolReadConfig(tool.toolId), api.toolBinding(tool.toolId).catch((error: unknown) => { if (commandCode(error) === "not_found") return null; throw error; })]);
      if (binding && binding.mode !== "direct") throw new Error("此工具处于路由或聚合模式，请先完成原路由恢复。");
      const reviewed = await api.providerDirectPreview({ toolId: tool.toolId, providerId: provider.providerId, modelId: modelID, expectedProviderRevision: provider.revision, expectedBindingRevision: binding?.revision ?? null, expectedConfigHash: config.configHash });
      if (mountedRef.current) { setBeforeBinding(binding); setPreview(reviewed); setTask(undefined); setIsLookupMissing(false); setStatusNotice(""); const next = new URLSearchParams(searchParams); next.delete("operationId"); setSearchParams(next, { replace: true, state: { navigationIntent: "record-operation" } }); }
    } catch (error) { if (mountedRef.current) setNotice(`无法生成直连差异：${errorMessage(error)}`); }
    finally { activeRef.current = false; if (mountedRef.current) { setStage("idle"); onBusyChange(false); } }
  }
  async function execute() {
    if (unavailable || activeRef.current || !confirmation || confirmation.kind === "switch" && (!preview || !confirmed)) return;
    const selected = confirmation;
    const operationID = selected.kind === "switch" ? crypto.randomUUID() : selected.entry.operation.operationId;
    activeRef.current = true; setStage(selected.kind === "switch" ? "switching" : "rolling_back"); onBusyChange(true); setConfirmation(undefined); setPreview(undefined); setConfirmed(false); setNotice(""); setStatusNotice(""); setIsLookupMissing(false); setTask({ operationID, status: null, receipt: null, restartRequired: selected.kind === "switch" ? selected.preview.restartRequired : null });
    const next = new URLSearchParams(searchParams); next.set("operationId", operationID); setSearchParams(next, { replace: true, state: { navigationIntent: "record-operation" } });
    try {
      const receipt = selected.kind === "switch" ? await api.providerDirectSwitch({ operationId: operationID, selection: selected.preview.selection, confirm: true }) : await api.toolRecoverPending(operationID);
      if (receipt.operationId !== operationID) throw new Error("操作收据身份不一致，请查询原操作。");
      if (mountedRef.current) { setTask((current) => current?.operationID === operationID ? { ...current, receipt } : current); if (terminalStatusList.includes(receipt.status)) setHasDraft(false); }
    } catch (error) { if (mountedRef.current) setNotice(`${selected.kind === "switch" ? "切换" : "回滚"}未确认成功：${errorMessage(error)}`); }
    finally {
      await lookup(operationID);
      try { const operationList = await api.toolPendingOperations(); if (mountedRef.current) setPendingList(operationList); }
      catch (error) { if (mountedRef.current) { setIsLoaded(false); setNotice(`待恢复列表刷新失败：${errorMessage(error)}。请重新加载后再操作。`); } }
      activeRef.current = false;
      if (mountedRef.current) { setStage("idle"); onBusyChange(false); }
    }
  }

  return <div className="space-y-6 [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-solid [&_:focus-visible]:outline-offset-2 [&_:focus-visible]:outline-ring">
    <div className="flex flex-wrap items-center justify-between gap-3"><Button variant="ghost" className="min-h-11" disabled={busy || stage !== "idle"} onClick={onBack}><ArrowLeft className="size-4" aria-hidden="true" />返回 Providers</Button><Badge variant="outline"><ShieldCheck className="mr-1 size-3.5" aria-hidden="true" />凭据由后端读取</Badge></div>
    <Card><CardHeader><CardTitle role="heading" aria-level={2}>切换工具直连 Provider</CardTitle><CardDescription>选择连接与模型，核对原生配置差异后发布。工具版本未核实时会保留只读状态。</CardDescription></CardHeader><CardContent className="space-y-5">
      <ol aria-label="切换步骤" className="flex flex-wrap items-center gap-3 text-sm"><li className="font-medium">1. 选择连接</li><li aria-hidden="true"><ArrowRight className="size-4 text-muted-foreground" /></li><li className={preview ? "font-medium" : "text-muted-foreground"}>2. 核对差异</li><li aria-hidden="true"><ArrowRight className="size-4 text-muted-foreground" /></li><li className={taskStatus === "committed" ? "font-medium" : "text-muted-foreground"}>3. 确认发布</li></ol>
      <div className="grid gap-4 md:grid-cols-2"><div className="space-y-2"><Label htmlFor="direct-tool">目标工具</Label><Select value={toolID} disabled={unavailable || !isLoaded} onValueChange={(value) => { if (value !== toolID) onLeave(() => { discardPreview(); setToolID(value); }); }}><SelectTrigger id="direct-tool" className="min-h-11 w-full"><SelectValue placeholder="选择工具" /></SelectTrigger><SelectContent>{toolList.map((item) => <SelectItem key={item.toolId} value={item.toolId}>{toolLabel(item.toolId)}{item.detected ? "" : " · 未发现配置"}</SelectItem>)}</SelectContent></Select></div>
      <div className="space-y-2"><Label htmlFor="direct-provider">Provider</Label><Select value={providerID} disabled={unavailable || !isLoaded} onValueChange={(value) => { discardPreview(); setProviderID(value); setModelID(providerList.find((item) => item.providerId === value)?.models[0] ?? ""); }}><SelectTrigger id="direct-provider" className="min-h-11 w-full"><SelectValue placeholder="选择 Provider" /></SelectTrigger><SelectContent>{providerList.map((item) => <SelectItem key={item.providerId} value={item.providerId}>{item.name}{item.enabled ? "" : " · 已禁用"}{item.authType === "api_key" ? "" : " · 认证方式待适配"}</SelectItem>)}</SelectContent></Select></div>
      <div className="space-y-2"><Label htmlFor="direct-model">模型</Label><Select value={modelID} disabled={unavailable || !provider || !isLoaded} onValueChange={(value) => { discardPreview(); setModelID(value); }}><SelectTrigger id="direct-model" className="min-h-11 w-full"><SelectValue placeholder="选择 Provider 中的模型" /></SelectTrigger><SelectContent>{provider?.models.map((model) => <SelectItem key={model} value={model}>{model}</SelectItem>)}</SelectContent></Select></div>
      <form className="space-y-2" onSubmit={(event) => { event.preventDefault(); void searchProviders(false); }}><Label htmlFor="direct-provider-search">查找其他 Provider</Label><div className="flex gap-2"><Input id="direct-provider-search" className="min-h-11" placeholder="名称、地址或模型" value={query} disabled={unavailable} onChange={(event) => setQuery(event.target.value)} /><Button type="submit" variant="outline" className="min-h-11" disabled={unavailable || !isLoaded}>查找</Button></div></form></div>
      {nextCursor && <Button variant="outline" disabled={unavailable} onClick={() => void searchProviders(true)}>加载更多 Provider</Button>}
      {provider && <p className="break-all text-sm text-muted-foreground">{provider.baseUrl} · {provider.protocol} · 版本 {provider.revision}</p>}
      {tool && <div role="status" className="space-y-1 rounded-lg border p-3 text-sm"><p>{toolLabel(tool.toolId)} · {tool.version ? `版本 ${tool.version}` : "版本未知"} · {tool.detected ? "已发现配置" : "未发现配置"}</p>{tool.readOnlyReason && <p className="text-muted-foreground">{tool.readOnlyReason}</p>}</div>}
      {toolID === "gemini_cli" && <p className="text-sm leading-6 text-muted-foreground">Gemini 将同时核对用户 .env 和 settings.json。发布后请重启工具；项目、系统设置、启动参数或继承环境可能覆盖用户配置。</p>}
      {provider && (!provider.enabled || provider.authType !== "api_key" || !provider.models.includes(modelID)) && <p className="text-sm">请选择已启用、已配置模型的 API Key Provider。其他认证方式尚未接入此入口。</p>}
      {selectedPending && <Alert variant="destructive"><AlertTitle>存在待恢复的直连配置</AlertTitle><AlertDescription>请先处理该工具的恢复操作，再生成新的配置差异。</AlertDescription></Alert>}
      <div className="flex flex-wrap gap-3"><Button className="min-h-11" disabled={unavailable || !canPreview} onClick={() => void generatePreview()}><FileCheck2 className="size-4" aria-hidden="true" />{stage === "previewing" ? "正在生成差异…" : "读取配置并生成差异"}</Button><Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => void load()}><RefreshCw className="size-4" aria-hidden="true" />重新加载连接</Button></div>
      {!connected && <p role="status" className="text-sm">请通过 Tauri 桌面程序连接本地数据库。</p>}
      {stage !== "idle" && <div role="status" className="space-y-2 text-sm"><p>{stage === "loading" ? "正在读取连接与待恢复状态…" : stage === "previewing" ? "正在读取并核对原生配置…" : stage === "checking" ? "正在查询原操作…" : "正在执行，请等待结果保存。原子发布阶段不可强制取消。"}</p><Progress aria-label="直连切换进度" value={stage === "switching" || stage === "rolling_back" ? task?.status?.progressCurrent == null || !task.status.progressTotal ? undefined : Math.min(100, task.status.progressCurrent / task.status.progressTotal * 100) : undefined} /></div>}
    </CardContent></Card>
    {notice && <Alert variant="destructive"><AlertTitle>直连操作未完成</AlertTitle><AlertDescription className="break-words">{notice}</AlertDescription></Alert>}
    {preview && <Card><CardHeader><CardTitle role="heading" aria-level={2} ref={previewHeadingRef} tabIndex={-1} className="focus-visible:outline-2 focus-visible:outline-ring">核对配置差异</CardTitle><CardDescription>{toolLabel(preview.selection.toolId)} → {provider?.name} · {preview.selection.modelId}</CardDescription></CardHeader><CardContent className="space-y-5"><p className="text-sm text-muted-foreground">{beforeBinding ? `当前绑定版本 ${beforeBinding.revision}` : "尚无工具绑定"} · 契约 v{preview.contractVersion} · 工具 {preview.observedVersion} · {preview.selection.expectedCliRevision != null ? `Agent Dock 受管选用（修订 ${preview.selection.expectedCliRevision}）` : "PATH 安装"}</p>
      {[{ pathId: `${preview.selection.toolId}.config`, diffList: preview.diffList }, ...preview.companionDiffList].map((file) => <section key={file.pathId} className="space-y-3" aria-label={file.pathId === "gemini_cli.auth_settings" ? "settings.json 认证设置差异" : "连接配置差异"}>
        <div className="flex flex-wrap items-center gap-2"><h3 className="text-sm font-medium">{file.pathId === "gemini_cli.auth_settings" ? "settings.json · 认证设置" : preview.selection.toolId === "gemini_cli" ? ".env · 连接配置" : "连接配置"}</h3><Badge variant="outline">{file.diffList.filter((diff) => diff.changed).length} 项变化</Badge></div>
<Table><TableCaption>只展示受管连接字段；认证值始终隐藏。</TableCaption><TableHeader><TableRow><TableHead>字段</TableHead><TableHead>当前</TableHead><TableHead>切换后</TableHead><TableHead>变化</TableHead></TableRow></TableHeader><TableBody>{file.diffList.map((diff, index) => <TableRow key={index}><TableCell className="max-w-52 break-all whitespace-normal font-mono text-xs">{diff.keyPath.join(".")}</TableCell><TableCell className="max-w-64 break-all whitespace-normal text-xs">{diff.before == null ? "未设置" : diff.redacted ? "已隐藏" : diff.before}</TableCell><TableCell className="max-w-64 break-all whitespace-normal text-xs">{diff.after == null ? "移除/未设置" : diff.redacted ? "已隐藏" : diff.after}</TableCell><TableCell><Badge variant={diff.changed ? "secondary" : "outline"}>{diff.changed ? "将修改" : "不变"}</Badge></TableCell></TableRow>)}</TableBody></Table>
      </section>)}
      {![...preview.diffList, ...preview.companionDiffList.flatMap((file) => file.diffList)].some((diff) => diff.changed) && <p className="text-sm">连接字段一致。发布仍会核验并保存绑定，文件是否需要写入以完整内容为准。</p>}
      <p className="text-sm">{preview.restartRequired === true ? "发布后需要重启工具。" : preview.restartRequired === false ? "契约未要求重启。" : "重启要求尚未确认，发布后请检查工具状态。"}</p>
      <details className="rounded-lg border p-3 text-xs"><summary className="cursor-pointer font-medium">查看原文件校验值</summary><p className="mt-2 break-all font-mono">{preview.selection.toolId}.config：{preview.selection.expectedConfigHash}</p>{preview.selection.companionHashList?.map((file) => <p key={file.pathId} className="mt-2 break-all font-mono">{file.pathId}：{file.sha256}</p>)}</details>
      <div className="flex items-start gap-3"><Checkbox id="direct-confirm" checked={confirmed} disabled={unavailable} onCheckedChange={(value) => setConfirmed(value === true)} className="mt-1" /><Label htmlFor="direct-confirm" className="min-h-11 cursor-pointer text-sm leading-6">我已核对目标工具、Provider、模型及上述配置差异，确认使用该连接。</Label></div>
      <Button className="min-h-11" disabled={unavailable || !confirmed} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation({ kind: "switch", preview }); }}>确认切换…</Button>
    </CardContent></Card>}
    {task && <Card><CardHeader><CardTitle role="heading" aria-level={2} ref={taskHeadingRef} tabIndex={-1} className="focus-visible:outline-2 focus-visible:outline-ring">{taskStatus ? phaseLabelMap[taskStatus] ?? taskStatus : "等待确认操作结果"}</CardTitle><CardDescription className="break-all">操作 ID：{task.operationID}</CardDescription></CardHeader><CardContent className="space-y-3"><p role="status" className="text-sm leading-6">{taskStatus === "committed" ? "原生配置与工具绑定已提交。工具实际运行状态仍需确认。" : taskStatus === "rolled_back" ? "已按原操作恢复配置，未切换到新的 Provider。" : taskStatus === "recovery_required" ? "操作尚未完成，请检查下方恢复记录。" : "尚未取得配置提交成功结果，请按原操作查询；不会自动重新切换。"}</p>{taskStatus === "committed" && task.restartRequired === true && <p role="status" className="text-sm font-medium">需要重启目标工具后才能生效。</p>}{task.status?.phase && <p className="text-sm text-muted-foreground">阶段：{phaseLabelMap[task.status.phase] ?? task.status.phase} · 文件 {task.status.progressCurrent}/{task.status.progressTotal ?? "未知"}</p>}{task.status?.errorCode && <Alert variant="destructive"><AlertTitle>直连操作未完成</AlertTitle><AlertDescription>错误码：{task.status.errorCode}</AlertDescription></Alert>}{statusNotice && <Alert variant="destructive"><AlertTitle>原操作状态暂不可读</AlertTitle><AlertDescription className="break-words">{statusNotice}</AlertDescription></Alert>}<Button variant="outline" className="min-h-11" disabled={unavailable} onClick={() => void checkStatus()}>查询原操作与恢复记录</Button></CardContent></Card>}
    {pendingList.some((entry) => entry.operationType === "provider_direct_switch") && <Card><CardHeader><CardTitle role="heading" aria-level={2}>待恢复直连切换</CardTitle><CardDescription>使用原操作的加密恢复依据回滚；外部修改或恢复点不可用时会停止并保留现场。</CardDescription></CardHeader><CardContent className="space-y-3">{pendingList.filter((entry) => entry.operationType === "provider_direct_switch").map((entry) => <div key={entry.operation.operationId} className="space-y-3 rounded-lg border p-4"><div className="flex flex-wrap items-center justify-between gap-2"><strong className="text-sm">{toolLabel(entry.toolId)}</strong><Badge variant="outline">{phaseLabelMap[entry.operation.status] ?? entry.operation.status}</Badge></div><p className="break-all text-xs text-muted-foreground">{entry.operation.operationId}</p><Button variant="outline" className="min-h-11" disabled={unavailable || entry.operation.status !== "recovery_required"} onClick={(event) => { triggerRef.current = event.currentTarget; setConfirmation({ kind: "rollback", entry }); }}>回滚原操作…</Button></div>)}</CardContent></Card>}
    <DialogPrimitiveRoot open={Boolean(confirmation)} onOpenChange={(open) => { if (!open && !activeRef.current) setConfirmation(undefined); }}><DialogContent className="[&_:focus-visible]:outline-2 [&_:focus-visible]:outline-solid [&_:focus-visible]:outline-offset-2 [&_:focus-visible]:outline-ring" onCloseAutoFocus={(event) => { event.preventDefault(); if (triggerRef.current?.isConnected) triggerRef.current.focus(); else taskHeadingRef.current?.focus(); }}><DialogHeader><DialogTitle>{confirmation?.kind === "switch" ? "确认发布直连配置" : "确认回滚原操作"}</DialogTitle><DialogDescription>{confirmation?.kind === "switch" ? "将使用系统密钥链中的凭据更新工具连接配置，并保存工具绑定；首次修改前创建加密恢复点。" : "将核验当前文件与原操作恢复点后回滚，不会提交新的 Provider 选择。"}</DialogDescription></DialogHeader><p className="break-words text-sm">{confirmation?.kind === "switch" ? `${toolLabel(confirmation.preview.selection.toolId)} · ${provider?.name} · ${confirmation.preview.selection.modelId}` : confirmation?.entry.operation.operationId}</p><DialogFooter><Button variant="outline" className="min-h-11" onClick={() => setConfirmation(undefined)}>返回检查</Button><Button className="min-h-11" disabled={unavailable} onClick={() => void execute()}>{confirmation?.kind === "switch" ? "确认发布" : "确认回滚"}</Button></DialogFooter></DialogContent></DialogPrimitiveRoot>
  </div>;
}
