import type { OperationStatusResponse, PriceImportPreview, PriceImportPreviewTaskView, PriceImportRequest, PriceImportResult, PriceImportTaskView } from "../api";
import { priceFieldList, pricingOperationIDPattern } from "./pricing";

const sourceURL = "https://models.dev/api.json";
const sourceHashPattern = /^[0-9a-f]{64}$/;
const validText = (value: unknown): value is string => typeof value === "string" && value.length > 0 && value.trim() === value && Array.from(value).length <= 200 && !/[\u0000-\u001f\u007f-\u009f]/.test(value);
export const candidateKey = (sourceProviderID: string, modelID: string) => JSON.stringify([sourceProviderID, modelID]);
export const importStateLabelMap = { ready: "可新增", conflict: "替换默认价", protected: "用户价格受保护", unchanged: "价格相同", unsupported: "暂不兼容" };
export function formatImportPrice(value: string | null): string {
  if (value === null) return "未知";
  if (typeof value !== "string" || !/^(0|[1-9][0-9]{0,18})$/.test(value) || BigInt(value) > 9223372036854775807n) throw Error("来源价格不是有效的精确纳美元整数。");
  const amount = BigInt(value);
  const fraction = (amount % 1000000000n).toString().padStart(9, "0").replace(/0+$/, "");
  return `${amount / 1000000000n}${fraction ? `.${fraction}` : ""}`;
}
function validateOperation(operation: OperationStatusResponse, operationID: string) {
  if (!operation || operation.operationId !== operationID || operation.operationKind !== "config_publish" || operation.ownerKind !== "app" || operation.ownerId != null || operation.status !== "committed" || operation.phase !== "completed" || operation.cancellable !== false || operation.cancelRequested !== false || operation.errorCode != null || !Array.isArray(operation.files) || operation.files.length || operation.progressCurrent !== 0 || operation.progressTotal != null) throw Error("价格导入操作归属或完成状态无效。");
}
export function validateImportPreview(preview: PriceImportPreview, previewID: string): PriceImportPreview {
  if (!preview || !pricingOperationIDPattern.test(previewID) || preview.operationId !== previewID || preview.sourceUrl !== sourceURL || !sourceHashPattern.test(preview.sourceHash) || !Number.isSafeInteger(preview.fetchedAt) || preview.fetchedAt < 0 || Number.isNaN(new Date(preview.fetchedAt).getTime()) || !Array.isArray(preview.candidateList) || !preview.candidateList.length || preview.candidateList.length > 20000) throw Error("价格预览身份或来源无效。");
  const candidateSet = new Set<string>();
  for (const candidate of preview.candidateList) {
    if (!candidate || !validText(candidate.sourceProviderId) || !validText(candidate.modelId) || !validText(candidate.displayName) || !Object.prototype.hasOwnProperty.call(importStateLabelMap, candidate.state) || candidate.reason !== null && typeof candidate.reason !== "string" || candidate.localRevision !== null && (!Number.isSafeInteger(candidate.localRevision) || candidate.localRevision < 1) || candidate.state === "ready" && candidate.localRevision !== null || ["protected", "conflict", "unchanged"].includes(candidate.state) && candidate.localRevision === null) throw Error("价格候选身份、状态或修订无效。");
    const key = candidateKey(candidate.sourceProviderId, candidate.modelId);
    if (candidateSet.has(key)) throw Error("价格预览包含重复来源。");
    candidateSet.add(key);
    for (const field of priceFieldList) formatImportPrice(candidate[field.key]);
    if (candidate.state !== "unsupported" && priceFieldList.every(field => candidate[field.key] === null)) throw Error("可导入候选缺少价格。");
  }
  return preview;
}
export function validatePreviewTask(view: PriceImportPreviewTaskView, previewID: string) {
  validateOperation(view?.operation, previewID); validateImportPreview(view.result, previewID); return view;
}
export function sameImportRequest(first: PriceImportRequest, second: PriceImportRequest) {
  return first.operationId === second.operationId && first.previewId === second.previewId && first.sourceHash === second.sourceHash && first.confirm === second.confirm && first.selectionList.length === second.selectionList.length && first.selectionList.every((selection, index) => selection.sourceProviderId === second.selectionList[index].sourceProviderId && selection.modelId === second.selectionList[index].modelId);
}
function validateRequest(request: PriceImportRequest, preview: PriceImportPreview) {
  if (!request || !pricingOperationIDPattern.test(request.operationId) || request.operationId === request.previewId || request.previewId !== preview.operationId || request.sourceHash !== preview.sourceHash || request.confirm !== true || !Array.isArray(request.selectionList) || !request.selectionList.length || request.selectionList.length > 1000) throw Error("导入原请求与预览不一致。");
  const modelSet = new Set<string>();
  const candidateMap = new Map(preview.candidateList.map(candidate => [candidateKey(candidate.sourceProviderId, candidate.modelId), candidate]));
  for (const selection of request.selectionList) {
    const candidate = candidateMap.get(candidateKey(selection.sourceProviderId, selection.modelId));
    if (modelSet.has(selection.modelId) || !candidate || ["protected", "unsupported"].includes(candidate.state)) throw Error("原选择重复、受保护或不属于预览。");
    modelSet.add(selection.modelId);
  }
}
export function validateImportResult(result: PriceImportResult, operationID: string, preview: PriceImportPreview, expected?: PriceImportRequest) {
  if (!result || result.operationId !== operationID || result.previewId !== preview.operationId || result.sourceUrl !== preview.sourceUrl || result.sourceHash !== preview.sourceHash || !Array.isArray(result.importedList) || !Number.isSafeInteger(result.skippedCount) || result.skippedCount < 0 || result.importedList.length + result.skippedCount < 1 || result.importedList.length + result.skippedCount > 1000) throw Error("导入结果身份、来源或数量无效。");
  if (expected) { validateRequest(expected, preview); if (expected.operationId !== operationID || expected.selectionList.length !== result.importedList.length + result.skippedCount) throw Error("导入结果与原请求数量不一致。"); }
  const modelSet = new Set<string>();
  const candidateMap = new Map(preview.candidateList.map(candidate => [candidateKey(candidate.sourceProviderId, candidate.modelId), candidate]));
  for (const item of result.importedList) {
    const candidate = candidateMap.get(candidateKey(item.sourceProviderId, item.modelId));
    if (!candidate || modelSet.has(item.modelId) || ["protected", "unsupported"].includes(candidate.state) || !Number.isSafeInteger(item.revision) || item.revision !== (candidate.localRevision ?? 0) + 1 || expected && !expected.selectionList.some(selection => selection.modelId === item.modelId && selection.sourceProviderId === item.sourceProviderId)) throw Error("导入结果来源或修订不一致。");
    modelSet.add(item.modelId);
  }
  return result;
}
export function validateImportTask(view: PriceImportTaskView, operationID: string, preview: PriceImportPreview, expected?: PriceImportRequest) {
  validateOperation(view?.operation, operationID);
  if (view.request) { validateRequest(view.request, preview); if (view.request.operationId !== operationID || expected && !sameImportRequest(view.request, expected)) throw Error("收据原选择与本次请求不一致。"); }
  else if (expected) throw Error("旧收据缺少原选择，不能确认本次导入。");
  validateImportResult(view.result, operationID, preview, view.request ?? undefined); return view;
}
