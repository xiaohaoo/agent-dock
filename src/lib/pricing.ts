import type { Pricing, PricingPatch, PricingUpdateTaskView } from "../api";

export const pricingOperationIDPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
export const pricingIDPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
export const priceFieldList = [
  { key: "inputPriceNanoUsd", effectiveKey: "effectiveInputPriceNanoUsd", label: "输入" },
  { key: "outputPriceNanoUsd", effectiveKey: "effectiveOutputPriceNanoUsd", label: "输出" },
  { key: "cacheReadPriceNanoUsd", effectiveKey: "effectiveCacheReadPriceNanoUsd", label: "缓存读取" },
  { key: "cacheWritePriceNanoUsd", effectiveKey: "effectiveCacheWritePriceNanoUsd", label: "缓存写入" },
] as const;
export type PriceField = typeof priceFieldList[number]["key"];
export function formatPrice(price: number | null): string {
  if (price === null) return "";
  if (!Number.isSafeInteger(price) || price < 0) throw Error("价格超出当前界面的精确整数范围，未载入编辑。");
  const amount = BigInt(price);
  const fraction = (amount % 1000000000n).toString().padStart(9, "0").replace(/0+$/, "");
  return `${amount / 1000000000n}${fraction ? `.${fraction}` : ""}`;
}
export function parsePrice(input: string): number | null {
  if (!input.trim()) return null;
  if (!/^\d+(?:\.\d{1,9})?$/.test(input.trim())) throw Error("价格须为非负美元金额，最多9位小数；留空表示未知或默认价回退。");
  const [whole, fraction = ""] = input.trim().split(".");
  const amount = BigInt(whole) * 1000000000n + BigInt(fraction.padEnd(9, "0"));
  if (amount > BigInt(Number.MAX_SAFE_INTEGER)) throw Error("价格超出当前界面的精确整数范围。");
  return Number(amount);
}
export function validatePricing(view: Pricing, modelID?: string, providerID?: string): Pricing {
  if (!view || typeof view.modelId !== "string" || !view.modelId || view.modelId.trim() !== view.modelId || Array.from(view.modelId).length > 200 || /[\u0000-\u001f\u007f-\u009f]/.test(view.modelId) || typeof view.displayName !== "string" || !view.displayName.trim() || Array.from(view.displayName).length > 200 || !Number.isSafeInteger(view.revision) || view.revision < 1 || !["user", "imported", "provider_override", "unknown", "builtin"].includes(view.priceSource) || modelID !== undefined && view.modelId !== modelID || providerID !== undefined && view.providerId !== (providerID || null) || view.providerId !== null && (typeof view.providerId !== "string" || !pricingIDPattern.test(view.providerId) || view.providerId === "00000000-0000-0000-0000-000000000000") || Boolean(view.providerId) !== Boolean(view.modelRecordId) || view.modelRecordId !== null && (typeof view.modelRecordId !== "string" || !pricingIDPattern.test(view.modelRecordId) || view.modelRecordId === "00000000-0000-0000-0000-000000000000") || view.updatedAt !== null && (!Number.isSafeInteger(view.updatedAt) || Number.isNaN(new Date(view.updatedAt).getTime()))) throw Error("价格身份、来源或修订无效。");
  for (const field of priceFieldList) {
    formatPrice(view[field.key]); formatPrice(view[field.effectiveKey]);
    if ((!view.providerId || view[field.key] !== null) && view[field.key] !== view[field.effectiveKey]) throw Error("价格与逐项生效价不一致。");
  }
  return view;
}
export function samePricingPatch(first: PricingPatch, second: PricingPatch) {
  return (first.providerId ?? null) === (second.providerId ?? null) && (first.modelRecordId ?? null) === (second.modelRecordId ?? null) && first.modelId === second.modelId && first.displayName === second.displayName && first.expectedRevision === second.expectedRevision && first.confirm === second.confirm && priceFieldList.every(field => first[field.key] === second[field.key]);
}
export function validatePricingTask(view: PricingUpdateTaskView, operationID: string, expected?: PricingPatch): PricingUpdateTaskView {
  const operation = view?.operation;
  if (!operation || operation.operationId !== operationID || operation.operationKind !== "config_publish" || operation.status !== "committed" || operation.phase !== "completed" || operation.cancellable !== false || operation.cancelRequested !== false || operation.errorCode != null || !Array.isArray(operation.files) || operation.files.length || operation.progressCurrent !== 0 || operation.progressTotal != null) throw Error("价格操作状态或归属不一致。");
  validatePricing(view.result);
  if (operation.ownerKind !== (view.result.providerId ? "provider" : "app") || (operation.ownerId ?? null) !== view.result.providerId) throw Error("价格操作范围与结果不一致。");
  if (view.request) {
    const request = view.request;
    if (request.confirm !== true || !Number.isSafeInteger(request.expectedRevision) || request.expectedRevision < 0 || request.expectedRevision + 1 !== view.result.revision || typeof request.displayName !== "string" || !request.displayName.trim() || Array.from(request.displayName).length > 200 || (request.providerId ?? null) !== view.result.providerId || (request.modelRecordId ?? null) !== view.result.modelRecordId || request.modelId !== view.result.modelId || !view.result.providerId && request.displayName !== view.result.displayName || priceFieldList.some(field => request[field.key] !== view.result[field.key]) || expected && !samePricingPatch(request, expected)) throw Error("价格原请求与完成收据不一致。");
  } else if (expected) throw Error("旧收据缺少原请求，不能确认本次保存。");
  return view;
}
