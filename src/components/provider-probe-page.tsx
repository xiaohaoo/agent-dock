import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type Provider, type ProviderProbeOutcome, type ProviderProbeRequest, type ProviderProbeProfile, type OperationStatusResponse } from "../api";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Input } from "./ui/input";
import { Progress } from "./ui/progress";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";

const outcomeLabelMap = { passed: "基础协议检查通过", failed: "协议检查失败", cancelled: "检查已取消", interrupted: "上次检查已中断" };
const profileStepCount = { text: 2, text_and_tools: 4, text_and_streaming_tools: 6 };
const uuidPattern = /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;

export function ProviderProbePage({ connected, busy, onBusyChange, onDirty, onBack, onLeave }: {
  connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void; onBack: () => void; onLeave: (action: () => void) => void;
}) {
  const [searchParams, setSearchParams] = useSearchParams();
  const providerID = searchParams.get("providerId") ?? "";
  const operationID = searchParams.get("operationId") ?? "";
  const [provider, setProvider] = useState<Provider>();
  const [modelID, setModelID] = useState("");
  const [profile, setProfile] = useState<ProviderProbeProfile>("text");
  const [timeoutSeconds, setTimeoutSeconds] = useState(30);
  const [confirmed, setConfirmed] = useState(false);
  const [hasDraft, setHasDraft] = useState(false);
  const [loadVersion, setLoadVersion] = useState(0);
  const [isLoading, setIsLoading] = useState(true);
  const [notice, setNotice] = useState("");
  const [statusNotice, setStatusNotice] = useState("");
  const [taskStatus, setTaskStatus] = useState<OperationStatusResponse>();
  const [outcome, setOutcome] = useState<ProviderProbeOutcome>();
  const [cancelBusy, setCancelBusy] = useState(false);
  const requestRef = useRef<ProviderProbeRequest | undefined>(undefined);
  const submittingRef = useRef(false);
  const mountedRef = useRef(false);
  const taskGenerationRef = useRef(0);
  const active = Boolean(operationID && !outcome);
  const unavailable = !connected || busy || isLoading || active;
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(hasDraft); return () => onDirty(false); }, [hasDraft, onDirty]);
  useEffect(() => {
    let current = true; setProvider(undefined); setIsLoading(true); setNotice("");
    if (!connected) return () => { current = false; };
    if (!uuidPattern.test(providerID)) { setIsLoading(false); setNotice("Provider ID 无效，请从列表选择连接。"); return () => { current = false; }; }
    void (async () => {
      try {
        const item = await api.getProvider(providerID);
        if (item.providerId.toLowerCase() !== providerID.toLowerCase()) throw new Error("返回的 Provider 与当前地址不一致。");
        if (current) { setProvider(item); setModelID(item.models[0] ?? ""); setConfirmed(false); setHasDraft(false); requestRef.current = undefined; }
      } catch (error) { if (current) setNotice(errorMessage(error)); }
      finally { if (current) setIsLoading(false); }
    })();
    return () => { current = false; };
  }, [connected, providerID, loadVersion]);
  useEffect(() => {
    let current = true; let timer: ReturnType<typeof setTimeout> | undefined;
    taskGenerationRef.current += 1;
    setTaskStatus(undefined); setOutcome(undefined); setStatusNotice(""); setCancelBusy(false);
    if (!operationID || !connected) return () => { current = false; };
    if (!uuidPattern.test(operationID)) { setStatusNotice("操作 ID 无效，请返回 Provider 列表。"); return () => { current = false; }; }
    const poll = async () => {
      try {
        const [status, result] = await Promise.all([api.operationStatus(operationID), api.providerProbeResult(operationID)]);
        if (status.operationId.toLowerCase() !== operationID.toLowerCase() || status.ownerKind !== "provider" || status.ownerId?.toLowerCase() !== providerID.toLowerCase() || (result && (result.operationId.toLowerCase() !== operationID.toLowerCase() || result.providerId.toLowerCase() !== providerID.toLowerCase()))) throw new Error("检查结果与当前地址不一致，已停止显示。");
        if (!current) return;
        setTaskStatus(status); setOutcome(result ?? undefined); setStatusNotice("");
        if (!result) timer = setTimeout(() => void poll(), 750);
      } catch (error) { if (current) setStatusNotice(`无法确认检查结果：${errorMessage(error)}。可刷新重读；不会自动重发生成请求。`); }
    };
    void poll();
    return () => { current = false; if (timer) clearTimeout(timer); };
  }, [connected, operationID, providerID, loadVersion]);
  const recordOperation = (id: string) => { const query = new URLSearchParams(searchParams); query.set("operationId", id); setSearchParams(query, { replace: true, state: { navigationIntent: "record-operation" } }); };
  const start = async () => {
    if (unavailable || submittingRef.current || !provider || !confirmed || !Number.isInteger(timeoutSeconds) || timeoutSeconds < 5 || timeoutSeconds > 120) return;
    submittingRef.current = true; onBusyChange(true); setNotice("");
    const request: ProviderProbeRequest = requestRef.current ?? { operationId: crypto.randomUUID(), providerId: provider.providerId, expectedRevision: provider.revision, modelId: modelID, timeoutSeconds, ...(profile !== "text" ? { profile } : {}), confirm: true };
    requestRef.current = request;
    try {
      const accepted = await api.probeProviderProtocol(request);
      if (accepted.operationId !== request.operationId) throw new Error("返回的操作 ID 不一致，请按原操作查询。");
      if (mountedRef.current) { setHasDraft(false); recordOperation(accepted.operationId); }
    } catch (error) { if (mountedRef.current) setNotice(`启动结果未确认：${errorMessage(error)}。可查看原操作；再次提交相同请求会复用操作 ID。`); }
    finally { submittingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const selectedStepCount = profileStepCount[profile];
  const taskStepCount = outcome ? profileStepCount[outcome.profile ?? "text"] : taskStatus?.progressTotal ?? selectedStepCount;
  const requestCountLabel = selectedStepCount === 6 ? "六" : selectedStepCount === 4 ? "四" : "两";
  const edit = () => { setHasDraft(true); requestRef.current = undefined; };
  const reload = () => onLeave(() => { setHasDraft(false); setLoadVersion(value => value + 1); });
  const beginNew = () => onLeave(() => { const query = new URLSearchParams(searchParams); query.delete("operationId"); setHasDraft(false); setConfirmed(false); requestRef.current = undefined; setSearchParams(query); });
  const cancel = async () => {
    if (!operationID || !taskStatus?.cancellable || cancelBusy) return;
    const generation = taskGenerationRef.current;
    setCancelBusy(true);
    try {
      const status = await api.cancelOperation(operationID);
      if (status.operationId.toLowerCase() !== operationID.toLowerCase() || status.ownerKind !== "provider" || status.ownerId?.toLowerCase() !== providerID.toLowerCase()) throw new Error("取消结果与当前检查不一致。");
      if (mountedRef.current && taskGenerationRef.current === generation) setTaskStatus(status);
    }
    catch (error) { if (mountedRef.current && taskGenerationRef.current === generation) setStatusNotice(`取消未确认：${errorMessage(error)}`); }
    finally { if (mountedRef.current && taskGenerationRef.current === generation) setCancelBusy(false); }
  };
  return <div className="space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">Provider 协议检查</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">检查所选模型的基础文本和流式响应，可追加普通 JSON 或 JSON/SSE 工具调用与结果回传。结果只适用于本次连接版本，不会开启路由或修改工具配置。</p></div><div className="flex flex-wrap gap-2"><Button className="min-h-11" variant="outline" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回 Providers</Button><Button className="min-h-11" variant="outline" disabled={!connected || busy} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新加载</Button></div></div>
    {notice && <Alert variant="destructive"><AlertTitle>协议检查未完成</AlertTitle><AlertDescription className="wrap-anywhere">{notice}</AlertDescription></Alert>}
    {!connected ? <p role="status">连接本地数据库后检查。</p> : isLoading ? <p role="status">正在加载 Provider…</p> : provider && <Card><CardHeader><CardTitle>{provider.name}</CardTitle><CardDescription className="break-all">{provider.baseUrl} · {provider.protocol} · 版本 {provider.revision}</CardDescription></CardHeader><CardContent><form onSubmit={event => { event.preventDefault(); void start(); }}><fieldset disabled={unavailable} className="space-y-4"><label htmlFor="probe-model" className="block text-sm">检查模型<Select value={modelID} onValueChange={value => { edit(); setModelID(value); }}><SelectTrigger id="probe-model" className="mt-2 min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent>{provider.models.map(model => <SelectItem key={model} value={model}>{model}</SelectItem>)}</SelectContent></Select></label><label htmlFor="probe-profile" className="block text-sm">检查范围<Select value={profile} onValueChange={value => { if (value !== "text" && value !== "text_and_tools" && value !== "text_and_streaming_tools") return; edit(); setProfile(value); setConfirmed(false); }}><SelectTrigger id="probe-profile" className="mt-2 min-h-11 w-full"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="text">基础文本（2 次请求）</SelectItem><SelectItem value="text_and_tools">文本与工具回传（4 次请求）</SelectItem><SelectItem value="text_and_streaming_tools">文本与 JSON/SSE 工具回传（6 次请求）</SelectItem></SelectContent></Select></label><label htmlFor="probe-timeout" className="block text-sm">总等待时间（秒）<Input id="probe-timeout" type="number" className="mt-2 min-h-11 max-w-48" min={5} max={120} required value={timeoutSeconds} onChange={event => { edit(); setTimeoutSeconds(event.currentTarget.valueAsNumber); }} /></label><div className="rounded-lg border bg-muted/30 p-4"><p id="probe-cost-help" className="text-sm leading-6 text-muted-foreground">将发送{requestCountLabel}次生成请求，每次最多 128 个输出 Token，可能产生费用。{profile === "text_and_streaming_tools" ? "工具诊断只回传内置测试字符串，不执行外部工具；分别检查 JSON 与 SSE 工具调用及回传。" : profile === "text_and_tools" ? "工具诊断只回传内置测试字符串，不执行外部工具；工具调用及回传仅检查普通 JSON。" : "固定检查文本为“Reply with OK.”。"}凭据仅发送给所配服务。取消会停止本机等待，服务端已经执行的请求仍可能计费。</p><label htmlFor="probe-confirm" className="mt-2 flex min-h-11 cursor-pointer items-center gap-3 text-sm"><Checkbox id="probe-confirm" aria-describedby="probe-cost-help" checked={confirmed} onCheckedChange={value => { edit(); setConfirmed(value === true); }} />确认发送{requestCountLabel}次检查请求</label></div></fieldset><Button type="submit" className="mt-5 min-h-11" disabled={unavailable || !confirmed || !modelID || !provider.enabled || !["api_key", "none"].includes(provider.authType) || !Number.isInteger(timeoutSeconds) || timeoutSeconds < 5 || timeoutSeconds > 120}>{busy ? "正在提交…" : "开始协议检查"}</Button>{!["api_key", "none"].includes(provider.authType) && <p className="mt-3 text-sm text-muted-foreground">当前检查仅支持 API Key 或无认证服务。</p>}</form>{notice && requestRef.current && !operationID && <Button className="mt-4 min-h-11" variant="outline" onClick={() => { const request = requestRef.current; if (request) { setHasDraft(false); recordOperation(request.operationId); } }}>查看原操作</Button>}</CardContent></Card>}
    {operationID && <Card aria-live="polite"><CardHeader><CardTitle>{outcome ? (outcome.status === "passed" && outcome.profile === "text_and_streaming_tools" ? "文本与流式工具检查通过" : outcome.status === "passed" && outcome.profile === "text_and_tools" ? "文本与工具检查通过" : outcomeLabelMap[outcome.status]) : "检查任务"}</CardTitle><CardDescription className="break-all">操作 ID：{operationID}</CardDescription></CardHeader><CardContent className="space-y-4">{statusNotice && <Alert variant="destructive"><AlertTitle>检查状态暂不可读</AlertTitle><AlertDescription className="wrap-anywhere">{statusNotice}</AlertDescription></Alert>}{!outcome && <><p role="status" className="text-sm">{taskStatus?.cancelRequested ? "正在请求取消…" : taskStatus ? `已完成 ${taskStatus.progressCurrent} / ${taskStepCount} 项检查` : "正在查询已登记任务…"}</p><Progress aria-label="协议检查进度" value={Math.min(100, (taskStatus?.progressCurrent ?? 0) / taskStepCount * 100)} />{taskStatus?.cancellable && <Button className="min-h-11" variant="outline" disabled={cancelBusy || taskStatus.cancelRequested} onClick={() => void cancel()}>取消检查</Button>}</>}{outcome && <><p className="text-sm leading-6">模型：{outcome.modelId} · 完成 {outcome.completedStepCount} / {taskStepCount} · HTTP {outcome.responseStatus ?? "未收到响应"}</p><p className="text-sm leading-6">连接版本：{outcome.providerRevision} · 耗时：{outcome.durationMs == null ? "未记录" : `${outcome.durationMs} ms`}{outcome.errorCode ? ` · 原因：${outcome.errorCode}` : ""}</p>{provider && outcome.providerRevision !== provider.revision && <p className="text-sm leading-6 text-muted-foreground">这是旧连接版本的历史结果，当前配置需要重新检查。</p>}<p className="text-sm leading-6 text-muted-foreground">{outcome.profile === "text_and_streaming_tools" ? "本次检查范围为基础文本、工具调用与结果回传的 JSON/SSE；其他模型、图片、思考及订阅账号兼容仍未核实。" : outcome.profile === "text_and_tools" ? "本次检查范围为基础文本 JSON/SSE、普通 JSON 工具调用与结果回传；流式工具调用、其他模型、图片、思考及订阅账号兼容仍未核实。" : "此结果不代表其他模型、工具调用、图片、思考或订阅账号兼容。"}此检查不授予路由资格，不保存生成正文或工具内容。</p><Button className="min-h-11" variant="outline" disabled={busy} onClick={beginNew}>准备新的检查</Button></>}</CardContent></Card>}
  </div>;
}
