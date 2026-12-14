import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type Provider, type QuotaView, type QuotaRefreshRequest, type QuotaRefreshView } from "../api";
import { formatUTC } from "../lib/time";
import { validateQuota } from "../lib/quota";
import { QuotaAllowanceList } from "./quota-allowance-list";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Checkbox } from "./ui/checkbox";
import { Progress } from "./ui/progress";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";

const uuidPattern = /^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i;
const terminalStatusList = ["completed", "failed", "cancelled"];
const quotaLabelMap = { unknown: "余额未知", available: "余额已读取", unavailable: "余额暂不可用", authentication_required: "需要认证" };

export function ProviderQuotaPage({ connected, busy, onBusyChange, onDirty, onBack, onLeave, onQuotaChange }: {
  connected: boolean; busy: boolean; onBusyChange: (value: boolean) => void; onDirty: (value: boolean) => void;
  onBack: () => void; onLeave: (action: () => void) => void; onQuotaChange: (quota: QuotaView) => void;
}) {
  const [searchParams, setSearchParams] = useSearchParams();
  const providerID = searchParams.get("providerId") ?? "";
  const operationID = searchParams.get("operationId") ?? "";
  const [provider, setProvider] = useState<Provider>();
  const [quota, setQuota] = useState<QuotaView>();
  const [task, setTask] = useState<QuotaRefreshView>();
  const [latestTask, setLatestTask] = useState<QuotaRefreshView>();
  const [confirmed, setConfirmed] = useState(false);
  const [isLoading, setIsLoading] = useState(true);
  const [notice, setNotice] = useState("");
  const [statusNotice, setStatusNotice] = useState("");
  const [loadVersion, setLoadVersion] = useState(0);
  const [isCancelling, setIsCancelling] = useState(false);
  const [clockTime, setClockTime] = useState(Date.now());
  const mountedRef = useRef(false);
  const submittingRef = useRef(false);
  const generationRef = useRef(0);
  const requestRef = useRef<QuotaRefreshRequest | undefined>(undefined);
  const onQuotaChangeRef = useRef(onQuotaChange);
  onQuotaChangeRef.current = onQuotaChange;
  const isTerminal = Boolean(task && terminalStatusList.includes(task.status.status));
  const isActive = Boolean(operationID && !isTerminal);
  const shownQuota = operationID ? task?.quota ?? undefined : quota;
  const isAllowance = shownQuota?.quotaKind === "api_key_allowance";
  const isStale = Boolean(shownQuota?.isStale || (shownQuota?.collectedAt != null && clockTime - shownQuota.collectedAt >= 300_000));
  const isHistorical = shownQuota?.providerRevision != null && provider && shownQuota.providerRevision !== provider.revision;
  const hasActiveLatestTask = Boolean(latestTask && !terminalStatusList.includes(latestTask.status.status));
  const isUnavailable = !connected || busy || isLoading || isActive || hasActiveLatestTask;

  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);
  useEffect(() => { onDirty(confirmed && !operationID); return () => onDirty(false); }, [confirmed, operationID, onDirty]);
  useEffect(() => { const timer = setInterval(() => setClockTime(Date.now()), 15_000); return () => clearInterval(timer); }, []);
  useEffect(() => { requestRef.current = undefined; setConfirmed(false); }, [providerID]);
  useEffect(() => {
    let current = true;
    setProvider(undefined); setQuota(undefined); setLatestTask(undefined); setIsLoading(true); setNotice("");
    if (!connected) { setIsLoading(false); return () => { current = false; }; }
    if (!uuidPattern.test(providerID)) { setNotice("Provider ID 无效，请从列表进入余额详情。"); setIsLoading(false); return () => { current = false; }; }
    void (async () => {
      try {
        const [providerResult, quotaResult, latestResult] = await Promise.all([
          api.getProvider(providerID).then((value) => ({ value }), (error: unknown) => ({ error })),
          api.quota(providerID).then((value) => ({ value }), (error: unknown) => ({ error })),
          api.quotaRefreshLatest(providerID).then((value) => ({ value }), (error: unknown) => ({ error })),
        ]);
        if (!current) return;
        const errorList: string[] = [];
        if ("value" in providerResult) {
          if (providerResult.value.providerId.toLowerCase() !== providerID.toLowerCase()) errorList.push("Provider 返回归属不一致");
          else setProvider(providerResult.value);
        } else errorList.push(`Provider：${errorMessage(providerResult.error)}`);
        if ("value" in quotaResult) {
          try {
            validateQuota(quotaResult.value);
            if (quotaResult.value.providerId.toLowerCase() !== providerID.toLowerCase()) throw new Error("返回的余额与当前 Provider 不一致。");
            setQuota(quotaResult.value); onQuotaChangeRef.current(quotaResult.value);
          } catch (error) { errorList.push(`余额缓存：${errorMessage(error)}`); }
        } else errorList.push(`余额缓存：${errorMessage(quotaResult.error)}`);
        if ("value" in latestResult) {
          try {
            const latest = latestResult.value;
            if (latest) {
              if (latest.quota) validateQuota(latest.quota);
              if (!uuidPattern.test(latest.request.operationId) || latest.request.providerId.toLowerCase() !== providerID.toLowerCase() || latest.status.operationId.toLowerCase() !== latest.request.operationId.toLowerCase() || latest.status.operationKind !== "quota" || latest.status.ownerKind !== "provider" || latest.status.ownerId?.toLowerCase() !== providerID.toLowerCase() || Boolean(latest.quota && (latest.quota.providerId.toLowerCase() !== providerID.toLowerCase() || latest.quota.providerRevision !== latest.request.expectedRevision))) throw new Error("最近余额任务归属不匹配，请重新读取。");
            }
            setLatestTask(latest ?? undefined);
          } catch (error) { errorList.push(`最近任务：${errorMessage(error)}`); }
        } else errorList.push(`最近任务：${errorMessage(latestResult.error)}`);
        if (errorList.length) setNotice(`读取未完成：${errorList.join("；")}。已保留可核实的数据，余额未知时不会开放刷新。`);
      } catch (error) { if (current) setNotice(errorMessage(error)); }
      finally { if (current) setIsLoading(false); }
    })();
    return () => { current = false; };
  }, [connected, providerID, loadVersion]);
  useEffect(() => {
    let current = true; let timer: ReturnType<typeof setTimeout> | undefined;
    generationRef.current += 1; setTask(undefined); setStatusNotice(""); setIsCancelling(false);
    if (!connected || !operationID) return () => { current = false; };
    if (!uuidPattern.test(operationID)) { setStatusNotice("操作 ID 无效，请返回 Provider 列表。"); return () => { current = false; }; }
    const poll = async () => {
      try {
        const view = await api.quotaRefreshStatus(operationID);
        if (view.quota) validateQuota(view.quota);
        if (view.request.operationId.toLowerCase() !== operationID.toLowerCase() || view.request.providerId.toLowerCase() !== providerID.toLowerCase() || view.status.operationId.toLowerCase() !== operationID.toLowerCase() || view.status.operationKind !== "quota" || view.status.ownerKind !== "provider" || view.status.ownerId?.toLowerCase() !== providerID.toLowerCase() || (view.quota && (view.quota.providerId.toLowerCase() !== providerID.toLowerCase() || view.quota.providerRevision !== view.request.expectedRevision))) throw new Error("余额操作归属不匹配，已停止显示。");
        if (!current) return;
        setTask(view); setStatusNotice("");
        if (!terminalStatusList.includes(view.status.status)) timer = setTimeout(() => void poll(), 750);
        else {
          // 旧操作仅用于历史展示，列表缓存仍以当前 Provider 和凭据版本为准。
          const cached = await api.quota(providerID);
          validateQuota(cached);
          if (current && cached.providerId.toLowerCase() === providerID.toLowerCase()) onQuotaChangeRef.current(cached);
        }
      } catch (error) { if (current) setStatusNotice(`状态未确认：${errorMessage(error)}。重新读取只查询原操作，不会重发余额请求。`); }
    };
    void poll();
    return () => { current = false; if (timer) clearTimeout(timer); };
  }, [connected, operationID, providerID, loadVersion]);

  const recordOperation = (id: string) => { const query = new URLSearchParams(searchParams); query.set("operationId", id); setSearchParams(query, { replace: true, state: { navigationIntent: "record-operation" } }); };
  const start = async () => {
    if (isUnavailable || submittingRef.current || !provider || !quota?.canRefresh || !confirmed) return;
    const request = requestRef.current ?? { operationId: crypto.randomUUID(), providerId: provider.providerId, expectedRevision: provider.revision, confirm: true };
    requestRef.current = request; submittingRef.current = true; onBusyChange(true); setNotice("");
    try {
      const accepted = await api.refreshQuota(request);
      if (accepted.operationId !== request.operationId) throw new Error("返回的操作 ID 不一致。");
      if (mountedRef.current && requestRef.current === request) { setConfirmed(false); recordOperation(request.operationId); }
    } catch (error) { if (mountedRef.current && requestRef.current === request) setNotice(`刷新启动未确认：${errorMessage(error)}。可重试同一请求或查看原操作。`); }
    finally { submittingRef.current = false; if (mountedRef.current) onBusyChange(false); }
  };
  const cancel = async () => {
    if (!task?.status.cancellable || isCancelling || task.status.cancelRequested) return;
    const generation = generationRef.current; setIsCancelling(true);
    try {
      const status = await api.cancelOperation(operationID);
      if (status.operationId.toLowerCase() !== operationID.toLowerCase() || status.ownerKind !== "provider" || status.ownerId?.toLowerCase() !== providerID.toLowerCase()) throw new Error("取消操作归属不匹配。");
      if (mountedRef.current && generation === generationRef.current) setLoadVersion(value => value + 1);
    } catch (error) { if (mountedRef.current && generation === generationRef.current) setStatusNotice(`取消未确认：${errorMessage(error)}`); }
    finally { if (mountedRef.current && generation === generationRef.current) setIsCancelling(false); }
  };
  const reload = () => onLeave(() => { setConfirmed(false); setLoadVersion(value => value + 1); });
  const beginNew = () => onLeave(() => { requestRef.current = undefined; setConfirmed(false); const query = new URLSearchParams(searchParams); query.delete("operationId"); setSearchParams(query); setLoadVersion(value => value + 1); });

  return <div className="space-y-5 [--destructive:oklch(0.52_0.245_27.325)] dark:[--destructive:oklch(0.80_0.191_22.216)]">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">Provider 余额</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">查看账户余额或密钥额度与采集时间，确认后向对应官方数据源查询。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-11" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回 Providers</Button><Button variant="outline" className="min-h-11" disabled={!connected || busy} onClick={reload}><RefreshCw size={16} aria-hidden="true" />重新读取</Button></div></div>
    {notice && <Alert variant="destructive"><AlertTitle>余额查询未完成</AlertTitle><AlertDescription className="wrap-anywhere text-foreground">{notice}</AlertDescription></Alert>}
    {!operationID && latestTask && <Card aria-live="polite"><CardHeader><CardTitle>{hasActiveLatestTask ? "已有余额查询正在进行" : "最近一次余额查询"}</CardTitle><CardDescription className="break-all">操作 ID：{latestTask.request.operationId} · 连接版本 {latestTask.request.expectedRevision}</CardDescription></CardHeader><CardContent className="space-y-3"><p className="text-sm">{hasActiveLatestTask ? "可继续查看进度或取消此任务。" : latestTask.status.status === "completed" ? "查询已完成，可查看历史结果。" : latestTask.status.status === "cancelled" ? "查询已取消。" : "查询失败，可查看失败原因。"}</p><Button className="min-h-11" variant="outline" disabled={!connected || busy} onClick={() => onLeave(() => { setConfirmed(false); recordOperation(latestTask.request.operationId); })}>{hasActiveLatestTask ? "继续查看查询" : "查看最近查询"}</Button></CardContent></Card>}
    {!connected ? <p role="status">连接本地数据库后查看余额。</p> : isLoading ? <p role="status">正在读取连接与缓存…</p> : provider && <Card><CardHeader><CardTitle>{provider.name}</CardTitle><CardDescription className="break-all">{provider.baseUrl} · 连接版本 {provider.revision}</CardDescription></CardHeader><CardContent className="space-y-4">
      {quota?.canRefresh ? <><p id="quota-source-help" className="text-sm leading-6 text-muted-foreground">{quota.quotaKind === "api_key_allowance" ? "数据源：OpenRouter 当前密钥额度。将向 openrouter.ai/api/v1/key 发送一次查询，不访问需要管理密钥的账户余额接口；" : "数据源：DeepSeek 官方账户余额。将向 api.deepseek.com 发送一次查询；"}使用该 Provider 的 API Key，每次最多等待 15 秒，同一连接至少间隔 60 秒。取消会停止本机等待，已发出的查询可能已被服务端处理。</p><form onSubmit={event => { event.preventDefault(); void start(); }}><label htmlFor="quota-confirm" className="flex min-h-11 cursor-pointer items-center gap-3 text-sm"><Checkbox id="quota-confirm" checked={confirmed} disabled={isUnavailable || Boolean(operationID)} aria-describedby="quota-source-help" onCheckedChange={value => setConfirmed(value === true)} />确认向官方数据源查询余额</label><Button type="submit" className="mt-3 min-h-11" disabled={isUnavailable || Boolean(operationID) || !confirmed}>{busy ? "正在提交…" : "刷新余额"}</Button></form></> : quota ? <p className="text-sm leading-6 text-muted-foreground">此连接暂无已核实的余额数据源。当前支持已启用、使用 API Key 的 DeepSeek 官方账户余额和 OpenRouter 当前密钥额度；其他地址、认证和订阅来源仍显示未知。</p> : <p className="text-sm leading-6 text-muted-foreground">余额数据暂不可用，读取成功后才会显示可用数据源和刷新入口。</p>}
      {notice && requestRef.current && !operationID && <Button variant="outline" className="min-h-11" disabled={busy} onClick={() => { const request = requestRef.current; if (request) { setConfirmed(false); recordOperation(request.operationId); } }}>查看原操作</Button>}
    </CardContent></Card>}
    {operationID && <Card aria-live="polite" aria-busy={isActive}><CardHeader><CardTitle>{!task ? "余额任务待确认" : task.status.status === "completed" ? "查询已完成" : task.status.status === "cancelled" ? "查询已取消" : task.status.status === "failed" ? "查询失败" : "正在查询余额"}</CardTitle><CardDescription className="break-all">操作 ID：{operationID}</CardDescription></CardHeader><CardContent className="space-y-4">
      {statusNotice && <Alert variant="destructive"><AlertTitle>状态暂不可读</AlertTitle><AlertDescription className="wrap-anywhere text-foreground">{statusNotice}</AlertDescription></Alert>}
      {isActive && <><Progress aria-label="余额查询进度" /><p role="status" className="text-sm">{task?.status.cancelRequested ? "正在取消…" : "等待查询结果；关闭页面后仍可凭操作地址读取状态。"}</p></>}
      {task?.status.errorCode && <p className="text-sm">原因：{task.status.errorCode}。认证失败请检查凭据，连接版本变化请重新读取；中断的任务不会自动重发。</p>}
      {task?.status.cancellable && <Button variant="outline" className="min-h-11" disabled={!connected || busy || isCancelling || task.status.cancelRequested} onClick={() => void cancel()}>取消查询</Button>}
      {isTerminal && <Button variant="outline" className="min-h-11" disabled={busy} onClick={beginNew}>准备新的查询</Button>}
    </CardContent></Card>}
    {shownQuota && <Card><CardHeader><CardTitle className="flex flex-wrap items-center gap-3">{isAllowance ? "密钥额度与预算" : "账户余额"}<Badge variant={shownQuota.status === "unavailable" || shownQuota.status === "authentication_required" ? "destructive" : "secondary"}>{isHistorical ? "历史连接版本" : isStale ? isAllowance ? "额度已过期" : "余额已过期" : shownQuota.status === "available" && shownQuota.isBalanceSufficient === false ? "余额不足" : isAllowance && shownQuota.status === "available" ? "额度已读取" : quotaLabelMap[shownQuota.status]}</Badge></CardTitle><CardDescription>采集时间：{shownQuota.collectedAt == null ? "尚未采集" : `${formatUTC(shownQuota.collectedAt)}（UTC）`} · 连接版本 {shownQuota.providerRevision ?? "未知"}</CardDescription></CardHeader><CardContent className="space-y-4">
      {(isStale || isHistorical) && <p role="status" className="text-sm leading-6">此查询结果仅供历史参考，需要按当前连接重新查询。</p>}
      {isAllowance ? (shownQuota.allowanceList?.length ? <QuotaAllowanceList allowanceList={shownQuota.allowanceList} /> : <p className="text-sm">暂无可展示的密钥额度数据。</p>) : shownQuota.balanceList.length > 0 ? <Table><TableCaption>金额保持来源精度，按币种分别展示。</TableCaption><TableHeader><TableRow><TableHead>币种</TableHead><TableHead>总余额</TableHead><TableHead>赠送余额</TableHead><TableHead>充值余额</TableHead></TableRow></TableHeader><TableBody>{shownQuota.balanceList.map(balance => <TableRow key={balance.currency}><TableCell>{balance.currency}</TableCell><TableCell className="font-medium tabular-nums">{balance.totalBalance}</TableCell><TableCell className="tabular-nums">{balance.grantedBalance}</TableCell><TableCell className="tabular-nums">{balance.toppedUpBalance}</TableCell></TableRow>)}</TableBody></Table> : <p className="text-sm">暂无可展示的余额数据。</p>}
      <p className="break-all text-sm text-muted-foreground">来源：{shownQuota.source ?? "未核实"}</p><p className="text-sm text-muted-foreground">{isAllowance ? "付费订阅额度：当前来源未提供。具体重置时间仅显示来源明确返回的预算时间，不根据周期推算。" : "订阅额度与重置时间：未知。当前来源未提供这些信息。"}</p>
    </CardContent></Card>}
  </div>;
}
