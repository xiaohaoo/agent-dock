import { useId, useMemo, useState } from "react";
import type { UsageTrendPoint } from "../api";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./ui/select";
import { Card, CardContent, CardHeader } from "./ui/card";
import { Table, TableBody, TableCaption, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";

interface UsageVisualizationProps {
  pointList: UsageTrendPoint[];
}

export function UsageVisualization({ pointList }: UsageVisualizationProps) {
  const [year, setYear] = useState(new Date().getUTCFullYear());
  const [metric, setMetric] = useState<"requestCount" | "inputTokens" | "outputTokens" | "costNanoUsd" | "latencyAverageMs" | "firstByteAverageMs" | "outputTokensPerSecond" | "failureRate" | "cacheHitRate">("requestCount");
  const pointMap = useMemo(() => new Map(pointList.map((point) => [point.usageDate, point])), [pointList]);
  const yearList = useMemo(() => Array.from(new Set([new Date().getUTCFullYear(), ...pointList.map((point) => Number(point.usageDate.slice(0, 4)))])).sort((left, right) => right - left), [pointList]);
  const dayList = useMemo(() => {
    const startDate = new Date(Date.UTC(year, 0, 1));
    const endDate = new Date(Date.UTC(year + 1, 0, 1));
    const paddingList: Array<string | null> = Array.from({ length: startDate.getUTCDay() }, () => null);
    for (let timestamp = startDate.getTime(); timestamp < endDate.getTime(); timestamp += 86400000) {
      paddingList.push(new Date(timestamp).toISOString().slice(0, 10));
    }
    return paddingList;
  }, [year]);
  const metricValue = (point: UsageTrendPoint) => {
    const value = point[metric];
    if (typeof value === "number") return value;
    if (typeof value === "string") return Number(value);
    return 0;
  };
  const displayMetricValue = (point: UsageTrendPoint) => {
    const value = metricValue(point);
    return metric === "failureRate" || metric === "cacheHitRate" ? value * 100 : value;
  };
  const maxValue = Math.max(1, ...pointList.map(displayMetricValue));
  const yearMax = Math.max(1, ...pointList.filter((point) => point.usageDate.startsWith(`${year}-`)).map((point) => point.requestCount));
  const toneList = ["bg-muted", "bg-primary/25", "bg-primary/50", "bg-primary/75", "bg-primary"];
  const metricLabelMap = { requestCount: "逻辑请求数", inputTokens: "输入 Token", outputTokens: "输出 Token", costNanoUsd: "费用（纳美元）", latencyAverageMs: "平均耗时（毫秒）", firstByteAverageMs: "平均首字节（毫秒）", outputTokensPerSecond: "输出速率（Token/s）", failureRate: "失败率（%）", cacheHitRate: "缓存命中率（%）" } as const;
  const metricSampleCount = (point: UsageTrendPoint) => metric === "failureRate" ? point.outcomeSampleCount : metric === "cacheHitRate" ? point.cacheSampleCount : metric === "outputTokensPerSecond" ? point.outputRateSampleCount : null;
  const metricLabel = metricLabelMap[metric];
  const heatmapDescriptionID = useId();

  return <div className="mt-6 space-y-6">
    <Card className="shadow-sm" aria-labelledby="usage-visualization-trend-heading">
      <CardHeader className="px-5 pb-0"><div className="flex flex-wrap items-center justify-between gap-3"><h3 id="usage-visualization-trend-heading" className="font-medium">按 UTC 日期趋势</h3><label htmlFor="usage-trend-metric" className="sr-only">趋势指标</label><Select value={metric} onValueChange={(value) => { if (value in metricLabelMap) setMetric(value as typeof metric); }}><SelectTrigger id="usage-trend-metric" aria-label="趋势指标" className="min-h-11"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="requestCount">逻辑请求数</SelectItem><SelectItem value="inputTokens">输入 Token</SelectItem><SelectItem value="outputTokens">输出 Token</SelectItem><SelectItem value="costNanoUsd">费用（纳美元）</SelectItem><SelectItem value="latencyAverageMs">平均耗时（毫秒）</SelectItem><SelectItem value="firstByteAverageMs">平均首字节（毫秒）</SelectItem><SelectItem value="outputTokensPerSecond">输出速率（Token/s）</SelectItem><SelectItem value="failureRate">失败率（%）</SelectItem><SelectItem value="cacheHitRate">缓存命中率（%）</SelectItem></SelectContent></Select></div></CardHeader>
      <CardContent className="px-5">
      <p className="mb-3 text-xs text-muted-foreground" role="status" aria-live="polite">当前指标：{metricLabel}；历史 UTC 日期来自日归档，当天数据来自请求明细。</p>
      {pointList.length ? <><div className="overflow-x-auto"><svg className="h-52 w-full min-w-96 text-primary" viewBox="0 0 760 210" role="img" aria-label="当前筛选内按 UTC 日期统计的用量趋势">
        <line x1="42" y1="176" x2="748" y2="176" stroke="currentColor" opacity="0.2" />
        <text x="38" y="18" textAnchor="end" fill="currentColor" fontSize="10">{maxValue.toLocaleString()}</text>
        <text x="38" y="180" textAnchor="end" fill="currentColor" fontSize="10">0</text>
        {pointList.map((point, index) => {
          const value = point[metric];
          const width = 700 / pointList.length;
          const numericValue = displayMetricValue(point);
          const isUnknown = value === null || value === undefined;
          const height = isUnknown ? 4 : numericValue * 156 / maxValue;
          const barWidth = Math.max(0.5, width * 0.7);
          const markerWidth = 6;
          return <rect key={point.usageDate} x={isUnknown ? 44 + index * width + (width - markerWidth) / 2 : 44 + index * width} y={176 - height} width={isUnknown ? markerWidth : barWidth} height={Math.max(height, !isUnknown && numericValue === 0 ? 1 : 0)} fill={isUnknown ? "none" : "currentColor"} stroke={isUnknown ? "currentColor" : undefined} strokeDasharray={isUnknown ? "2 2" : undefined} opacity={isUnknown ? 0.7 : undefined}><title>{point.usageDate}：{isUnknown ? "未知" : metric === "failureRate" || metric === "cacheHitRate" ? `${(numericValue).toFixed(2)}%` : value}{metricSampleCount(point) === null ? "" : `，有效样本 ${metricSampleCount(point)}`}</title></rect>;
        })}
        <text x="44" y="198" fill="currentColor" fontSize="10">{pointList[0].usageDate}</text>
        <text x="744" y="198" textAnchor="end" fill="currentColor" fontSize="10">{pointList[pointList.length - 1].usageDate}</text>
      </svg></div><details className="mt-4 rounded-lg border bg-muted/20" open><summary className="cursor-pointer px-3 py-3 text-sm font-medium focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2">查看逐日明细表</summary><div className="overflow-x-auto border-t" tabIndex={0} role="region" aria-label="按 UTC 日期的用量趋势明细"><Table className="min-w-[1360px] text-left text-xs"><TableCaption className="sr-only">按 UTC 日期列出的用量趋势明细</TableCaption><TableHeader className="bg-muted/40 text-muted-foreground"><TableRow><TableHead className="px-3 py-2">日期（UTC）</TableHead><TableHead className="px-3 py-2">逻辑请求</TableHead><TableHead className="px-3 py-2">尝试次数</TableHead><TableHead className="px-3 py-2">成功请求</TableHead><TableHead className="px-3 py-2">失败率</TableHead><TableHead className="px-3 py-2">终态样本</TableHead><TableHead className="px-3 py-2">缓存命中率</TableHead><TableHead className="px-3 py-2">缓存样本</TableHead><TableHead className="px-3 py-2">平均耗时（毫秒）</TableHead><TableHead className="px-3 py-2">平均首字节（毫秒）</TableHead><TableHead className="px-3 py-2">输出速率（Token/s）</TableHead><TableHead className="px-3 py-2">有效速率样本</TableHead><TableHead className="px-3 py-2">输入 Token</TableHead><TableHead className="px-3 py-2">输出 Token</TableHead><TableHead className="px-3 py-2">费用（纳美元）</TableHead><TableHead className="px-3 py-2">未知用量</TableHead><TableHead className="px-3 py-2">未计价</TableHead></TableRow></TableHeader><TableBody>{pointList.map((point) => <TableRow key={`trend-row-${point.usageDate}`}><TableHead scope="row" className="whitespace-nowrap px-3 py-2 font-medium">{point.usageDate}</TableHead><TableCell className="px-3 py-2">{point.requestCount}</TableCell><TableCell className="px-3 py-2">{point.attemptCount}</TableCell><TableCell className="px-3 py-2">{point.successCount}</TableCell><TableCell className="px-3 py-2">{point.failureRate == null ? "未知" : `${(point.failureRate * 100).toFixed(2)}%`}</TableCell><TableCell className="px-3 py-2">{point.outcomeSampleCount}</TableCell><TableCell className="px-3 py-2">{point.cacheHitRate == null ? "未知" : `${(point.cacheHitRate * 100).toFixed(2)}%`}</TableCell><TableCell className="px-3 py-2">{point.cacheSampleCount === 0 ? "未知" : point.cacheSampleCount}</TableCell><TableCell className="px-3 py-2">{point.latencyAverageMs ?? "未知"}</TableCell><TableCell className="px-3 py-2">{point.firstByteAverageMs ?? "未知"}</TableCell><TableCell className="px-3 py-2">{point.outputTokensPerSecond === null || point.outputTokensPerSecond === undefined ? "未知" : point.outputTokensPerSecond.toFixed(2)}</TableCell><TableCell className="px-3 py-2">{point.outputRateSampleCount}</TableCell><TableCell className="px-3 py-2">{point.inputTokens ?? "未知"}</TableCell><TableCell className="px-3 py-2">{point.outputTokens ?? "未知"}</TableCell><TableCell className="px-3 py-2">{point.costNanoUsd ?? "未知"}</TableCell><TableCell className="px-3 py-2">{point.unknownUsageAttemptCount}</TableCell><TableCell className="px-3 py-2">{point.unpricedAttemptCount}</TableCell></TableRow>)}</TableBody></Table></div></details><ul className="sr-only">{pointList.map((point) => <li key={`trend-${point.usageDate}`}>{point.usageDate}：{metricLabel} {point[metric] ?? "未知"}</li>)}</ul></> : <p className="py-8 text-center text-sm text-muted-foreground">当前筛选没有已索引的用量记录。</p>}
      <p className="mt-2 text-xs text-muted-foreground">仅展示已有记录的日期；柱为实心表示已知值，基线空心虚线标记表示未知，不代表零。</p>
      </CardContent>
    </Card>
    <Card className="shadow-sm" aria-labelledby="usage-visualization-heatmap-heading">
      <CardHeader className="px-5 pb-0"><div className="flex flex-wrap items-center justify-between gap-4"><h3 id="usage-visualization-heatmap-heading" className="font-medium">年度请求热力图</h3><label htmlFor="usage-heatmap-year" className="sr-only">热力图年份</label><Select value={String(year)} onValueChange={(value) => setYear(Number(value))}><SelectTrigger id="usage-heatmap-year" aria-label="热力图年份" className="min-h-11"><SelectValue /></SelectTrigger><SelectContent>{yearList.map((value) => <SelectItem key={value} value={String(value)}>{value} 年（UTC）</SelectItem>)}</SelectContent></Select></div></CardHeader>
      <CardContent className="px-5">
      <div className="mb-3 flex flex-wrap items-center gap-2 text-xs text-muted-foreground" role="group" aria-label="热力图图例"><span>请求数：</span><span className="size-3 rounded-sm bg-muted" aria-hidden="true" /><span>无</span>{toneList.slice(1).map((tone, index) => <span key={tone} className="flex items-center gap-1"><span className={`size-3 rounded-sm ${tone}`} aria-hidden="true" />{index === 0 ? "低" : index === toneList.length - 2 ? "高" : ""}</span>)}</div>
      <div className="overflow-x-auto"><div className="grid w-max grid-flow-col grid-rows-7 gap-1" role="img" aria-label={`${year} 年已索引请求分布`} aria-describedby={heatmapDescriptionID}>{dayList.map((date, index) => {
        if (!date) return <span key={`padding-${index}`} className="size-2.5" />;
        const point = pointMap.get(date);
        const count = point?.requestCount ?? 0;
        const tone = count > 0 ? Math.max(1, Math.ceil(count / yearMax * 4)) : 0;
        return <span key={date} className={`size-2.5 rounded-sm ${toneList[tone]}`} title={`${date}：${point ? `${count} 个已结束逻辑请求` : "无已索引记录"}`} />;
      })}</div></div>
      <ul id={heatmapDescriptionID} className="sr-only">{dayList.filter((date): date is string => date !== null).map((date) => { const point = pointMap.get(date); return <li key={`heatmap-${date}`}>{date}：{point ? `${point.requestCount} 个已结束逻辑请求` : "无已索引记录"}</li>; })}</ul>
      <p className="mt-3 text-xs text-muted-foreground">从上到下为周日到周六。沿用当前筛选，空白日期表示无已索引记录，不证明外部工具没有请求。</p>
      </CardContent>
    </Card>
  </div>;
}
