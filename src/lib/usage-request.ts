import type { RequestLog, UsageRequestDetailView } from "../api";

export const attemptIDPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const isAttemptID = (value: string) => attemptIDPattern.test(value) && value !== "00000000-0000-0000-0000-000000000000";
const sourceList = ["routing", "claude_session", "codex_session", "gemini_session"];

export function validateUsageRequest(view: UsageRequestDetailView, attemptID: string): UsageRequestDetailView {
  if (!view || !isAttemptID(attemptID) || typeof view.anchorAttemptId !== "string" || view.anchorAttemptId.toLowerCase() !== attemptID.toLowerCase() || typeof view.requestId !== "string" || !view.requestId || !Array.isArray(view.attemptList) || !view.attemptList.length || view.attemptList.length > 200 || typeof view.hasFinalAttempt !== "boolean") throw Error("请求详情入口或清单不一致。");
  const anchor = view.attemptList.find(item => item?.attemptId?.toLowerCase() === attemptID.toLowerCase());
  if (!anchor) throw Error("请求详情缺少当前尝试。");
  const attemptIDSet = new Set<string>();
  let previous: RequestLog | undefined;
  for (const item of view.attemptList) {
    if (!item || typeof item.attemptId !== "string" || !isAttemptID(item.attemptId) || attemptIDSet.has(item.attemptId.toLowerCase()) || item.requestId !== view.requestId || item.toolId !== anchor.toolId || !sourceList.includes(item.dataSource) || item.dataSource !== anchor.dataSource || (item.sessionId ?? null) !== (anchor.sessionId ?? null) || typeof item.isFinalAttempt !== "boolean" || !Number.isSafeInteger(item.attemptNumber) || item.attemptNumber < 1 || !Number.isSafeInteger(item.createdAt) || item.createdAt < 0 || item.createdAt > 8_640_000_000_000_000 || !["not_dispatched", "dispatched", "responded", "unknown"].includes(item.dispatchState) || !["priced", "unpriced", "not_billable"].includes(item.pricingStatus) || item.requestOutcome != null && !["success", "failure", "unknown", "cancelled"].includes(item.requestOutcome) || item.isSuccess != null && typeof item.isSuccess !== "boolean") throw Error("请求尝试的归属或状态不一致。");
    for (const amount of [item.inputTokens, item.outputTokens, item.cacheReadTokens, item.cacheWriteTokens, item.latencyMs, item.firstByteMs, item.requestLatencyMs, item.requestFirstByteMs, item.statusCode]) if (amount != null && (!Number.isSafeInteger(amount) || amount < 0)) throw Error("请求尝试的数值无效。");
    if (item.costNanoUsd != null && (typeof item.costNanoUsd !== "string" || !/^(?:0|[1-9][0-9]{0,18})$/.test(item.costNanoUsd)) || item.pricingStatus === "unpriced" && item.costNanoUsd != null || item.pricingStatus !== "unpriced" && item.costNanoUsd == null || item.pricingStatus === "not_billable" && item.costNanoUsd !== "0") throw Error("请求费用或计价状态不一致。");
    if (previous && (item.attemptNumber < previous.attemptNumber || item.attemptNumber === previous.attemptNumber && (item.createdAt < previous.createdAt || item.createdAt === previous.createdAt && item.attemptId.toLowerCase() <= previous.attemptId.toLowerCase()))) throw Error("请求尝试顺序不一致。");
    attemptIDSet.add(item.attemptId.toLowerCase()); previous = item;
  }
  const finalCount = view.attemptList.filter(item => item.isFinalAttempt).length;
  if (finalCount > 1 || view.hasFinalAttempt !== (finalCount === 1)) throw Error("请求终态不一致。");
  return view;
}
