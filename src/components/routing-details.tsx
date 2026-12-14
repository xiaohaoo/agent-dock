import { useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import type { Provider, ProviderHealth, RequestLog, RoutingConfig, UsageQuery } from "../api";
import { formatUTC } from "../lib/time";
import { Link } from "react-router-dom";
import { usageRequestPath } from "../routes";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Dialog } from "./ui/dialog";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";
import { Badge } from "./ui/badge";
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

const pricingReasonMap: Record<string, string> = { unknown_usage: "用量未报告完整", missing_price: "所需单价缺失", cost_overflow: "费用超出整数范围", unsupported_pricing: "计价规则暂不兼容", missing_pricing_model: "计价模型未确认", not_dispatched: "连接建立前失败，确认未发送" };

interface RoutingDetailsProps {
  config: RoutingConfig;
  providerList: Provider[];
  busy: boolean;
  onBusyChange: (isBusy: boolean) => void;
  onNotice: (message: string) => void;
}

export function RoutingDetails({ config, providerList, busy, onBusyChange, onNotice }: RoutingDetailsProps) {
  const [healthList, setHealthList] = useState<ProviderHealth[]>([]);
  const [logList, setLogList] = useState<RequestLog[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>();
  const [providerID, setProviderID] = useState("");
  const [modelID, setModelID] = useState("");
  const [fromDate, setFromDate] = useState("");
  const [toDate, setToDate] = useState("");
  const [appliedQuery, setAppliedQuery] = useState<Partial<UsageQuery>>({ tool: config.toolId });
  const [isLoading, setIsLoading] = useState(false);
  const [healthFailure, setHealthFailure] = useState("");
  const [logsFailure, setLogsFailure] = useState("");
  const [filterValidation, setFilterValidation] = useState("");
  const [isResetConfirmOpen, setIsResetConfirmOpen] = useState(false);
  const requestIDRef = useRef(0);

  useEffect(() => {
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    setIsLoading(true);
    setHealthFailure("");
    setLogsFailure("");
    void (async () => {
      const [healthResult, logsResult] = await Promise.allSettled([
        api.routingHealth(config.toolId),
        api.routingLogs({ tool: config.toolId }),
      ]);
      if (requestID !== requestIDRef.current) return;
      if (healthResult.status === "fulfilled") {
        setHealthList(healthResult.value);
      } else {
        setHealthFailure(errorMessage(healthResult.reason));
      }
      if (logsResult.status === "fulfilled") {
        setLogList(logsResult.value.items);
        setNextCursor(logsResult.value.nextCursor);
      } else {
        setLogsFailure(errorMessage(logsResult.reason));
      }
      setIsLoading(false);
    })();
    return () => { requestIDRef.current += 1; };
  }, [config.toolId]);

  const refreshLogs = async (shouldAppend = false) => {
    if (!shouldAppend && fromDate && toDate && fromDate > toDate) {
      setFilterValidation("开始日期不能晚于结束日期。");
      return;
    }
    setFilterValidation("");
    const query: Partial<UsageQuery> = shouldAppend ? { ...appliedQuery, cursor: nextCursor } : {
      tool: config.toolId, providerId: providerID || null, modelId: modelID.trim() || null,
      fromUtc: fromDate ? Date.parse(`${fromDate}T00:00:00Z`) : null,
      toUtc: toDate ? Date.parse(`${toDate}T23:59:59.999Z`) : null,
    };
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    setIsLoading(true); setHealthFailure(""); setLogsFailure("");
    const [healthResult, logsResult] = await Promise.allSettled([
      api.routingHealth(config.toolId),
      api.routingLogs(query),
    ]);
    if (requestID !== requestIDRef.current) return;
    if (healthResult.status === "fulfilled") {
      setHealthList(healthResult.value);
    } else {
      setHealthFailure(errorMessage(healthResult.reason));
    }
    if (logsResult.status === "fulfilled") {
      setLogList((currentList) => shouldAppend ? [...currentList, ...logsResult.value.items] : logsResult.value.items);
      setNextCursor(logsResult.value.nextCursor);
      setAppliedQuery(query);
    } else {
      setLogsFailure(errorMessage(logsResult.reason));
    }
    setIsLoading(false);
  };

  const resetCircuit = async () => {
    setIsResetConfirmOpen(false); onBusyChange(true);
    const requestID = requestIDRef.current + 1;
    requestIDRef.current = requestID;
    try {
      await api.routingResetCircuit({ operationId: crypto.randomUUID(), toolId: config.toolId, expectedRevision: config.revision, action: "reset_circuit", confirm: true });
      const health = await api.routingHealth(config.toolId);
      if (requestID !== requestIDRef.current) return;
      setHealthList(health);
      setHealthFailure("");
      onNotice("所选工具的熔断状态已重置，历史请求计数已保留。");
    } catch (error) {
      if (requestID === requestIDRef.current) {
        const message = errorMessage(error);
        setHealthFailure(message);
        onNotice(message);
      }
    }
    finally {
      if (requestID === requestIDRef.current) onBusyChange(false);
    }
  };

  return <div className="mt-6 space-y-6">
    <Card>
      <CardHeader>
        <CardTitle>Provider 健康状态</CardTitle>
        <CardDescription>熔断状态、真实请求计数和最近一次失败原因。</CardDescription>
        <CardAction><Button variant="outline" disabled={busy || isLoading || !healthList.length} onClick={() => setIsResetConfirmOpen(true)}>重置熔断</Button></CardAction>
      </CardHeader>
      <CardContent>
        {healthFailure && <Alert variant="destructive" className="mb-4"><AlertTitle>Provider 健康状态读取失败</AlertTitle><AlertDescription className="break-words">{healthFailure}</AlertDescription></Alert>}
        {isLoading && !healthList.length && !healthFailure && <p role="status" className="text-sm text-muted-foreground">正在读取 Provider 健康状态…</p>}
        {healthList.length ? <div className="grid gap-3 md:grid-cols-2">{healthList.map((health) => {
          const stateLabel = ({ closed: "未熔断", open: "熔断", half_open: "恢复探测" } as Record<string, string>)[health.state] ?? health.state;
          return <div key={health.providerId} className="rounded-md border p-4"><div className="flex items-center justify-between gap-2"><span className="font-medium">{providerList.find((provider) => provider.providerId === health.providerId)?.name ?? health.providerId}</span><Badge variant={health.state === "closed" ? "secondary" : health.state === "open" ? "destructive" : "outline"}>{stateLabel}</Badge></div><p className="mt-2 text-xs text-muted-foreground">请求 {health.totalRequests} · 失败 {health.failedRequests} · 连续失败 {health.consecutiveFailures} · 连续成功 {health.consecutiveSuccesses}</p>{health.state === "half_open" && <p className="mt-2 text-xs text-muted-foreground">{health.probeInFlight ? "探测进行中（1/1）" : "等待下一次真实请求探测（0/1）"}</p>}{health.state === "open" && health.openedAt != null && <p className="mt-2 text-xs text-muted-foreground">冷却至 {formatUTC(health.openedAt + config.circuitOpenSeconds * 1000)}，到期后由新请求探测。</p>}{health.lastError && <p className="mt-2 font-mono text-xs text-muted-foreground">{health.lastError}</p>}</div>;
        })}</div> : !isLoading && !healthFailure ? <p className="text-sm text-muted-foreground">暂无健康记录。</p> : null}
      </CardContent>
    </Card>
    <Card>
      <CardHeader><CardTitle>路由请求日志</CardTitle><CardDescription>仅展示已脱敏的本地请求尝试和最终结果。</CardDescription></CardHeader>
      <CardContent>
      <form className="mb-4 flex flex-wrap items-end gap-3" onSubmit={(event) => { event.preventDefault(); void refreshLogs(); }}>
        <label htmlFor="routing-log-provider" className="text-xs text-muted-foreground">Provider<Select value={providerID || "__all__"} disabled={busy || isLoading} onValueChange={(value) => setProviderID(value === "__all__" ? "" : value)}><SelectTrigger id="routing-log-provider" aria-label="日志 Provider 筛选" className="mt-1 min-h-11 w-full"><SelectValue placeholder="全部 Provider" /></SelectTrigger><SelectContent><SelectItem value="__all__">全部 Provider</SelectItem>{providerList.map((provider) => <SelectItem key={provider.providerId} value={provider.providerId}>{provider.name}</SelectItem>)}</SelectContent></Select></label>
        <label htmlFor="routing-log-model" className="text-xs text-muted-foreground">请求模型<Input id="routing-log-model" className="mt-1 w-48" value={modelID} disabled={busy || isLoading} onChange={(event) => setModelID(event.target.value)} placeholder="精确模型 ID" /></label>
        <label htmlFor="routing-log-from-date" className="text-xs text-muted-foreground">开始日期（UTC）<Input id="routing-log-from-date" type="date" className="mt-1" value={fromDate} max={toDate || undefined} disabled={busy || isLoading} aria-invalid={Boolean(filterValidation)} aria-describedby={filterValidation ? "routing-log-filter-error" : undefined} onChange={(event) => { setFromDate(event.target.value); setFilterValidation(""); }} /></label>
        <label htmlFor="routing-log-to-date" className="text-xs text-muted-foreground">结束日期（UTC）<Input id="routing-log-to-date" type="date" className="mt-1" value={toDate} min={fromDate || undefined} disabled={busy || isLoading} aria-invalid={Boolean(filterValidation)} aria-describedby={filterValidation ? "routing-log-filter-error" : undefined} onChange={(event) => { setToDate(event.target.value); setFilterValidation(""); }} /></label>
        <Button type="submit" variant="outline" disabled={busy || isLoading}>{isLoading ? "查询中…" : "查询 / 刷新"}</Button>
      </form>
      {filterValidation && <Alert id="routing-log-filter-error" variant="destructive" className="mb-4"><AlertTitle>筛选条件无效</AlertTitle><AlertDescription>{filterValidation}</AlertDescription></Alert>}
      {logsFailure && <Alert variant="destructive" className="mb-4"><AlertTitle>路由日志读取失败</AlertTitle><AlertDescription className="break-words">{logsFailure}</AlertDescription></Alert>}
      <div className="overflow-x-auto"><Table className="w-full text-left text-sm"><TableCaption className="sr-only">本地路由请求日志</TableCaption><TableHeader className="text-xs text-muted-foreground"><TableRow><TableHead scope="col" className="px-2 py-2">时间（UTC）</TableHead><TableHead scope="col" className="px-2 py-2">Provider</TableHead><TableHead scope="col" className="px-2 py-2">请求 / 实际模型</TableHead><TableHead scope="col" className="px-2 py-2">状态</TableHead><TableHead scope="col" className="px-2 py-2">耗时</TableHead><TableHead scope="col" className="px-2 py-2">Token（输入 / 输出）</TableHead><TableHead scope="col" className="px-2 py-2">费用（纳美元）</TableHead><TableHead scope="col" className="px-2 py-2">失败原因</TableHead></TableRow></TableHeader><TableBody>{logList.map((log) => <TableRow key={log.attemptId} className="border-b">
        <TableCell className="whitespace-nowrap px-2 py-3 text-xs" title={log.requestId}>{formatUTC(log.createdAt)}<p className="my-2"><Button asChild variant="outline" className="min-h-11"><Link to={usageRequestPath(log.attemptId) + "?from=routing"} aria-label={"查看请求 " + log.requestId}>查看请求</Link></Button></p><span className="text-muted-foreground">第 {log.attemptNumber} 次 · {({ not_dispatched: "未发送", dispatched: "已发送", responded: "已响应", unknown: "发送阶段未知" })[log.dispatchState]}</span></TableCell>
        <TableCell className="px-2 py-3">{providerList.find((provider) => provider.providerId === log.providerId)?.name ?? "未知"}</TableCell>
        <TableCell className="px-2 py-3 font-mono text-xs">{log.requestedModel ?? "未知"}<br />{log.actualModel ?? "未知"}</TableCell>
        <TableCell className="px-2 py-3"><Badge variant={log.isSuccess === true ? "secondary" : log.isSuccess === false ? "destructive" : "outline"}>{log.statusCode ?? "未知"} · {log.isSuccess === true ? "成功" : log.isSuccess === false ? "失败" : "未知"}</Badge><span className="mt-1 block text-xs text-muted-foreground">{log.isFinalAttempt ? "请求结束：" + (log.requestOutcome ? ({ success: "成功", failure: "失败", unknown: "结果未知", cancelled: "已取消" })[log.requestOutcome] : log.isSuccess === true ? "成功" : log.isSuccess === false ? "失败" : "结果未知") : "中间尝试"}</span></TableCell>
        <TableCell className="whitespace-nowrap px-2 py-3">{log.latencyMs === null || log.latencyMs === undefined ? "未知" : log.latencyMs + " ms"}{log.isFinalAttempt && <span className="mt-1 block text-xs text-muted-foreground">完整请求 {log.requestLatencyMs == null ? "未知" : log.requestLatencyMs + " ms"}<br />首字节 {log.requestFirstByteMs == null ? "未知" : log.requestFirstByteMs + " ms"}</span>}</TableCell>
        <TableCell className="px-2 py-3 text-xs">{log.inputTokens ?? "未知"} / {log.outputTokens ?? "未知"}<br /><span className="text-muted-foreground">缓存读 {log.cacheReadTokens ?? "未知"} / 写 {log.cacheWriteTokens ?? "未知"}</span></TableCell>
        <TableCell className="px-2 py-3 text-xs">{log.costNanoUsd ?? "未计价"}<br /><span className="text-muted-foreground">模型 {log.pricingModel ?? "未知"}<br />{log.pricingReason ? pricingReasonMap[log.pricingReason] ?? "计价状态未知" : log.pricingStatus === "priced" ? "已计价" : log.pricingStatus === "not_billable" ? "确认未计费" : "用量或价格未确认"}</span></TableCell>
        <TableCell className="px-2 py-3 font-mono text-xs">{log.errorCode ?? "—"}{log.requestErrorCode && log.requestErrorCode !== log.errorCode && <span className="mt-1 block">请求：{log.requestErrorCode}</span>}</TableCell>
      </TableRow>)}</TableBody></Table></div>
      {!isLoading && !logList.length && !logsFailure && <p className="py-8 text-center text-sm text-muted-foreground">当前筛选没有路由请求。</p>}
      {nextCursor && <Button className="mt-4" variant="outline" disabled={busy || isLoading} onClick={() => void refreshLogs(true)}>加载更多</Button>}
      </CardContent>
    </Card>
    {isResetConfirmOpen && <Dialog title="重置所选工具的熔断状态" onClose={() => setIsResetConfirmOpen(false)}><p className="text-sm text-muted-foreground">将重新允许这些 Provider 接收请求。历史请求及失败总数会保留。</p><div className="mt-5 flex justify-end gap-2"><Button variant="outline" onClick={() => setIsResetConfirmOpen(false)}>取消</Button><Button disabled={busy} onClick={() => void resetCircuit()}>确认重置</Button></div></Dialog>}
  </div>;
}
