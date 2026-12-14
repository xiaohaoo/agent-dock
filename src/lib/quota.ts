import type { QuotaView } from "../api";

export const allowanceScopeLabelMap = { key_limit: "当前 API Key 上限", workspace_default_member: "工作区默认成员预算", workspace_default_key: "工作区默认密钥预算", member: "成员预算", api_key: "API Key 预算", workspace: "工作区预算" };
export const resetIntervalLabelMap = { daily: "每天", weekly: "每周", monthly: "每月" };

export function validateQuota(quota: QuotaView): QuotaView {
  if (!quota || !Array.isArray(quota.balanceList)) throw Error("余额或额度响应无效。");
  const allowanceList = quota.allowanceList ?? [];
  if (!Array.isArray(allowanceList) || allowanceList.length > 2) throw Error("额度清单无效。");
  if (quota.quotaKind !== "api_key_allowance") {
    if (allowanceList.length) throw Error("额度清单与数据源不一致。");
    return quota;
  }
  if (quota.source !== "https://openrouter.ai/api/v1/key" || quota.balanceList.length || quota.isBalanceSufficient != null || quota.status === "available" && !allowanceList.length) throw Error("当前密钥额度来源或状态不一致。");
  const amountPattern = /^-?(?:0|[1-9][0-9]{0,31})(?:[.][0-9]{1,18})?$/;
  for (const [index, item] of allowanceList.entries()) {
    if (!item || !Object.prototype.hasOwnProperty.call(allowanceScopeLabelMap, item.scope) || item.currency !== "USD" || typeof item.isEffective !== "boolean" || item.isEffective !== (index === 1) || index === 0 && item.scope !== "key_limit" || item.includesByok !== null && typeof item.includesByok !== "boolean" || [item.limit, item.remaining, item.spent].some(amount => amount !== null && (typeof amount !== "string" || !amountPattern.test(amount))) || item.limit?.startsWith("-") || item.spent?.startsWith("-") || (item.limit === null) !== (item.remaining === null) || item.resetInterval !== null && !Object.prototype.hasOwnProperty.call(resetIntervalLabelMap, item.resetInterval) || item.resetAt !== null && (!Number.isSafeInteger(item.resetAt) || item.resetAt < 0 || item.resetAt > 8_640_000_000_000_000) || index === 0 && (item.spent !== null || item.resetAt !== null) || index === 1 && (item.limit === null || item.spent === null || (item.resetAt === null) !== (item.resetInterval === null))) throw Error("额度字段或重置时间无效。");
  }
  return quota;
}
