import { useEffect, useState } from "react";
import { useParams } from "react-router-dom";
import { ArrowLeft, RefreshCw } from "lucide-react";
import { api, errorMessage, type UsageRequestDetailView } from "../api";
import { formatUTC } from "../lib/time";
import { attemptIDPattern, validateUsageRequest } from "../lib/usage-request";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "./ui/card";

const outcomeLabelMap = { success: "成功", failure: "失败", unknown: "结果未知", cancelled: "已取消" };
const sourceLabelMap: Record<string, string> = { routing: "本地路由", claude_session: "Claude 会话", codex_session: "Codex 会话", gemini_session: "Gemini 会话" };
const dispatchLabelMap = { not_dispatched: "确认未发送", dispatched: "已发送", responded: "已收到响应", unknown: "发送状态未知" };

export function UsageRequestPage({ connected, busy, onBack }: { connected: boolean; busy: boolean; onBack: () => void }) {
  const { attemptID = "" } = useParams<{ attemptID: string }>();
  const [detail, setDetail] = useState<UsageRequestDetailView>();
  const [isLoading, setIsLoading] = useState(true);
  const [failure, setFailure] = useState("");
  const [reloadVersion, setReloadVersion] = useState(0);
  useEffect(() => {
    let current = true;
    setDetail(undefined); setFailure(""); setIsLoading(true);
    if (!connected) { setIsLoading(false); return () => { current = false; }; }
    if (!attemptIDPattern.test(attemptID) || attemptID === "00000000-0000-0000-0000-000000000000") { setFailure("尝试 ID 无效，请从请求列表进入详情。"); setIsLoading(false); return () => { current = false; }; }
    void (async () => {
      try {
        const view = validateUsageRequest(await api.usageRequestDetail(attemptID), attemptID);
        if (current) setDetail(view);
      } catch (error) { if (current) setFailure(errorMessage(error)); }
      finally { if (current) setIsLoading(false); }
    })();
    return () => { current = false; };
  }, [attemptID, connected, reloadVersion]);
  const finalAttempt = detail?.attemptList.find(item => item.isFinalAttempt);
  const outcome = finalAttempt?.requestOutcome ?? (finalAttempt?.isSuccess == null ? "unknown" : finalAttempt.isSuccess ? "success" : "failure");
  return <section className="space-y-5 [--destructive:oklch(0.52_0.245_27.325)] dark:[--destructive:oklch(0.80_0.191_22.216)]">
    <div className="flex flex-wrap items-start justify-between gap-4"><div><h2 className="text-2xl font-semibold">请求详情</h2><p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground">查看同一逻辑请求仍保留的每次尝试，包括跨 Provider 的故障转移。</p></div><div className="flex flex-wrap gap-2"><Button variant="outline" className="min-h-11" disabled={busy} onClick={onBack}><ArrowLeft size={16} aria-hidden="true" />返回请求列表</Button><Button variant="outline" className="min-h-11" disabled={busy || !connected || isLoading} onClick={() => setReloadVersion(value => value + 1)}><RefreshCw size={16} aria-hidden="true" />重新读取</Button></div></div>
    <Alert><AlertTitle>本地保留范围</AlertTitle><AlertDescription>仅展示仍在本地明细中的记录，最多 200 条。已清理的尝试无法从日汇总还原；存在终态不代表历史完整。会话来源缺少的状态与计时保持未知。读取不会重发上游请求。</AlertDescription></Alert>
    {!connected && <Alert><AlertTitle>后端未连接</AlertTitle><AlertDescription>连接桌面后端后再读取本地请求明细。</AlertDescription></Alert>}
    {failure && <Alert variant="destructive"><AlertTitle>请求详情读取失败</AlertTitle><AlertDescription className="text-destructive">{failure}</AlertDescription></Alert>}
    {isLoading && <p role="status" className="text-sm text-muted-foreground">正在读取本地请求明细…</p>}
    {detail && <>
      <Card><CardHeader><CardTitle>逻辑请求</CardTitle><CardDescription className="break-all font-mono">{detail.requestId}</CardDescription></CardHeader><CardContent><dl className="grid gap-4 text-sm sm:grid-cols-2 lg:grid-cols-5">{[{ label: "记录的尝试", value: detail.attemptList.length }, { label: "最终结果", value: detail.hasFinalAttempt ? outcomeLabelMap[outcome] : "尚无终态记录" }, { label: "完整请求耗时", value: finalAttempt?.requestLatencyMs == null ? "未知" : finalAttempt.requestLatencyMs + " ms" }, { label: "逻辑首字节耗时", value: finalAttempt?.requestFirstByteMs == null ? "未知" : finalAttempt.requestFirstByteMs + " ms" }, { label: "输出速率", value: detail.outputTokensPerSecond == null ? "未知" : `${detail.outputTokensPerSecond.toFixed(2)} Token/s` }].map(item => <div key={item.label}><dt className="text-muted-foreground">{item.label}</dt><dd className="mt-2 break-words font-semibold">{item.value}</dd></div>)}</dl>{finalAttempt?.requestErrorCode && <p className="mt-4 break-all text-sm">逻辑错误码：{finalAttempt.requestErrorCode}</p>}</CardContent></Card>
      <div><h3 className="mb-3 text-lg font-semibold">尝试记录</h3><ol className="space-y-4" aria-label="同一请求的尝试">{detail.attemptList.map(item => <li key={item.attemptId}><Card><CardHeader><div className="flex flex-wrap items-center justify-between gap-3"><CardTitle>尝试 {item.attemptNumber}</CardTitle><div className="flex flex-wrap gap-2">{item.attemptId.toLowerCase() === attemptID.toLowerCase() && <Badge variant="outline">当前入口</Badge>}{item.isFinalAttempt && <Badge variant="secondary">最终尝试</Badge>}<Badge variant="outline">{dispatchLabelMap[item.dispatchState]}</Badge></div></div><CardDescription>{formatUTC(item.createdAt)}（UTC）· {sourceLabelMap[item.dataSource]} · {item.toolId}</CardDescription></CardHeader><CardContent><dl className="grid gap-x-6 gap-y-4 text-sm sm:grid-cols-2 lg:grid-cols-3">{[{ label: "尝试 ID", value: item.attemptId }, { label: "Provider", value: item.providerId ?? "未知（未推断归属）" }, { label: "会话 ID", value: item.sessionId ?? "未关联" }, { label: "请求模型", value: item.requestedModel ?? "未知" }, { label: "实际模型", value: item.actualModel ?? "未知" }, { label: "计价模型", value: item.pricingModel ?? "未确认" }, { label: "尝试结果", value: item.isSuccess == null ? "未知" : item.isSuccess ? "成功" : "失败" }, { label: "HTTP 状态码", value: item.statusCode ?? "未知" }, { label: "输入 / 输出 Token", value: (item.inputTokens ?? "未知") + " / " + (item.outputTokens ?? "未知") }, { label: "缓存读取 / 写入 Token", value: (item.cacheReadTokens ?? "未知") + " / " + (item.cacheWriteTokens ?? "未知") }, { label: "费用（纳美元）", value: item.costNanoUsd ?? "未计价" }, { label: "尝试耗时", value: item.latencyMs == null ? "未知" : item.latencyMs + " ms" }, { label: "尝试首字节耗时", value: item.firstByteMs == null ? "未知" : item.firstByteMs + " ms" }].map(field => <div key={field.label}><dt className="text-muted-foreground">{field.label}</dt><dd className="mt-1 break-all font-medium">{field.value}</dd></div>)}</dl><p className="mt-4 text-xs leading-6 text-muted-foreground">{item.pricingStatus === "priced" ? "使用该次尝试保存的历史价格。" : item.pricingStatus === "not_billable" ? "已确认未计费。" : "所需用量或价格未确认。"}{item.pricingReason && " 计价原因：" + item.pricingReason}</p>{(item.errorSummary || item.errorCode) && <Alert variant="destructive" className="mt-4"><AlertTitle>尝试错误{item.errorCode ? " · " + item.errorCode : ""}</AlertTitle><AlertDescription className="break-all text-destructive">{item.errorSummary ?? "没有可用的脱敏错误摘要。"}</AlertDescription></Alert>}</CardContent></Card></li>)}</ol></div>
    </>}
  </section>;
}
